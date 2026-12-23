//! Tauri v2 desktop bridge for `tokion-code-core`.

pub mod config;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{mpsc, Mutex, RwLock};
use tokion_code_core::approval::ApprovalBroker;
use tokion_code_core::engine::{
    spawn_native_agent, NativeAgentConfig, NativeAgentControl, NativeAgentHandle,
};
use tokion_code_core::provider::fetch_models;
use tokion_code_core::storage::SessionStore;
use tokion_code_protocol::{
    AgentKind, AgentMode, ApprovalDecision, CheckpointInfo, DaemonEvent, ModelInfo, SessionMessage,
    SessionStatus, SessionSummary, TodoItem,
};
use uuid::Uuid;

use crate::config::{
    default_config_path, default_db_path, AppConfigPublic, DesktopConfig, SaveConfigInput,
};

const MAX_DIFF_BYTES: usize = 64 * 1024;
const GIT_DIFF_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Serialize)]
pub struct DiffResult {
    pub status: String,
    pub diff: String,
}

pub struct DesktopState {
    config: RwLock<DesktopConfig>,
    config_path: PathBuf,
    store: Arc<SessionStore>,
    approvals: ApprovalBroker,
    sessions: Mutex<HashMap<String, SessionSummary>>,
    handles: Mutex<HashMap<String, NativeAgentHandle>>,
    resume_lock: Mutex<()>,
    http: reqwest::Client,
    events_tx: mpsc::Sender<DaemonEvent>,
}

impl DesktopState {
    pub fn init(app_handle: AppHandle) -> Result<Self, String> {
        let cfg_path = default_config_path()?;
        let cfg = DesktopConfig::load_or_create(&cfg_path)?;
        let db_path = default_db_path(&cfg_path);
        let store = match SessionStore::open(&db_path) {
            Ok(s) => Arc::new(s),
            Err(e) => {
                tracing::warn!(error = %e, "SQLite open failed; falling back to in-memory DB");
                Arc::new(SessionStore::open_in_memory()?)
            }
        };

        let mut initial_sessions = HashMap::new();
        for s in store.list_sessions().unwrap_or_default() {
            if s.agent == AgentKind::Native {
                initial_sessions.insert(s.id.clone(), s);
            }
        }

        let (events_tx, mut events_rx) = mpsc::channel::<DaemonEvent>(256);
        let store_ev = Arc::clone(&store);
        let app_ev = app_handle.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(ev) = events_rx.recv().await {
                if let Some(state) = app_ev.try_state::<Arc<DesktopState>>() {
                    let persist_sid = match &ev {
                        DaemonEvent::SessionCreated { session } => {
                            state
                                .sessions
                                .lock()
                                .await
                                .insert(session.id.clone(), session.clone());
                            Some(session.id.clone())
                        }
                        DaemonEvent::SessionStatusChanged {
                            session_id, status, ..
                        } => {
                            if let Some(s) = state.sessions.lock().await.get_mut(session_id) {
                                s.status = *status;
                                s.updated_at = Utc::now();
                            }
                            Some(session_id.clone())
                        }
                        DaemonEvent::ModeChanged { session_id, mode } => {
                            if let Some(s) = state.sessions.lock().await.get_mut(session_id) {
                                s.mode = *mode;
                                s.updated_at = Utc::now();
                            }
                            Some(session_id.clone())
                        }
                        DaemonEvent::UsageUpdated {
                            session_id,
                            input_tokens,
                            output_tokens,
                            cached_tokens,
                            ..
                        } => {
                            if let Some(s) = state.sessions.lock().await.get_mut(session_id) {
                                s.input_tokens = *input_tokens;
                                s.output_tokens = *output_tokens;
                                s.cached_tokens = *cached_tokens;
                                s.updated_at = Utc::now();
                            }
                            Some(session_id.clone())
                        }
                        _ => None,
                    };
                    if let Some(sid) = persist_sid {
                        if let Some(s) = state.sessions.lock().await.get(&sid).cloned() {
                            let _ = store_ev.upsert_session(&s);
                        }
                    }
                }
                let _ = app_ev.emit("tokion://event", &ev);
            }
        });

        Ok(Self {
            config: RwLock::new(cfg),
            config_path: cfg_path,
            store,
            approvals: ApprovalBroker::default(),
            sessions: Mutex::new(initial_sessions),
            handles: Mutex::new(HashMap::new()),
            resume_lock: Mutex::new(()),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap_or_default(),
            events_tx,
        })
    }

    async fn ensure_handle(&self, session_id: &str) -> Result<NativeAgentHandle, String> {
        let _guard = self.resume_lock.lock().await;
        if let Some(h) = self.handles.lock().await.get(session_id).cloned() {
            return Ok(h);
        }
        let summary = self
            .sessions
            .lock()
            .await
            .get(session_id)
            .cloned()
            .ok_or_else(|| "session not found".to_string())?;
        let canon_ws = std::fs::canonicalize(&summary.workspace)
            .map_err(|e| format!("workspace inaccessible: {e}"))?;
        let cfg = self.config.read().await.clone();
        let handle = spawn_native_agent(NativeAgentConfig {
            session_id: summary.id.clone(),
            workspace: canon_ws,
            provider: cfg.provider_config(summary.model.as_deref()),
            mode: summary.mode,
            approval_policy: cfg.approval_policy,
            approvals: self.approvals.clone(),
            store: Arc::clone(&self.store),
            mcp_servers: cfg.mcp_servers,
            lsp_enabled: cfg.lsp_enabled,
            initial_prompt: None,
            events_tx: self.events_tx.clone(),
        })?;
        self.handles.lock().await.insert(summary.id, handle.clone());
        Ok(handle)
    }
}

