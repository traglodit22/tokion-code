//! Tauri v2 desktop bridge for `tokion-code-core`.

pub mod config;

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{mpsc, Mutex, RwLock};
use tokion_code_core::approval::ApprovalBroker;
use tokion_code_core::detect_lsp_servers;
use tokion_code_core::engine::{
    spawn_native_agent, NativeAgentConfig, NativeAgentControl, NativeAgentHandle,
};
use tokion_code_core::memory::{
    discover_slash_commands, load_global_memory, load_project_memory, save_global_memory,
    save_project_memory,
};
use tokion_code_core::provider::{
    fetch_models, validate_image_attachment, ImageAttachment, MAX_IMAGES_PER_PROMPT,
};
use tokion_code_core::storage::SessionStore;
use tokion_code_protocol::{
    AgentKind, AgentMode, ApprovalDecision, CheckpointInfo, DaemonEvent, ModelInfo, SessionMessage,
    SessionStatus, SessionSummary, TodoItem,
};
use uuid::Uuid;

use crate::config::{
    default_config_path, default_db_path, AppConfigPublic, DesktopConfig, ProviderPreset,
    SaveConfigInput,
};

const MAX_DIFF_BYTES: usize = 64 * 1024;
const MAX_FILE_READ_BYTES: usize = 256 * 1024;
const MAX_DIR_ENTRIES: usize = 500;
const GIT_DIFF_TIMEOUT: Duration = Duration::from_secs(5);
const GIT_META_TIMEOUT: Duration = Duration::from_secs(3);
const RELEASE_REPO: &str = "traglodit22/tokion-code";
const IGNORED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".next",
    "dist",
    "__pycache__",
];