pub fn filter_workspace_sessions(
    sessions: Vec<SessionSummary>,
    workspace: &Path,
) -> Vec<SessionSummary> {
    let Ok(canon_ws) = std::fs::canonicalize(workspace) else {
        return Vec::new();
    };
    let mut out: Vec<SessionSummary> = sessions
        .into_iter()
        .filter(|s| {
            s.agent == AgentKind::Native
                && std::fs::canonicalize(&s.workspace)
                    .map(|p| p == canon_ws)
                    .unwrap_or(false)
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
    out
}

#[tauri::command]
async fn get_config(state: State<'_, Arc<DesktopState>>) -> Result<AppConfigPublic, String> {
    Ok(state.config.read().await.to_public())
}

#[tauri::command]
async fn save_config(
    state: State<'_, Arc<DesktopState>>,
    input: SaveConfigInput,
) -> Result<AppConfigPublic, String> {
    let mut cfg_guard = state.config.write().await;
    // Re-read disk first so concurrent CLI updates (paired_devices, cron_jobs) are preserved.
    let mut next =
        DesktopConfig::load_or_create(&state.config_path).unwrap_or_else(|_| cfg_guard.clone());
    let invalidate_handles = next.apply_update(input);
    next.save(&state.config_path)?;
    let public = next.to_public();
    *cfg_guard = next;
    drop(cfg_guard);
    if invalidate_handles {
        let mut handles = state.handles.lock().await;
        for (_, h) in handles.drain() {
            let _ = h.try_send(NativeAgentControl::Cancel);
        }
    }
    Ok(public)
}

#[tauri::command]
async fn list_models(state: State<'_, Arc<DesktopState>>) -> Result<Vec<ModelInfo>, String> {
    let prov = state.config.read().await.provider_config(None);
    Ok(fetch_models(&state.http, &prov).await)
}

#[tauri::command]
async fn list_sessions(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
) -> Result<Vec<SessionSummary>, String> {
    let all: Vec<SessionSummary> = state.sessions.lock().await.values().cloned().collect();
    Ok(filter_workspace_sessions(all, Path::new(&workspace)))
}

#[tauri::command]
async fn create_session(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
    mode: AgentMode,
    model: Option<String>,
) -> Result<SessionSummary, String> {
    let canon_ws =
        std::fs::canonicalize(&workspace).map_err(|e| format!("invalid workspace path: {e}"))?;
    let cfg = state.config.read().await.clone();
    let eff_model = model
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| cfg.default_model.clone());
    let now = Utc::now();
    let summary = SessionSummary {
        id: Uuid::new_v4().to_string(),
        title: "New session".into(),
        agent: AgentKind::Native,
        mode,
        model: Some(eff_model.clone()),
        workspace: canon_ws.to_string_lossy().to_string(),
        worktree_slug: None,
        status: SessionStatus::Idle,
        created_at: now,
        updated_at: now,
        input_tokens: 0,
        output_tokens: 0,
        cached_tokens: 0,
        estimated_cost_usd: 0.0,
    };
    state.store.upsert_session(&summary)?;
    let handle = spawn_native_agent(NativeAgentConfig {
        session_id: summary.id.clone(),
        workspace: canon_ws,
        provider: cfg.provider_config(Some(&eff_model)),
        mode,
        approval_policy: cfg.approval_policy,
        approvals: state.approvals.clone(),
        store: Arc::clone(&state.store),
        mcp_servers: cfg.mcp_servers,
        lsp_enabled: cfg.lsp_enabled,
        initial_prompt: None,
        events_tx: state.events_tx.clone(),
    })?;
    state
        .sessions
        .lock()
        .await
        .insert(summary.id.clone(), summary.clone());
    state
        .handles
        .lock()
        .await
        .insert(summary.id.clone(), handle);
    Ok(summary)
}

#[tauri::command]
async fn get_session_messages(
    state: State<'_, Arc<DesktopState>>,
    session_id: String,
) -> Result<Vec<SessionMessage>, String> {
    state.store.load_messages(&session_id)
}

#[tauri::command]
async fn get_session_checkpoints(
    state: State<'_, Arc<DesktopState>>,
    session_id: String,
) -> Result<Vec<CheckpointInfo>, String> {
    state.store.list_checkpoints(&session_id)
}

#[tauri::command]
async fn get_session_todos(
    state: State<'_, Arc<DesktopState>>,
    session_id: String,
) -> Result<Vec<TodoItem>, String> {
    state.store.load_todos(&session_id)
}

#[tauri::command]
async fn send_prompt(
    state: State<'_, Arc<DesktopState>>,
    session_id: String,
    text: String,
) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if !trimmed.starts_with('/') {
        let mut sessions = state.sessions.lock().await;
        if let Some(s) = sessions.get_mut(&session_id) {
            if s.title == "New session" {
                s.title = trimmed.chars().take(40).collect();
                s.updated_at = Utc::now();
                let _ = state.store.upsert_session(s);
            }
        }
    }
    let handle = state.ensure_handle(&session_id).await?;
    handle.try_send(NativeAgentControl::Prompt(trimmed.to_string()))
}

#[tauri::command]
async fn cancel_session(
    state: State<'_, Arc<DesktopState>>,
    session_id: String,
) -> Result<(), String> {
    if let Some(handle) = state.handles.lock().await.get(&session_id).cloned() {
        handle.try_send(NativeAgentControl::Cancel)?;
    }
    Ok(())
}

#[tauri::command]
async fn set_session_mode(
    state: State<'_, Arc<DesktopState>>,
    session_id: String,
    mode: AgentMode,
) -> Result<(), String> {
    let handle = state.ensure_handle(&session_id).await?;
    handle.try_send(NativeAgentControl::SetMode(mode))
}

#[tauri::command]
async fn undo_checkpoint(
    state: State<'_, Arc<DesktopState>>,
    session_id: String,
    checkpoint_id: String,
) -> Result<(), String> {
    let handle = state.ensure_handle(&session_id).await?;
    handle.try_send(NativeAgentControl::UndoCheckpoint(checkpoint_id))
}

#[tauri::command]
async fn compact_session(
    state: State<'_, Arc<DesktopState>>,
    session_id: String,
) -> Result<(), String> {
    let handle = state.ensure_handle(&session_id).await?;
    handle.try_send(NativeAgentControl::Compact)
}

#[tauri::command]
async fn get_workspace_diff(workspace: String) -> Result<DiffResult, String> {
    let canon =
        std::fs::canonicalize(&workspace).map_err(|e| format!("invalid workspace path: {e}"))?;
    let status = tokio::time::timeout(
        GIT_DIFF_TIMEOUT,
        tokio::process::Command::new("git")
            .arg("-C")
            .arg(&canon)
            .args(["status", "--short"])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "git status timed out".to_string())?
    .map_err(|e| e.to_string())?;
    let diff = tokio::time::timeout(
        GIT_DIFF_TIMEOUT,
        tokio::process::Command::new("git")
            .arg("-C")
            .arg(&canon)
            .args(["diff", "--stat", "-p"])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "git diff timed out".to_string())?
    .map_err(|e| e.to_string())?;
    let mut diff_str = String::from_utf8_lossy(&diff.stdout).to_string();
    if diff_str.len() > MAX_DIFF_BYTES {
        let mut end = MAX_DIFF_BYTES;
        while end > 0 && !diff_str.is_char_boundary(end) {
            end -= 1;
        }
        diff_str.truncate(end);
        diff_str.push_str("\n…[diff truncated]");
    }
    Ok(DiffResult {
        status: String::from_utf8_lossy(&status.stdout).to_string(),
        diff: diff_str,
    })
}

#[tauri::command]
async fn resolve_approval(
    state: State<'_, Arc<DesktopState>>,
    decision: ApprovalDecision,
) -> Result<(), String> {
    let ok = state.approvals.resolve(decision.clone()).await;
    if ok {
        let _ = state
            .events_tx
            .send(DaemonEvent::ApprovalResolved { decision })
            .await;
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let state = Arc::new(DesktopState::init(app.handle().clone())?);
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            save_config,
            list_models,
            list_sessions,
            create_session,
            get_session_messages,
            get_session_checkpoints,
            get_session_todos,
            send_prompt,
            cancel_session,
            set_session_mode,
            undo_checkpoint,
            compact_session,
            get_workspace_diff,
            resolve_approval,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Tokion Code desktop app");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_sessions_strictly_by_native_and_workspace() {
        let ws1 = tempfile::tempdir().unwrap();
        let ws2 = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let make = |id: &str, agent: AgentKind, ws: &Path| SessionSummary {
            id: id.into(),
            title: id.into(),
            agent,
            mode: AgentMode::Build,
            model: None,
            workspace: ws.to_string_lossy().into(),
            worktree_slug: None,
            status: SessionStatus::Idle,
            created_at: now,
            updated_at: now,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            estimated_cost_usd: 0.0,
        };
        let list = vec![
            make("native-ws1", AgentKind::Native, ws1.path()),
            make("claude-ws1", AgentKind::ClaudeCode, ws1.path()),
            make("native-ws2", AgentKind::Native, ws2.path()),
        ];
        let filtered = filter_workspace_sessions(list, ws1.path());
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "native-ws1");
    }
}