#[derive(Serialize)]
pub struct DiffResult {
    pub status: String,
    pub diff: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TestConnectionInput {
    pub provider: ProviderPreset,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub custom_openai_base_url: Option<String>,
    #[serde(default)]
    pub custom_anthropic_base_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub model_count: usize,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceEntry {
    pub name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceFileContent {
    pub rel_path: String,
    pub content: String,
    pub language: String,
    pub size: u64,
    pub truncated: bool,
    pub is_binary: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstructionFileInfo {
    pub rel_path: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceContextInfo {
    pub git_branch: Option<String>,
    pub instruction_files: Vec<InstructionFileInfo>,
    pub lsp_servers: Vec<String>,
    pub mcp_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_url: String,
    pub notes: String,
    pub published_at: Option<String>,
    pub platform: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SlashCommandInfo {
    pub name: String,
    pub description: String,
    pub scope: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryBundle {
    pub global_memory: String,
    pub project_memory: String,
    pub global_bytes: usize,
    pub project_bytes: usize,
}

#[derive(Deserialize)]
struct GithubReleaseDto {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: String,
    published_at: Option<String>,
}

pub struct DesktopState {
    config: RwLock<DesktopConfig>,
    config_path: PathBuf,
    store: Arc<SessionStore>,
    approvals: ApprovalBroker,
    allowed_workspaces: RwLock<HashSet<PathBuf>>,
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
        let mut allowed_workspaces = HashSet::new();
        if !cfg.last_workspace.trim().is_empty() {
            if let Ok(p) = std::fs::canonicalize(&cfg.last_workspace) {
                allowed_workspaces.insert(p);
            }
        }
        for w in &cfg.recent_workspaces {
            if let Ok(p) = std::fs::canonicalize(w) {
                allowed_workspaces.insert(p);
            }
        }
        for s in store.list_sessions().unwrap_or_default() {
            if s.agent == AgentKind::Native {
                if let Ok(p) = std::fs::canonicalize(&s.workspace) {
                    allowed_workspaces.insert(p);
                }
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
            allowed_workspaces: RwLock::new(allowed_workspaces),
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

    async fn allow_workspace(&self, path: &Path) -> Result<PathBuf, String> {
        let canon =
            std::fs::canonicalize(path).map_err(|e| format!("invalid workspace path: {e}"))?;
        if !canon.is_dir() {
            return Err("workspace path is not a directory".into());
        }
        self.allowed_workspaces.write().await.insert(canon.clone());
        Ok(canon)
    }

    async fn ensure_allowed_workspace(&self, workspace: &str) -> Result<PathBuf, String> {
        let canon =
            std::fs::canonicalize(workspace).map_err(|e| format!("invalid workspace path: {e}"))?;
        let allowed = self.allowed_workspaces.read().await;
        if allowed.contains(&canon) {
            Ok(canon)
        } else {
            Err("workspace is not authorized; open it using the folder picker".into())
        }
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

pub fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let clean = s
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()
        .unwrap_or("");
    let mut parts = clean.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_semver(latest), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

fn resolve_safe_workspace_path(
    workspace: &Path,
    rel_path: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let canon_root =
        std::fs::canonicalize(workspace).map_err(|e| format!("invalid workspace path: {e}"))?;
    let trimmed = rel_path.trim().trim_start_matches(['/', '\\']);
    if trimmed.is_empty() {
        return Ok((canon_root.clone(), canon_root));
    }
    let rel = Path::new(trimmed);
    let mut cur = canon_root.clone();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                cur.push(seg);
                let meta = std::fs::symlink_metadata(&cur)
                    .map_err(|e| format!("path inaccessible: {e}"))?;
                if meta.file_type().is_symlink() {
                    return Err("symlinks are not allowed in workspace preview".into());
                }
            }
            Component::CurDir => {}
            _ => return Err("path traversal is not allowed".into()),
        }
    }
    let canon_target =
        std::fs::canonicalize(&cur).map_err(|e| format!("path inaccessible: {e}"))?;
    if !canon_target.starts_with(&canon_root) {
        return Err("path escapes workspace root".into());
    }
    Ok((canon_root, canon_target))
}

pub fn list_workspace_dir_impl(
    workspace: &Path,
    rel_path: &str,
) -> Result<Vec<WorkspaceEntry>, String> {
    let (canon_root, canon_dir) = resolve_safe_workspace_path(workspace, rel_path)?;
    if !canon_dir.is_dir() {
        return Err("target path is not a directory".into());
    }
    let is_root = canon_dir == canon_root;
    let rd = std::fs::read_dir(&canon_dir).map_err(|e| e.to_string())?;
    let mut entries = Vec::new();
    for item in rd.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        if is_root && IGNORED_DIRS.contains(&name.as_str()) {
            continue;
        }
        let path = item.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let is_dir = meta.is_dir();
        if is_dir && IGNORED_DIRS.contains(&name.as_str()) {
            continue;
        }
        let rel = path
            .strip_prefix(&canon_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| name.clone());
        entries.push(WorkspaceEntry {
            name,
            rel_path: rel,
            is_dir,
            size: if is_dir { 0 } else { meta.len() },
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
    entries.truncate(MAX_DIR_ENTRIES);
    Ok(entries)
}

fn infer_language(path: &Path) -> String {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name == "dockerfile" {
        return "dockerfile".into();
    }
    if name == "makefile" {
        return "makefile".into();
    }
    match ext.as_str() {
        "rs" => "rust",
        "ts" | "tsx" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "py" => "python",
        "go" => "go",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" => "markdown",
        "html" | "htm" => "html",
        "css" | "scss" => "css",
        "sh" | "bash" | "zsh" => "shell",
        "sql" => "sql",
        "xml" | "svg" => "xml",
        _ => "text",
    }
    .to_string()
}

pub fn read_workspace_file_impl(
    workspace: &Path,
    rel_path: &str,
) -> Result<WorkspaceFileContent, String> {
    let (canon_root, canon_file) = resolve_safe_workspace_path(workspace, rel_path)?;
    let meta = std::fs::metadata(&canon_file).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("target path is not a file".into());
    }
    let size = meta.len();
    let file = std::fs::File::open(&canon_file).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    file.take((MAX_FILE_READ_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    let truncated = buf.len() > MAX_FILE_READ_BYTES;
    if truncated {
        buf.truncate(MAX_FILE_READ_BYTES);
    }
    let is_binary = buf.iter().take(4096).any(|&b| b == 0);
    let content = if is_binary {
        String::new()
    } else {
        String::from_utf8_lossy(&buf).to_string()
    };
    let clean_rel = canon_file
        .strip_prefix(&canon_root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| rel_path.to_string());
    Ok(WorkspaceFileContent {
        rel_path: clean_rel,
        content,
        language: infer_language(&canon_file),
        size,
        truncated,
        is_binary,
    })
}

#[tauri::command]
async fn get_config(state: State<'_, Arc<DesktopState>>) -> Result<AppConfigPublic, String> {
    Ok(state.config.read().await.to_public())
}

#[tauri::command]
async fn save_config(
    state: State<'_, Arc<DesktopState>>,
    mut input: SaveConfigInput,
) -> Result<AppConfigPublic, String> {
    if let Some(ref ws) = input.last_workspace {
        let trimmed = ws.trim();
        if !trimmed.is_empty() {
            // Only allow persisting workspaces explicitly authorized via the native folder picker.
            let canon = state.ensure_allowed_workspace(trimmed).await?;
            input.last_workspace = Some(canon.to_string_lossy().to_string());
        }
    }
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
async fn test_provider_connection(
    state: State<'_, Arc<DesktopState>>,
    input: TestConnectionInput,
) -> Result<ConnectionTestResult, String> {
    let cfg = state.config.read().await.clone();
    let openai_base = match input.provider {
        ProviderPreset::Custom => input
            .custom_openai_base_url
            .as_deref()
            .unwrap_or("")
            .trim()
            .trim_end_matches('/')
            .to_string(),
        _ => input.provider.default_openai_base().to_string(),
    };
    let same_origin = input.provider == cfg.provider
        && (input.provider != ProviderPreset::Custom
            || openai_base == cfg.custom_openai_base_url.trim_end_matches('/'));
    let eff_key = input
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| {
            if same_origin && !cfg.api_key.trim().is_empty() {
                Some(cfg.api_key.trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();

    if openai_base.is_empty() {
        return Ok(ConnectionTestResult {
            ok: false,
            latency_ms: 0,
            model_count: 0,
            message: "OpenAI-compatible Base URL is empty".into(),
        });
    }
    let parsed_url = match reqwest::Url::parse(&openai_base) {
        Ok(u) => u,
        Err(e) => {
            return Ok(ConnectionTestResult {
                ok: false,
                latency_ms: 0,
                model_count: 0,
                message: format!("Invalid Base URL: {e}"),
            });
        }
    };
    let host = parsed_url.host_str().unwrap_or("");
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "::1");
    if parsed_url.scheme() != "https" && !is_loopback {
        return Ok(ConnectionTestResult {
            ok: false,
            latency_ms: 0,
            model_count: 0,
            message: "HTTPS is required for non-local providers".into(),
        });
    }
    if eff_key.is_empty() {
        return Ok(ConnectionTestResult {
            ok: false,
            latency_ms: 0,
            model_count: 0,
            message: "API key is required".into(),
        });
    }

    let url = format!("{openai_base}/models");
    let started = Instant::now();
    let resp = state
        .http
        .get(&url)
        .bearer_auth(&eff_key)
        .timeout(Duration::from_secs(8))
        .send()
        .await;
    let latency_ms = started.elapsed().as_millis() as u64;

    match resp {
        Ok(r) => {
            let status = r.status();
            if !status.is_success() {
                return Ok(ConnectionTestResult {
                    ok: false,
                    latency_ms,
                    model_count: 0,
                    message: format!("Provider returned HTTP {status}"),
                });
            }
            let body = match r.json::<serde_json::Value>().await {
                Ok(v) => v,
                Err(_) => {
                    return Ok(ConnectionTestResult {
                        ok: false,
                        latency_ms,
                        model_count: 0,
                        message: "Provider did not return valid JSON from /models".into(),
                    });
                }
            };
            let Some(arr) = body.get("data").and_then(|d| d.as_array()) else {
                return Ok(ConnectionTestResult {
                    ok: false,
                    latency_ms,
                    model_count: 0,
                    message: "Unexpected /models response (missing data array)".into(),
                });
            };
            let model_count = arr.len();
            Ok(ConnectionTestResult {
                ok: true,
                latency_ms,
                model_count,
                message: format!("Connected ({latency_ms} ms, {model_count} models)"),
            })
        }
        Err(e) => Ok(ConnectionTestResult {
            ok: false,
            latency_ms,
            model_count: 0,
            message: format!("Connection failed: {e}"),
        }),
    }
}

#[tauri::command]
async fn list_models(state: State<'_, Arc<DesktopState>>) -> Result<Vec<ModelInfo>, String> {
    let prov = state.config.read().await.provider_config(None);
    Ok(fetch_models(&state.http, &prov).await)
}

#[tauri::command]
async fn pick_workspace_folder(
    app: AppHandle,
    state: State<'_, Arc<DesktopState>>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked = tokio::task::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
        .await
        .map_err(|e| format!("folder dialog task failed: {e}"))?;
    let Some(fp) = picked else {
        return Ok(None);
    };
    let path = fp
        .into_path()
        .map_err(|e| format!("unsupported folder path: {e}"))?;
    let canon = state.allow_workspace(&path).await?;
    Ok(Some(canon.to_string_lossy().to_string()))
}

#[tauri::command]
async fn list_sessions(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
) -> Result<Vec<SessionSummary>, String> {
    let canon = state.ensure_allowed_workspace(&workspace).await?;
    let all: Vec<SessionSummary> = state.sessions.lock().await.values().cloned().collect();
    Ok(filter_workspace_sessions(all, &canon))
}

#[tauri::command]
async fn create_session(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
    mode: AgentMode,
    model: Option<String>,
) -> Result<SessionSummary, String> {
    let canon_ws = state.ensure_allowed_workspace(&workspace).await?;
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
async fn rename_session(
    state: State<'_, Arc<DesktopState>>,
    session_id: String,
    title: String,
) -> Result<SessionSummary, String> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err("Session title cannot be empty".into());
    }
    let truncated: String = trimmed.chars().take(120).collect();
    if !state.store.rename_session(&session_id, &truncated)? {
        return Err("session not found".into());
    }
    let mut sessions = state.sessions.lock().await;
    let s = sessions
        .get_mut(&session_id)
        .ok_or_else(|| "session not found".to_string())?;
    s.title = truncated;
    s.updated_at = Utc::now();
    Ok(s.clone())
}

#[tauri::command]
async fn delete_session(
    state: State<'_, Arc<DesktopState>>,
    session_id: String,
) -> Result<(), String> {
    let _guard = state.resume_lock.lock().await;
    state.store.delete_session(&session_id)?;
    if let Some(h) = state.handles.lock().await.remove(&session_id) {
        let _ = h.try_send(NativeAgentControl::Cancel);
    }
    state.sessions.lock().await.remove(&session_id);
    Ok(())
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
    images: Option<Vec<ImageAttachment>>,
) -> Result<(), String> {
    let trimmed = text.trim();
    let imgs = images.unwrap_or_default();
    if trimmed.is_empty() && imgs.is_empty() {
        return Ok(());
    }
    if imgs.len() > MAX_IMAGES_PER_PROMPT {
        return Err(format!("Too many images (max {MAX_IMAGES_PER_PROMPT})"));
    }
    for img in &imgs {
        validate_image_attachment(img)?;
    }
    if !trimmed.starts_with('/') {
        let mut sessions = state.sessions.lock().await;
        if let Some(s) = sessions.get_mut(&session_id) {
            if s.title == "New session" {
                let fallback = if trimmed.is_empty() {
                    "[Image]"
                } else {
                    trimmed
                };
                s.title = fallback.chars().take(48).collect();
                s.updated_at = Utc::now();
                let _ = state.store.upsert_session(s);
            }
        }
    }
    let handle = state.ensure_handle(&session_id).await?;
    if imgs.is_empty() {
        handle.try_send(NativeAgentControl::Prompt(trimmed.to_string()))
    } else {
        handle.try_send(NativeAgentControl::PromptWithImages {
            text: trimmed.to_string(),
            images: imgs,
        })
    }
}

pub fn search_workspace_files_impl(workspace: &Path, query: &str, limit: usize) -> Vec<String> {
    let Ok(canon_root) = std::fs::canonicalize(workspace) else {
        return Vec::new();
    };
    let q = query.trim().to_ascii_lowercase();
    let cap = limit.clamp(1, 50);
    let mut scored: Vec<(u8, String)> = Vec::new();
    let mut scanned = 0usize;

    let walker = ignore::WalkBuilder::new(&canon_root)
        .follow_links(false)
        .hidden(false)
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !IGNORED_DIRS.contains(&name.as_ref())
        })
        .build();

    for entry in walker.flatten() {
        if scanned >= 4000 {
            break;
        }
        let Some(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        scanned += 1;
        let Ok(rel) = entry.path().strip_prefix(&canon_root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if q.is_empty() {
            scored.push((2, rel_str));
            continue;
        }
        let rel_lc = rel_str.to_ascii_lowercase();
        let name_lc = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let score = if name_lc == q {
            0
        } else if name_lc.starts_with(&q) {
            1
        } else if name_lc.contains(&q) {
            2
        } else if rel_lc.contains(&q) {
            3
        } else {
            continue;
        };
        scored.push((score, rel_str));
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(cap).map(|(_, p)| p).collect()
}

#[tauri::command]
async fn search_workspace_files(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<String>, String> {
    let canon = state.ensure_allowed_workspace(&workspace).await?;
    let lim = limit.unwrap_or(24);
    tokio::task::spawn_blocking(move || search_workspace_files_impl(&canon, &query, lim))
        .await
        .map_err(|e| format!("file search failed: {e}"))
}

#[tauri::command]
async fn list_slash_commands(
    state: State<'_, Arc<DesktopState>>,
    workspace: Option<String>,
) -> Result<Vec<SlashCommandInfo>, String> {
    let mut out = vec![
        ("build", "Switch to BUILD mode (read & write)"),
        ("plan", "Switch to PLAN mode (read-only)"),
        ("review", "Switch to REVIEW mode (read-only audit)"),
        ("compact", "Compact conversation history to save context"),
        ("undo", "Restore files to the latest Git checkpoint"),
        ("clear", "Clear current session message history"),
        ("model", "Switch active model: /model <id>"),
        (
            "remember",
            "Save note to memory: /remember [--global] <note>",
        ),
        ("memory", "Show persistent global & project memory"),
        ("help", "Show all available commands"),
    ]
    .into_iter()
    .map(|(name, desc)| SlashCommandInfo {
        name: name.to_string(),
        description: desc.to_string(),
        scope: "builtin".to_string(),
    })
    .collect::<Vec<_>>();

    if let Some(ws) = workspace.filter(|s| !s.trim().is_empty()) {
        let canon = state.ensure_allowed_workspace(&ws).await?;
        for c in discover_slash_commands(&canon) {
            out.push(SlashCommandInfo {
                name: c.name,
                description: c.description,
                scope: c.scope,
            });
        }
    }
    Ok(out)
}

#[tauri::command]
async fn get_memory(
    state: State<'_, Arc<DesktopState>>,
    workspace: Option<String>,
) -> Result<MemoryBundle, String> {
    let global_memory = load_global_memory();
    let project_memory = match workspace.filter(|s| !s.trim().is_empty()) {
        Some(ws) => {
            let canon = state.ensure_allowed_workspace(&ws).await?;
            load_project_memory(&canon)
        }
        None => String::new(),
    };
    Ok(MemoryBundle {
        global_bytes: global_memory.len(),
        project_bytes: project_memory.len(),
        global_memory,
        project_memory,
    })
}

#[tauri::command]
async fn save_memory(
    state: State<'_, Arc<DesktopState>>,
    scope: String,
    workspace: Option<String>,
    content: String,
) -> Result<MemoryBundle, String> {
    match scope.as_str() {
        "global" => {
            save_global_memory(&content)?;
        }
        "project" => {
            let ws = workspace
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "Workspace is required for project memory".to_string())?;
            let canon = state.ensure_allowed_workspace(ws).await?;
            save_project_memory(&canon, &content)?;
        }
        _ => return Err("Memory scope must be 'global' or 'project'".into()),
    }
    get_memory(state, workspace).await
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
async fn list_workspace_dir(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
    rel_path: String,
) -> Result<Vec<WorkspaceEntry>, String> {
    let canon = state.ensure_allowed_workspace(&workspace).await?;
    list_workspace_dir_impl(&canon, &rel_path)
}

#[tauri::command]
async fn read_workspace_file(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
    rel_path: String,
) -> Result<WorkspaceFileContent, String> {
    let canon = state.ensure_allowed_workspace(&workspace).await?;
    read_workspace_file_impl(&canon, &rel_path)
}

#[tauri::command]
async fn get_workspace_context(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
) -> Result<WorkspaceContextInfo, String> {
    let canon = state.ensure_allowed_workspace(&workspace).await?;
    let branch_out = tokio::time::timeout(
        GIT_META_TIMEOUT,
        tokio::process::Command::new("git")
            .arg("-C")
            .arg(&canon)
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .filter(|o| o.status.success())
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    .filter(|s| !s.is_empty());

    let mut instruction_files = Vec::new();
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let p = canon.join(name);
        if let Ok(meta) = std::fs::symlink_metadata(&p) {
            if !meta.file_type().is_symlink() && meta.is_file() {
                instruction_files.push(InstructionFileInfo {
                    rel_path: name.to_string(),
                    bytes: meta.len(),
                });
            }
        }
    }
    let rules_dir = canon.join(".tokion").join("rules");
    let rules_is_real_dir = std::fs::symlink_metadata(&rules_dir)
        .map(|m| !m.file_type().is_symlink() && m.is_dir())
        .unwrap_or(false);
    if rules_is_real_dir {
        if let Ok(rd) = std::fs::read_dir(&rules_dir) {
            let mut rules: Vec<_> = rd
                .flatten()
                .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("md"))
                .collect();
            rules.sort_by_key(|e| e.file_name());
            for entry in rules {
                if let Ok(meta) = std::fs::symlink_metadata(entry.path()) {
                    if !meta.file_type().is_symlink() && meta.is_file() {
                        instruction_files.push(InstructionFileInfo {
                            rel_path: format!(
                                ".tokion/rules/{}",
                                entry.file_name().to_string_lossy()
                            ),
                            bytes: meta.len(),
                        });
                    }
                }
            }
        }
    }

    let lsp_servers = tokio::task::spawn_blocking(|| {
        detect_lsp_servers()
            .into_iter()
            .filter_map(|(name, found)| found.map(|_| name.to_string()))
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();

    let mcp_count = state.config.read().await.mcp_servers.len();

    Ok(WorkspaceContextInfo {
        git_branch: branch_out,
        instruction_files,
        lsp_servers,
        mcp_count,
    })
}

#[tauri::command]
async fn get_workspace_diff(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
) -> Result<DiffResult, String> {
    let canon = state.ensure_allowed_workspace(&workspace).await?;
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
async fn check_release_update(
    state: State<'_, Arc<DesktopState>>,
) -> Result<UpdateCheckResult, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let url = format!("https://api.github.com/repos/{RELEASE_REPO}/releases/latest");
    let resp = state
        .http
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header(
            "User-Agent",
            concat!("tokion-code-desktop/", env!("CARGO_PKG_VERSION")),
        )
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("Failed checking updates: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub Releases returned HTTP {}", resp.status()));
    }
    let rel: GithubReleaseDto = resp
        .json()
        .await
        .map_err(|e| format!("Invalid release metadata: {e}"))?;
    let latest_clean = rel.tag_name.trim_start_matches('v').to_string();
    let has_update = is_newer(&rel.tag_name, &current);
    Ok(UpdateCheckResult {
        current_version: current,
        latest_version: latest_clean,
        has_update,
        release_url: rel.html_url,
        notes: rel.body.chars().take(2000).collect(),
        published_at: rel.published_at,
        platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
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
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let state = Arc::new(DesktopState::init(app.handle().clone())?);
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            save_config,
            pick_workspace_folder,
            test_provider_connection,
            list_models,
            list_sessions,
            create_session,
            rename_session,
            delete_session,
            get_session_messages,
            get_session_checkpoints,
            get_session_todos,
            send_prompt,
            cancel_session,
            set_session_mode,
            undo_checkpoint,
            compact_session,
            list_workspace_dir,
            read_workspace_file,
            search_workspace_files,
            list_slash_commands,
            get_memory,
            save_memory,
            get_workspace_context,
            get_workspace_diff,
            check_release_update,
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

    #[test]
    fn workspace_dir_and_file_block_traversal_and_filter_noise() {
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(ws.path().join("src")).unwrap();
        std::fs::create_dir_all(ws.path().join("node_modules/pkg")).unwrap();
        std::fs::write(ws.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(ws.path().join("README.md"), "# Hello").unwrap();

        let entries = list_workspace_dir_impl(ws.path(), "").unwrap();
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["src", "README.md"]);

        let file = read_workspace_file_impl(ws.path(), "src/main.rs").unwrap();
        assert_eq!(file.language, "rust");
        assert!(file.content.contains("fn main()"));
        assert!(!file.is_binary);

        assert!(list_workspace_dir_impl(ws.path(), "../").is_err());
        assert!(read_workspace_file_impl(ws.path(), "../../etc/passwd").is_err());
    }

    #[test]
    fn semver_comparison_works() {
        assert!(is_newer("v0.3.0", "0.2.1"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("v0.3.0", "0.3.0"));
        assert!(!is_newer("v0.2.9", "0.3.0"));
    }

    #[test]
    fn search_workspace_files_ranks_and_ignores_noise() {
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(ws.path().join("src/ui")).unwrap();
        std::fs::create_dir_all(ws.path().join("node_modules/foo")).unwrap();
        std::fs::write(ws.path().join("src/ui/ChatPane.tsx"), "").unwrap();
        std::fs::write(ws.path().join("src/main.rs"), "").unwrap();
        std::fs::write(ws.path().join("node_modules/foo/ChatPane.tsx"), "").unwrap();

        let res = search_workspace_files_impl(ws.path(), "chat", 10);
        assert_eq!(res, vec!["src/ui/ChatPane.tsx"]);
    }
}
