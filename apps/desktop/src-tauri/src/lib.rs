//! Tauri v2 desktop bridge for `tokion-code-core`.

pub mod config;
pub mod pty;

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, Mutex, RwLock};
use tokio_util::sync::CancellationToken;
use tokion_code_core::approval::ApprovalBroker;
use tokion_code_core::detect_lsp_servers;
use tokion_code_core::engine::{
    spawn_native_agent, NativeAgentConfig, NativeAgentControl, NativeAgentHandle,
};
use tokion_code_core::memory::{
    discover_slash_commands, global_commands_dir, load_global_memory, load_project_memory,
    save_global_memory, save_project_memory,
};
use tokion_code_core::provider::{
    fetch_models, is_loopback_url, loopback_http_client, validate_image_attachment,
    ImageAttachment, MAX_IMAGES_PER_PROMPT,
};
use tokion_code_core::storage::SessionStore;
use tokion_code_core::worktree::{
    create_worktree as wt_create, list_worktrees as wt_list, remove_worktree as wt_remove,
};
use tokion_code_protocol::{
    AgentKind, AgentMode, ApprovalDecision, CheckpointInfo, DaemonEvent, ModelInfo, SessionMessage,
    SessionStatus, SessionSummary, TodoItem, WorktreeInfo,
};
use uuid::Uuid;

use crate::config::{
    default_config_path, default_db_path, validate_mcp_server_input, AppConfigPublic,
    DesktopConfig, ProviderPreset, SaveConfigInput, UpsertMcpServerInput,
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

#[derive(Debug, Clone, Serialize)]
pub struct CustomizationItem {
    pub kind: String,
    pub scope: String,
    pub name: String,
    pub rel_path: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CustomizationsBundle {
    pub items: Vec<CustomizationItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TerminalChunkEvent {
    pub run_id: String,
    pub stream: String,
    pub data: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TerminalRunResult {
    pub run_id: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub canceled: bool,
    pub truncated: bool,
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
    term_cancels: Mutex<HashMap<String, CancellationToken>>,
    pending_device_auth: Mutex<HashMap<String, (ProviderPreset, String, u64)>>,
    pty: pty::PtyManager,
    config_epoch: AtomicU64,
    resume_lock: Mutex<()>,
    http: reqwest::Client,
    auth_http: reqwest::Client,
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
            term_cancels: Mutex::new(HashMap::new()),
            pending_device_auth: Mutex::new(HashMap::new()),
            pty: pty::PtyManager::new(),
            config_epoch: AtomicU64::new(0),
            resume_lock: Mutex::new(()),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap_or_default(),
            auth_http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(12))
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
        if !self.allowed_workspaces.read().await.contains(&canon_ws) {
            return Err("workspace is not authorized; open it using the folder picker".into());
        }
        let epoch = self.config_epoch.load(Ordering::Acquire);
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
        let mut handles = self.handles.lock().await;
        if self.config_epoch.load(Ordering::Acquire) != epoch {
            let _ = handle.try_send(NativeAgentControl::Cancel);
            return Err("Configuration changed while starting session; please retry".into());
        }
        handles.insert(summary.id, handle.clone());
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
    let wt_root = canon_ws.join(".tokion-worktrees");
    let mut out: Vec<SessionSummary> = sessions
        .into_iter()
        .filter(|s| {
            s.agent == AgentKind::Native
                && std::fs::canonicalize(&s.workspace)
                    .map(|p| {
                        p == canon_ws
                            || s.worktree_slug
                                .as_deref()
                                .filter(|slug| {
                                    !slug.is_empty()
                                        && !slug.contains('/')
                                        && !slug.contains('\\')
                                        && *slug != "."
                                        && *slug != ".."
                                })
                                .is_some_and(|slug| p == wt_root.join(slug))
                    })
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
    state.config_epoch.fetch_add(1, Ordering::Release);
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
    let is_loopback = is_loopback_url(&openai_base);
    if parsed_url.scheme() != "https" && !is_loopback {
        return Ok(ConnectionTestResult {
            ok: false,
            latency_ms: 0,
            model_count: 0,
            message: "HTTPS is required for non-local providers".into(),
        });
    }
    if eff_key.is_empty() && !is_loopback {
        return Ok(ConnectionTestResult {
            ok: false,
            latency_ms: 0,
            model_count: 0,
            message: "API key is required".into(),
        });
    }

    let url = format!("{openai_base}/models");
    let started = Instant::now();
    let client = if is_loopback {
        loopback_http_client()
    } else {
        &state.http
    };
    let mut req = client.get(&url).timeout(Duration::from_secs(8));
    if !eff_key.is_empty() {
        req = req.bearer_auth(&eff_key);
    }
    let resp = req.send().await;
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
    let epoch = state.config_epoch.load(Ordering::Acquire);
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
    let mut handles = state.handles.lock().await;
    if state.config_epoch.load(Ordering::Acquire) == epoch {
        handles.insert(summary.id.clone(), handle);
    } else {
        let _ = handle.try_send(NativeAgentControl::Cancel);
    }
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

const MAX_CONCURRENT_TERM_RUNS: usize = 4;

fn valid_custom_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 48
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("Name must be 1..48 ASCII letters, digits, '-' or '_'".into());
    }
    Ok(trimmed.to_string())
}

fn valid_run_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("Invalid terminal run_id".into());
    }
    Ok(trimmed.to_string())
}

fn is_non_symlink_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| !m.file_type().is_symlink() && m.is_dir())
        .unwrap_or(false)
}

fn check_dir_within_root(d: &Path, root: &Path, create_parents: bool) -> Result<(), String> {
    match std::fs::symlink_metadata(d) {
        Ok(m) => {
            if m.file_type().is_symlink() {
                return Err("Refusing symlink directory".into());
            }
            if !m.is_dir() {
                return Err("Expected directory".into());
            }
            let canon_d = std::fs::canonicalize(d).map_err(|e| e.to_string())?;
            if !canon_d.starts_with(root) {
                return Err("Directory escapes authorized root".into());
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if create_parents {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
                let canon_d = std::fs::canonicalize(d).map_err(|e| e.to_string())?;
                if !canon_d.starts_with(root) {
                    return Err("Directory escapes authorized root".into());
                }
            }
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    }
}

fn resolve_customization_path(
    kind: &str,
    scope: &str,
    name: &str,
    workspace_canon: Option<&Path>,
    create_parents: bool,
) -> Result<(PathBuf, PathBuf, usize), String> {
    match (kind, scope) {
        ("agents", "project") => {
            let root = workspace_canon.ok_or("Workspace required")?;
            Ok((root.join("AGENTS.md"), root.to_path_buf(), 32 * 1024))
        }
        ("rule", "project") => {
            let root = workspace_canon.ok_or("Workspace required")?;
            let clean = valid_custom_name(name)?;
            let tok = root.join(".tokion");
            let rules = tok.join("rules");
            check_dir_within_root(&tok, root, create_parents)?;
            check_dir_within_root(&rules, root, create_parents)?;
            Ok((
                rules.join(format!("{clean}.md")),
                root.to_path_buf(),
                32 * 1024,
            ))
        }
        ("command", "project") => {
            let root = workspace_canon.ok_or("Workspace required")?;
            let clean = valid_custom_name(name)?;
            let tok = root.join(".tokion");
            let cmds = tok.join("commands");
            check_dir_within_root(&tok, root, create_parents)?;
            check_dir_within_root(&cmds, root, create_parents)?;
            Ok((
                cmds.join(format!("{clean}.md")),
                root.to_path_buf(),
                16 * 1024,
            ))
        }
        ("command", "global") => {
            let clean = valid_custom_name(name)?;
            let dir = global_commands_dir()?;
            if let Ok(m) = std::fs::symlink_metadata(&dir) {
                if m.file_type().is_symlink() {
                    return Err("Refusing symlink directory".into());
                }
                if !m.is_dir() {
                    return Err("Expected directory".into());
                }
            } else if create_parents {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            }
            let root = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            Ok((dir.join(format!("{clean}.md")), root, 16 * 1024))
        }
        _ => Err("Unsupported customization kind/scope".into()),
    }
}

fn collect_customizations(workspace_canon: Option<&Path>) -> Vec<CustomizationItem> {
    let mut items = Vec::new();
    if let Some(root) = workspace_canon {
        let agents_path = root.join("AGENTS.md");
        let agents_bytes = std::fs::symlink_metadata(&agents_path)
            .ok()
            .filter(|m| !m.file_type().is_symlink() && m.is_file())
            .map(|m| m.len() as usize)
            .unwrap_or(0);
        items.push(CustomizationItem {
            kind: "agents".into(),
            scope: "project".into(),
            name: "AGENTS".into(),
            rel_path: "AGENTS.md".into(),
            bytes: agents_bytes,
        });

        let tok = root.join(".tokion");
        if is_non_symlink_dir(&tok) {
            for (sub, kind) in [("rules", "rule"), ("commands", "command")] {
                let dir = tok.join(sub);
                if !is_non_symlink_dir(&dir) {
                    continue;
                }
                if let Ok(rd) = std::fs::read_dir(&dir) {
                    let mut entries: Vec<_> = rd.flatten().collect();
                    entries.sort_by_key(|e| e.file_name());
                    for e in entries {
                        let p = e.path();
                        if p.extension().and_then(|s| s.to_str()) != Some("md") {
                            continue;
                        }
                        if let Ok(m) = std::fs::symlink_metadata(&p) {
                            if m.file_type().is_symlink() || !m.is_file() {
                                continue;
                            }
                            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                                items.push(CustomizationItem {
                                    kind: kind.into(),
                                    scope: "project".into(),
                                    name: stem.to_string(),
                                    rel_path: format!(".tokion/{sub}/{stem}.md"),
                                    bytes: m.len() as usize,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    if let Ok(gdir) = global_commands_dir() {
        if is_non_symlink_dir(&gdir) {
            if let Ok(rd) = std::fs::read_dir(&gdir) {
                let mut entries: Vec<_> = rd.flatten().collect();
                entries.sort_by_key(|e| e.file_name());
                for e in entries {
                    let p = e.path();
                    if p.extension().and_then(|s| s.to_str()) != Some("md") {
                        continue;
                    }
                    if let Ok(m) = std::fs::symlink_metadata(&p) {
                        if m.file_type().is_symlink() || !m.is_file() {
                            continue;
                        }
                        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                            items.push(CustomizationItem {
                                kind: "command".into(),
                                scope: "global".into(),
                                name: stem.to_string(),
                                rel_path: format!("~/.config/tokion-code/commands/{stem}.md"),
                                bytes: m.len() as usize,
                            });
                        }
                    }
                }
            }
        }
    }
    items
}

#[tauri::command]
async fn upsert_mcp_server(
    state: State<'_, Arc<DesktopState>>,
    input: UpsertMcpServerInput,
) -> Result<AppConfigPublic, String> {
    let mut validated = validate_mcp_server_input(&input)?;
    let mut cfg_guard = state.config.write().await;
    let mut next = DesktopConfig::load_or_create(&state.config_path)?;
    if let Some(existing) = next
        .mcp_servers
        .iter_mut()
        .find(|s| s.name == validated.name)
    {
        if !input.clear_secrets {
            let same_stdio_target = validated.transport == "stdio"
                && existing.transport == "stdio"
                && existing.command == validated.command
                && existing.args == validated.args;
            if same_stdio_target && validated.env.is_empty() && !existing.env.is_empty() {
                validated.env = existing.env.clone();
            }
            let same_http_target = validated.transport == "http"
                && existing.transport == "http"
                && existing.url == validated.url;
            if same_http_target && validated.headers.is_empty() && !existing.headers.is_empty() {
                validated.headers = existing.headers.clone();
            }
        }
        *existing = validated;
    } else {
        next.mcp_servers.push(validated);
    }
    next.save(&state.config_path)?;
    let public = next.to_public();
    *cfg_guard = next;
    state.config_epoch.fetch_add(1, Ordering::Release);
    drop(cfg_guard);
    let mut handles = state.handles.lock().await;
    for (_, h) in handles.drain() {
        let _ = h.try_send(NativeAgentControl::Cancel);
    }
    Ok(public)
}

#[tauri::command]
async fn toggle_mcp_server(
    state: State<'_, Arc<DesktopState>>,
    name: String,
    enabled: bool,
) -> Result<AppConfigPublic, String> {
    let mut cfg_guard = state.config.write().await;
    let mut next = DesktopConfig::load_or_create(&state.config_path)?;
    let server = next
        .mcp_servers
        .iter_mut()
        .find(|s| s.name == name)
        .ok_or_else(|| "MCP server not found".to_string())?;
    server.enabled = enabled;
    next.save(&state.config_path)?;
    let public = next.to_public();
    *cfg_guard = next;
    state.config_epoch.fetch_add(1, Ordering::Release);
    drop(cfg_guard);
    let mut handles = state.handles.lock().await;
    for (_, h) in handles.drain() {
        let _ = h.try_send(NativeAgentControl::Cancel);
    }
    Ok(public)
}

#[tauri::command]
async fn delete_mcp_server(
    state: State<'_, Arc<DesktopState>>,
    name: String,
) -> Result<AppConfigPublic, String> {
    let mut cfg_guard = state.config.write().await;
    let mut next = DesktopConfig::load_or_create(&state.config_path)?;
    next.mcp_servers.retain(|s| s.name != name);
    next.save(&state.config_path)?;
    let public = next.to_public();
    *cfg_guard = next;
    state.config_epoch.fetch_add(1, Ordering::Release);
    drop(cfg_guard);
    let mut handles = state.handles.lock().await;
    for (_, h) in handles.drain() {
        let _ = h.try_send(NativeAgentControl::Cancel);
    }
    Ok(public)
}

#[tauri::command]
async fn list_customizations(
    state: State<'_, Arc<DesktopState>>,
    workspace: Option<String>,
) -> Result<CustomizationsBundle, String> {
    let canon = match workspace.filter(|s| !s.trim().is_empty()) {
        Some(ws) => Some(state.ensure_allowed_workspace(&ws).await?),
        None => None,
    };
    Ok(CustomizationsBundle {
        items: collect_customizations(canon.as_deref()),
    })
}

#[tauri::command]
async fn read_customization(
    state: State<'_, Arc<DesktopState>>,
    kind: String,
    scope: String,
    name: String,
    workspace: Option<String>,
) -> Result<String, String> {
    let canon = match workspace.filter(|s| !s.trim().is_empty()) {
        Some(ws) => Some(state.ensure_allowed_workspace(&ws).await?),
        None => None,
    };
    let (path, root, max_bytes) =
        resolve_customization_path(&kind, &scope, &name, canon.as_deref(), false)?;
    if let Some(parent) = path.parent() {
        match std::fs::canonicalize(parent) {
            Ok(cp) if !cp.starts_with(&root) => return Err("Path escapes authorized root".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
            Err(e) => return Err(e.to_string()),
            Ok(_) => {}
        }
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = match opts.open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
            return Err("Refusing symlink file".into())
        }
        Err(e) => return Err(e.to_string()),
    };
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Target is not a file".into());
    }
    let mut buf = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() > max_bytes {
        return Err(format!(
            "File exceeds max editable size ({max_bytes} bytes). Open it in the File Viewer instead."
        ));
    }
    Ok(String::from_utf8_lossy(&buf).to_string())
}

#[tauri::command]
async fn save_customization(
    state: State<'_, Arc<DesktopState>>,
    kind: String,
    scope: String,
    name: String,
    workspace: Option<String>,
    content: String,
) -> Result<CustomizationsBundle, String> {
    let canon = match workspace.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(ws) => Some(state.ensure_allowed_workspace(ws).await?),
        None => None,
    };
    let (path, root, max_bytes) =
        resolve_customization_path(&kind, &scope, &name, canon.as_deref(), true)?;
    if content.len() > max_bytes {
        return Err(format!("Content exceeds max size ({max_bytes} bytes)"));
    }
    let parent = path.parent().ok_or("Invalid path")?;
    check_dir_within_root(parent, &root, false)?;
    if let Ok(m) = std::fs::symlink_metadata(&path) {
        if m.file_type().is_symlink() {
            return Err("Refusing symlink target".into());
        }
    }
    let tmp = parent.join(format!(".custom.tmp-{}", Uuid::new_v4().simple()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp).map_err(|e| e.to_string())?;
    if let Err(e) = f.write_all(content.as_bytes()).and_then(|()| f.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    drop(f);
    if check_dir_within_root(parent, &root, false).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return Err("Refusing symlink directory".into());
    }
    if let Ok(m) = std::fs::symlink_metadata(&path) {
        if m.file_type().is_symlink() {
            let _ = std::fs::remove_file(&tmp);
            return Err("Refusing symlink target".into());
        }
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(CustomizationsBundle {
        items: collect_customizations(canon.as_deref()),
    })
}

#[tauri::command]
async fn delete_customization(
    state: State<'_, Arc<DesktopState>>,
    kind: String,
    scope: String,
    name: String,
    workspace: Option<String>,
) -> Result<CustomizationsBundle, String> {
    if kind == "agents" {
        return Err("AGENTS.md cannot be deleted from here; clear its text instead".into());
    }
    let canon = match workspace.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(ws) => Some(state.ensure_allowed_workspace(ws).await?),
        None => None,
    };
    let (path, root, _) =
        resolve_customization_path(&kind, &scope, &name, canon.as_deref(), false)?;
    if let Some(parent) = path.parent() {
        match std::fs::symlink_metadata(parent) {
            Ok(m) if m.file_type().is_symlink() => return Err("Refusing symlink directory".into()),
            Ok(_) => {
                let cp = std::fs::canonicalize(parent).map_err(|e| e.to_string())?;
                if !cp.starts_with(&root) {
                    return Err("Path escapes authorized root".into());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(CustomizationsBundle {
                    items: collect_customizations(canon.as_deref()),
                });
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    if let Ok(m) = std::fs::symlink_metadata(&path) {
        if m.file_type().is_symlink() {
            return Err("Refusing symlink target".into());
        }
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
    Ok(CustomizationsBundle {
        items: collect_customizations(canon.as_deref()),
    })
}

struct Utf8StreamDecoder {
    pending: Vec<u8>,
}

impl Utf8StreamDecoder {
    fn new() -> Self {
        Self {
            pending: Vec::new(),
        }
    }

    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(s) => {
                    out.push_str(s);
                    self.pending.clear();
                    break;
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    if valid > 0 {
                        out.push_str(
                            std::str::from_utf8(&self.pending[..valid]).unwrap_or_default(),
                        );
                        self.pending.drain(..valid);
                    }
                    if let Some(err_len) = e.error_len() {
                        out.push('\u{FFFD}');
                        self.pending.drain(..err_len);
                    } else {
                        break;
                    }
                }
            }
        }
        out
    }

    fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            String::new()
        } else {
            let s = String::from_utf8_lossy(&self.pending).to_string();
            self.pending.clear();
            s
        }
    }
}

struct TermRunGuard {
    state: Arc<DesktopState>,
    id: String,
}

impl Drop for TermRunGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.state.term_cancels.try_lock() {
            map.remove(&self.id);
        } else {
            let state = Arc::clone(&self.state);
            let id = self.id.clone();
            tokio::spawn(async move {
                state.term_cancels.lock().await.remove(&id);
            });
        }
    }
}

#[cfg(unix)]
fn kill_process_group(child: &tokio::process::Child) {
    if let Some(pid) = child.id() {
        // SAFETY: negative pid targets the child's dedicated process group created via process_group(0).
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
        }
    }
}

#[cfg(not(unix))]
fn kill_process_group(_child: &tokio::process::Child) {}

#[tauri::command]
async fn run_terminal_command(
    app: AppHandle,
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
    command: String,
    run_id: Option<String>,
) -> Result<TerminalRunResult, String> {
    let canon = state.ensure_allowed_workspace(&workspace).await?;
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("Command cannot be empty".into());
    }
    let id = match run_id.filter(|s| !s.trim().is_empty()) {
        Some(raw) => valid_run_id(&raw)?,
        None => Uuid::new_v4().to_string(),
    };
    let cancel = CancellationToken::new();
    {
        let mut map = state.term_cancels.lock().await;
        if map.len() >= MAX_CONCURRENT_TERM_RUNS {
            return Err(format!(
                "Too many concurrent terminal commands (max {MAX_CONCURRENT_TERM_RUNS})"
            ));
        }
        if map.contains_key(&id) {
            return Err("A terminal command with this run_id is already active".into());
        }
        map.insert(id.clone(), cancel.clone());
    }
    let _run_guard = TermRunGuard {
        state: Arc::clone(&*state),
        id: id.clone(),
    };

    #[cfg(unix)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("/bin/sh");
        c.arg("-c").arg(trimmed);
        c.process_group(0);
        c
    };
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").arg(trimmed);
        c
    };
    let mut child = cmd
        .current_dir(&canon)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Failed spawning command: {e}"))?;

    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let (tx, mut rx) = mpsc::channel::<(&'static str, Vec<u8>)>(64);
    let stop_readers = CancellationToken::new();
    let tx_out = tx.clone();
    let stop_out = stop_readers.clone();
    let out_task = tokio::spawn(async move {
        if let Some(ref mut r) = stdout {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    _ = stop_out.cancelled() => break,
                    res = r.read(&mut buf) => {
                        match res {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if matches!(tx_out.try_send(("stdout", buf[..n].to_vec())), Err(mpsc::error::TrySendError::Closed(_))) {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    });
    let tx_err = tx.clone();
    let stop_err = stop_readers.clone();
    let err_task = tokio::spawn(async move {
        if let Some(ref mut r) = stderr {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    _ = stop_err.cancelled() => break,
                    res = r.read(&mut buf) => {
                        match res {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if matches!(tx_err.try_send(("stderr", buf[..n].to_vec())), Err(mpsc::error::TrySendError::Closed(_))) {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    });
    drop(tx);

    let max_bytes = 256 * 1024usize;
    let mut sent_bytes = 0usize;
    let mut truncated = false;
    let mut timed_out = false;
    let mut canceled = false;
    let mut exit_status: Option<std::process::ExitStatus> = None;
    let mut dec_out = Utf8StreamDecoder::new();
    let mut dec_err = Utf8StreamDecoder::new();
    let mut emit_chunk = |stream: &str, data: &str| {
        if data.is_empty() {
            return;
        }
        if sent_bytes < max_bytes {
            let rem = max_bytes - sent_bytes;
            let slice = if data.len() > rem {
                truncated = true;
                let mut end = rem;
                while end > 0 && !data.is_char_boundary(end) {
                    end -= 1;
                }
                &data[..end]
            } else {
                data
            };
            sent_bytes += slice.len();
            let _ = app.emit(
                "tokion://term",
                &TerminalChunkEvent {
                    run_id: id.clone(),
                    stream: stream.to_string(),
                    data: slice.to_string(),
                },
            );
        } else {
            truncated = true;
        }
    };

    let deadline = tokio::time::sleep(Duration::from_secs(120));
    tokio::pin!(deadline);
    let mut wait_done = false;
    let mut rx_done = false;

    while !wait_done || !rx_done {
        tokio::select! {
            _ = cancel.cancelled() => {
                canceled = true;
                kill_process_group(&child);
                let _ = child.kill().await;
                break;
            }
            _ = &mut deadline => {
                timed_out = true;
                kill_process_group(&child);
                let _ = child.kill().await;
                break;
            }
            res = child.wait(), if !wait_done => {
                exit_status = res.ok();
                wait_done = true;
            }
            chunk = rx.recv(), if !rx_done => {
                match chunk {
                    Some((stream, bytes)) => {
                        let text = if stream == "stdout" {
                            dec_out.push(&bytes)
                        } else {
                            dec_err.push(&bytes)
                        };
                        emit_chunk(stream, &text);
                    }
                    None => {
                        rx_done = true;
                    }
                }
            }
        }
    }

    stop_readers.cancel();
    if exit_status.is_none() {
        exit_status = tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .ok()
            .and_then(|r| r.ok());
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), out_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), err_task).await;
    let tail_out = dec_out.finish();
    let tail_err = dec_err.finish();
    emit_chunk("stdout", &tail_out);
    emit_chunk("stderr", &tail_err);

    Ok(TerminalRunResult {
        run_id: id,
        exit_code: exit_status.and_then(|s| s.code()),
        timed_out,
        canceled,
        truncated,
    })
}

#[tauri::command]
async fn cancel_terminal_command(
    state: State<'_, Arc<DesktopState>>,
    run_id: String,
) -> Result<(), String> {
    if let Some(tok) = state.term_cancels.lock().await.get(&run_id) {
        tok.cancel();
    }
    Ok(())
}

// ── Interactive PTY (xterm.js) ───────────────────────────────────────────────

#[tauri::command]
async fn spawn_pty(
    app: AppHandle,
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
    cols: u16,
    rows: u16,
) -> Result<String, String> {
    let canon = state.ensure_allowed_workspace(&workspace).await?;
    let st = Arc::clone(&*state);
    tokio::task::spawn_blocking(move || st.pty.spawn(app, &canon, cols, rows))
        .await
        .map_err(|e| format!("PTY spawn task failed: {e}"))?
}

#[tauri::command]
async fn write_pty(
    state: State<'_, Arc<DesktopState>>,
    pty_id: String,
    data_b64: String,
) -> Result<(), String> {
    let st = Arc::clone(&*state);
    tokio::task::spawn_blocking(move || st.pty.write(&pty_id, &data_b64))
        .await
        .map_err(|e| format!("PTY write task failed: {e}"))?
}

#[tauri::command]
async fn resize_pty(
    state: State<'_, Arc<DesktopState>>,
    pty_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let st = Arc::clone(&*state);
    tokio::task::spawn_blocking(move || st.pty.resize(&pty_id, cols, rows))
        .await
        .map_err(|e| format!("PTY resize task failed: {e}"))?
}

#[tauri::command]
async fn kill_pty(state: State<'_, Arc<DesktopState>>, pty_id: String) -> Result<(), String> {
    let st = Arc::clone(&*state);
    tokio::task::spawn_blocking(move || st.pty.kill(&pty_id))
        .await
        .map_err(|e| format!("PTY kill task failed: {e}"))?
}

// ── 1-Click Device Auth, Live Balance & Safe External URL Opener ─────────────

#[derive(Debug, Clone, Serialize)]
pub struct DeviceAuthStartResult {
    pub flow_id: String,
    pub user_code: String,
    pub verification_url: String,
    pub expires_in: u64,
    pub interval_sec: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountBalanceInfo {
    pub provider: ProviderPreset,
    pub balance_rub: Option<f64>,
    pub balance_usd: Option<f64>,
    pub topup_url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceAuthPollResult {
    pub status: String,
    pub config: Option<AppConfigPublic>,
    pub balance: Option<AccountBalanceInfo>,
}

fn provider_origin(provider: &ProviderPreset) -> Result<&'static str, String> {
    match provider {
        ProviderPreset::Apirf => Ok("https://apirf.ru"),
        ProviderPreset::Tokion => Ok("https://tokion.io"),
        _ => Err("1-click sign-in is available for APIrf and Tokion presets".into()),
    }
}

fn provider_topup_url(provider: &ProviderPreset) -> &'static str {
    match provider {
        ProviderPreset::Apirf => "https://apirf.ru/kabinet",
        ProviderPreset::Tokion => "https://tokion.io/app/",
        _ => "https://tokion.io/app/",
    }
}

fn validate_external_https_url(raw: &str) -> Result<String, String> {
    let parsed = reqwest::Url::parse(raw.trim()).map_err(|e| format!("Invalid URL: {e}"))?;
    if parsed.scheme() != "https" || parsed.host_str().is_none() {
        return Err("Only valid https:// URLs can be opened externally".into());
    }
    Ok(parsed.to_string())
}

#[tauri::command]
async fn open_external_url(url: String) -> Result<(), String> {
    let clean = validate_external_https_url(&url)?;
    #[cfg(target_os = "macos")]
    let spawned = std::process::Command::new("open").arg(&clean).spawn();
    #[cfg(target_os = "linux")]
    let spawned = std::process::Command::new("xdg-open").arg(&clean).spawn();
    #[cfg(target_os = "windows")]
    let spawned = std::process::Command::new("rundll32")
        .arg("url.dll,FileProtocolHandler")
        .arg(&clean)
        .spawn();
    spawned
        .map(|_| ())
        .map_err(|e| format!("Failed to open browser: {e}"))
}

#[tauri::command]
async fn start_device_auth(
    state: State<'_, Arc<DesktopState>>,
    provider: ProviderPreset,
) -> Result<DeviceAuthStartResult, String> {
    let origin = provider_origin(&provider)?;
    let url = format!("{origin}/api/v1/code/device/start");
    let start_epoch = state.config_epoch.load(Ordering::Acquire);
    let resp = state
        .auth_http
        .post(&url)
        .send()
        .await
        .map_err(|e| format!("Failed reaching {origin}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Provider returned HTTP {}", resp.status()));
    }
    let val: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid device auth response: {e}"))?;
    let device_code = val
        .get("device_code")
        .and_then(|v| v.as_str())
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Missing or invalid device_code")?
        .to_string();
    let user_code = val
        .get("user_code")
        .and_then(|v| v.as_str())
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 32
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .ok_or("Missing or invalid user_code")?
        .to_string();
    let verification_url = val
        .get("verification_url")
        .and_then(|v| v.as_str())
        .ok_or("Missing verification_url")?
        .to_string();
    if verification_url.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("Verification URL contains control characters".into());
    }
    let origin_parsed = reqwest::Url::parse(origin).map_err(|e| format!("Invalid origin: {e}"))?;
    let ver_parsed = reqwest::Url::parse(&verification_url)
        .map_err(|e| format!("Invalid verification URL: {e}"))?;
    if ver_parsed.scheme() != "https"
        || ver_parsed.host_str() != origin_parsed.host_str()
        || ver_parsed.path() != "/code/connect"
    {
        return Err("Verification URL origin or path mismatch".into());
    }
    let flow_id = Uuid::new_v4().to_string();
    {
        let mut pending = state.pending_device_auth.lock().await;
        if pending.len() >= 16 {
            pending.clear();
        }
        pending.insert(flow_id.clone(), (provider, device_code, start_epoch));
    }
    Ok(DeviceAuthStartResult {
        flow_id,
        user_code,
        verification_url: ver_parsed.to_string(),
        expires_in: val
            .get("expires_in")
            .and_then(|v| v.as_u64())
            .unwrap_or(600),
        interval_sec: val
            .get("interval_sec")
            .and_then(|v| v.as_u64())
            .unwrap_or(3),
    })
}

#[tauri::command]
async fn poll_device_auth(
    state: State<'_, Arc<DesktopState>>,
    flow_id: String,
) -> Result<DeviceAuthPollResult, String> {
    let (provider, device_code, start_epoch) = state
        .pending_device_auth
        .lock()
        .await
        .get(&flow_id)
        .cloned()
        .ok_or_else(|| "Sign-in flow not found or expired".to_string())?;
    let origin = provider_origin(&provider)?;
    let url = format!("{origin}/api/v1/code/device/poll");
    let resp = state
        .auth_http
        .post(&url)
        .json(&serde_json::json!({ "device_code": device_code }))
        .send()
        .await
        .map_err(|e| format!("Polling {origin} failed: {e}"))?;
    if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Ok(DeviceAuthPollResult {
            status: "slow_down".into(),
            config: None,
            balance: None,
        });
    }
    if !resp.status().is_success() {
        let code = resp.status();
        if matches!(
            code,
            reqwest::StatusCode::BAD_REQUEST
                | reqwest::StatusCode::NOT_FOUND
                | reqwest::StatusCode::GONE
        ) {
            state.pending_device_auth.lock().await.remove(&flow_id);
        }
        return Err(format!("Provider returned HTTP {code}"));
    }
    let val: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid poll response: {e}"))?;
    let status = val
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("pending")
        .to_string();
    if status != "approved" {
        if matches!(status.as_str(), "expired" | "denied" | "consumed") {
            state.pending_device_auth.lock().await.remove(&flow_id);
        }
        return Ok(DeviceAuthPollResult {
            status,
            config: None,
            balance: None,
        });
    }
    let api_key = val
        .get("api_key")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Approved response missing api_key")?
        .to_string();

    // Persist API key atomically inside Rust config (never send raw key to JS!).
    let mut cfg_guard = state.config.write().await;
    if state.config_epoch.load(Ordering::Acquire) != start_epoch {
        state.pending_device_auth.lock().await.remove(&flow_id);
        return Err("Configuration changed during sign-in; please retry".into());
    }
    let mut next = DesktopConfig::load_or_create(&state.config_path)?;
    next.provider = provider.clone();
    next.api_key = api_key;
    next.save(&state.config_path)?;
    let public = next.to_public();
    *cfg_guard = next;
    state.config_epoch.fetch_add(1, Ordering::Release);
    drop(cfg_guard);
    state.pending_device_auth.lock().await.remove(&flow_id);
    let mut handles = state.handles.lock().await;
    for (_, h) in handles.drain() {
        let _ = h.try_send(NativeAgentControl::Cancel);
    }

    let balance = Some(AccountBalanceInfo {
        provider: provider.clone(),
        balance_rub: val.get("balance_rub").and_then(|v| v.as_f64()),
        balance_usd: val.get("balance_usd").and_then(|v| v.as_f64()),
        topup_url: provider_topup_url(&provider).to_string(),
    });
    Ok(DeviceAuthPollResult {
        status: "approved".into(),
        config: Some(public),
        balance,
    })
}

#[tauri::command]
async fn get_account_balance(
    state: State<'_, Arc<DesktopState>>,
) -> Result<Option<AccountBalanceInfo>, String> {
    let (provider, api_key) = {
        let cfg = state.config.read().await;
        (cfg.provider.clone(), cfg.api_key.trim().to_string())
    };
    if api_key.is_empty() {
        return Ok(None);
    }
    let Ok(origin) = provider_origin(&provider) else {
        return Ok(None);
    };
    let url = format!("{origin}/api/v1/account");
    let resp = state
        .auth_http
        .get(&url)
        .bearer_auth(&api_key)
        .send()
        .await
        .map_err(|e| format!("Balance check failed: {e}"))?;
    if !resp.status().is_success() {
        return Ok(None);
    }
    let val: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid account JSON: {e}"))?;
    let u = val.get("user").unwrap_or(&val);
    Ok(Some(AccountBalanceInfo {
        provider: provider.clone(),
        balance_rub: u.get("balance_rub").and_then(|v| v.as_f64()),
        balance_usd: u.get("balance_usd").and_then(|v| v.as_f64()),
        topup_url: provider_topup_url(&provider).to_string(),
    }))
}

// ── Parallel Git Worktrees ───────────────────────────────────────────────────

#[tauri::command]
async fn list_worktrees(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
) -> Result<Vec<WorktreeInfo>, String> {
    let canon = state.ensure_allowed_workspace(&workspace).await?;
    let allowed: Vec<PathBuf> = state
        .allowed_workspaces
        .read()
        .await
        .iter()
        .cloned()
        .collect();
    wt_list(&canon, &allowed).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn create_worktree_session(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
    slug: String,
    base_ref: Option<String>,
    mode: AgentMode,
    model: Option<String>,
) -> Result<SessionSummary, String> {
    let canon = state.ensure_allowed_workspace(&workspace).await?;
    let allowed: Vec<PathBuf> = state
        .allowed_workspaces
        .read()
        .await
        .iter()
        .cloned()
        .collect();
    let wt = wt_create(&canon, &allowed, slug.trim(), base_ref.as_deref())
        .await
        .map_err(|e| e.to_string())?;
    let wt_canon = state.allow_workspace(Path::new(&wt.path)).await?;

    let epoch = state.config_epoch.load(Ordering::Acquire);
    let cfg = state.config.read().await.clone();
    let eff_model = model
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| cfg.default_model.clone());
    let now = Utc::now();
    let summary = SessionSummary {
        id: Uuid::new_v4().to_string(),
        title: format!("wt: {}", wt.slug),
        agent: AgentKind::Native,
        mode,
        model: Some(eff_model.clone()),
        workspace: wt_canon.to_string_lossy().to_string(),
        worktree_slug: Some(wt.slug.clone()),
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
        workspace: wt_canon,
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
    let mut handles = state.handles.lock().await;
    if state.config_epoch.load(Ordering::Acquire) == epoch {
        handles.insert(summary.id.clone(), handle);
    } else {
        let _ = handle.try_send(NativeAgentControl::Cancel);
    }
    Ok(summary)
}

#[tauri::command]
async fn remove_worktree(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
    slug: String,
    force: bool,
) -> Result<(), String> {
    let clean_slug = slug.trim();
    tokion_code_core::worktree::validate_slug(clean_slug).map_err(|e| e.to_string())?;
    let canon = state.ensure_allowed_workspace(&workspace).await?;
    let allowed: Vec<PathBuf> = state
        .allowed_workspaces
        .read()
        .await
        .iter()
        .cloned()
        .collect();
    let wt_root = std::fs::canonicalize(canon.join(".tokion-worktrees"))
        .map_err(|_| "worktree directory not found".to_string())?;
    if !wt_root.starts_with(&canon) {
        return Err("worktree root escapes workspace".into());
    }
    let target_raw = wt_root.join(clean_slug);
    let meta =
        std::fs::symlink_metadata(&target_raw).map_err(|_| "worktree not found".to_string())?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("worktree path is not a regular directory".into());
    }
    let canon_wt =
        std::fs::canonicalize(&target_raw).map_err(|_| "worktree path inaccessible".to_string())?;
    if canon_wt != target_raw
        || canon_wt.parent() != Some(wt_root.as_path())
        || !canon_wt.starts_with(&wt_root)
    {
        return Err("worktree path escapes workspace".into());
    }
    // Check dirty guard BEFORE canceling active agent handles.
    if !force {
        let out = tokio::time::timeout(
            GIT_META_TIMEOUT,
            tokio::process::Command::new("git")
                .arg("-C")
                .arg(&canon_wt)
                .args(["status", "--porcelain"])
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| "git status timed out".to_string())?
        .map_err(|e| format!("git status failed: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("git status failed: {stderr}"));
        }
        if !String::from_utf8_lossy(&out.stdout).trim().is_empty() {
            return Err("worktree has uncommitted changes; pass force=true to discard".into());
        }
    }
    // Cancel only active sessions bound to this exact worktree path.
    let target_sids: Vec<String> = state
        .sessions
        .lock()
        .await
        .values()
        .filter(|s| {
            s.worktree_slug.as_deref() == Some(clean_slug)
                && std::fs::canonicalize(&s.workspace)
                    .map(|p| p == canon_wt)
                    .unwrap_or(false)
        })
        .map(|s| s.id.clone())
        .collect();
    {
        let mut handles = state.handles.lock().await;
        for sid in &target_sids {
            if let Some(h) = handles.remove(sid) {
                let _ = h.try_send(NativeAgentControl::Cancel);
            }
        }
    }
    wt_remove(&canon, &allowed, clean_slug, force)
        .await
        .map_err(|e| e.to_string())?;
    state.allowed_workspaces.write().await.remove(&canon_wt);
    Ok(())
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
    let status_ok = status.status.success();
    let diff_ok = diff.status.success();
    if !status_ok {
        let stderr = String::from_utf8_lossy(&status.stderr).trim().to_string();
        return Err(format!("git status failed: {stderr}"));
    }
    if !diff_ok {
        let stderr = String::from_utf8_lossy(&diff.stderr).trim().to_string();
        return Err(format!("git diff failed: {stderr}"));
    }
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

const MAX_PATCH_BYTES: usize = 256 * 1024;
const GIT_APPLY_TIMEOUT: Duration = Duration::from_secs(10);
const DIFF_TRUNCATED_MARKER: &str = "…[diff truncated]";

fn validate_rel_patch_path(workspace: &Path, raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed == "/dev/null" {
        return Err("New/deleted file patches are not supported via hunk apply".into());
    }
    let clean = trimmed
        .strip_prefix("a/")
        .or_else(|| trimmed.strip_prefix("b/"))
        .unwrap_or(trimmed);
    if clean.is_empty()
        || clean.starts_with('/')
        || clean.starts_with('\\')
        || clean.contains('\0')
        || (clean.len() >= 2 && clean.as_bytes()[1] == b':')
    {
        return Err("Invalid patch path".into());
    }
    let rel = Path::new(clean);
    let mut cur = workspace.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                if seg.to_string_lossy().eq_ignore_ascii_case(".git") {
                    return Err("Patching .git internals is forbidden".into());
                }
                cur.push(seg);
                match std::fs::symlink_metadata(&cur) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Err("Refusing to patch through symlink path".into());
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("Failed inspecting patch path: {e}")),
                }
            }
            Component::CurDir => {}
            _ => return Err("Patch path traversal is forbidden".into()),
        }
    }
    if let Some(parent) = cur.parent() {
        if parent.exists() {
            let canon_parent =
                std::fs::canonicalize(parent).map_err(|e| format!("Invalid patch parent: {e}"))?;
            if !canon_parent.starts_with(workspace) {
                return Err("Patch path escapes workspace".into());
            }
        }
    }
    Ok(())
}

fn split_diff_git_paths(rest: &str) -> Result<(&str, &str), String> {
    let trimmed = rest.trim();
    // Handle filenames with spaces by splitting on " b/" when prefixed with "a/".
    if let Some(after_a) = trimmed.strip_prefix("a/") {
        if let Some(idx) = after_a.find(" b/") {
            let old_path = &trimmed[..idx + 2];
            let new_path = &trimmed[idx + 3..];
            if !old_path.is_empty() && !new_path.is_empty() {
                return Ok((old_path, new_path));
            }
        }
    }
    Err("Malformed diff --git header".into())
}

pub fn validate_single_file_patch(workspace: &Path, patch: &str) -> Result<(), String> {
    if patch.trim().is_empty() {
        return Err("Patch cannot be empty".into());
    }
    if patch.len() > MAX_PATCH_BYTES {
        return Err("Patch exceeds maximum size (256 KiB)".into());
    }
    if patch.contains('\0') {
        return Err("Patch contains NUL bytes".into());
    }
    if patch.contains(DIFF_TRUNCATED_MARKER) {
        return Err("Cannot apply a truncated diff hunk".into());
    }
    let canon_ws =
        std::fs::canonicalize(workspace).map_err(|e| format!("Invalid workspace path: {e}"))?;

    let mut diff_headers = 0usize;
    let mut hunk_headers = 0usize;
    let mut old_headers = 0usize;
    let mut new_headers = 0usize;
    let mut in_hunk = false;
    let mut git_old: Option<String> = None;
    let mut git_new: Option<String> = None;

    for line in patch.lines() {
        if in_hunk {
            // Inside a hunk body, allow content lines starting with '+', '-', ' ', or '\' only;
            // new diff/hunk boundaries must be parsed strictly.
            if line.starts_with("diff --git ") {
                return Err("Patch must target exactly one file".into());
            }
            if line.starts_with("@@ ") {
                hunk_headers += 1;
            } else if !line.starts_with('+')
                && !line.starts_with('-')
                && !line.starts_with(' ')
                && !line.starts_with('\\')
                && !line.is_empty()
            {
                return Err("Unexpected line inside hunk body".into());
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("diff --git ") {
            diff_headers += 1;
            let (old_p, new_p) = split_diff_git_paths(rest)?;
            validate_rel_patch_path(&canon_ws, old_p)?;
            validate_rel_patch_path(&canon_ws, new_p)?;
            git_old = Some(old_p.to_string());
            git_new = Some(new_p.to_string());
        } else if line.starts_with("@@ ") {
            in_hunk = true;
            hunk_headers += 1;
        } else if let Some(rest) = line.strip_prefix("--- ") {
            old_headers += 1;
            validate_rel_patch_path(&canon_ws, rest)?;
            if let Some(ref expected) = git_old {
                if rest.trim() != expected {
                    return Err("Patch --- header does not match diff --git header".into());
                }
            }
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            new_headers += 1;
            validate_rel_patch_path(&canon_ws, rest)?;
            if let Some(ref expected) = git_new {
                if rest.trim() != expected {
                    return Err("Patch +++ header does not match diff --git header".into());
                }
            }
        } else if line.starts_with("GIT binary patch")
            || line.starts_with("rename from ")
            || line.starts_with("rename to ")
            || line.starts_with("copy from ")
            || line.starts_with("copy to ")
            || line.starts_with("new file mode ")
            || line.starts_with("deleted file mode ")
            || line.starts_with("old mode ")
            || line.starts_with("new mode ")
        {
            return Err("Unsupported patch directive for hunk apply".into());
        }
    }

    if diff_headers != 1 {
        return Err("Patch must target exactly one file".into());
    }
    if old_headers != 1 || new_headers != 1 {
        return Err("Patch must include exactly one --- and +++ header".into());
    }
    if hunk_headers != 1 {
        return Err("Patch must contain exactly one hunk".into());
    }
    Ok(())
}

pub async fn apply_diff_hunk_impl(
    workspace: &Path,
    patch: &str,
    action: &str,
) -> Result<(), String> {
    if !matches!(action, "stage" | "revert") {
        return Err("Hunk action must be 'stage' or 'revert'".into());
    }
    validate_single_file_patch(workspace, patch)?;

    let mut args = vec![
        "-C",
        workspace.to_str().ok_or("Invalid UTF-8 workspace path")?,
        "apply",
    ];
    if action == "stage" {
        args.push("--cached");
    } else {
        args.push("-R");
    }
    args.push("-");

    let mut child = tokio::process::Command::new("git")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Failed running git apply: {e}"))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Failed opening git apply stdin".to_string())?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed opening git apply stdout".to_string())?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Failed opening git apply stderr".to_string())?;
    let payload = if patch.ends_with('\n') {
        patch.as_bytes().to_vec()
    } else {
        let mut b = patch.as_bytes().to_vec();
        b.push(b'\n');
        b
    };

    let io_res = tokio::time::timeout(GIT_APPLY_TIMEOUT, async move {
        let write_fut = async move {
            use tokio::io::AsyncWriteExt;
            stdin.write_all(&payload).await?;
            stdin.shutdown().await?;
            Ok::<(), std::io::Error>(())
        };
        let out_fut = async move {
            let mut buf = Vec::new();
            stdout.read_to_end(&mut buf).await?;
            Ok::<Vec<u8>, std::io::Error>(buf)
        };
        let err_fut = async move {
            let mut buf = Vec::new();
            stderr.read_to_end(&mut buf).await?;
            Ok::<Vec<u8>, std::io::Error>(buf)
        };
        let (wr, _, er) = tokio::join!(write_fut, out_fut, err_fut);
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((wr, er, status))
    })
    .await;

    let (wr, er, status) = match io_res {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Err(format!("git apply failed: {e}")),
        Err(_) => return Err("git apply timed out".into()),
    };
    if !status.success() {
        let err_bytes = er.unwrap_or_default();
        let stderr_txt = String::from_utf8_lossy(&err_bytes).trim().to_string();
        return Err(if stderr_txt.is_empty() {
            format!("git apply exited with {status}")
        } else {
            stderr_txt
        });
    }
    if let Err(e) = wr {
        return Err(format!("Failed writing patch to git: {e}"));
    }
    Ok(())
}

#[tauri::command]
async fn apply_diff_hunk(
    state: State<'_, Arc<DesktopState>>,
    workspace: String,
    patch: String,
    action: String,
) -> Result<DiffResult, String> {
    let canon = state.ensure_allowed_workspace(&workspace).await?;
    apply_diff_hunk_impl(&canon, &patch, &action).await?;
    Ok(
        get_workspace_diff(state, canon.to_string_lossy().to_string())
            .await
            .unwrap_or(DiffResult {
                status: String::new(),
                diff: String::new(),
            }),
    )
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
            upsert_mcp_server,
            toggle_mcp_server,
            delete_mcp_server,
            list_customizations,
            read_customization,
            save_customization,
            delete_customization,
            run_terminal_command,
            cancel_terminal_command,
            spawn_pty,
            write_pty,
            resize_pty,
            kill_pty,
            start_device_auth,
            poll_device_auth,
            get_account_balance,
            open_external_url,
            list_worktrees,
            create_worktree_session,
            remove_worktree,
            get_workspace_context,
            get_workspace_diff,
            apply_diff_hunk,
            check_release_update,
            resolve_approval,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Tokion Code desktop app")
        .run(|app, ev| {
            if matches!(ev, tauri::RunEvent::Exit) {
                if let Some(s) = app.try_state::<Arc<DesktopState>>() {
                    s.pty.kill_all();
                }
            }
        });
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
    fn filters_worktree_sessions_by_exact_path() {
        let ws = tempfile::tempdir().unwrap();
        let wt_dir = ws.path().join(".tokion-worktrees/feat-1");
        let nested_dir = wt_dir.join("sub");
        std::fs::create_dir_all(&nested_dir).unwrap();
        let now = Utc::now();
        let make = |id: &str, path: &Path, slug: Option<&str>| SessionSummary {
            id: id.into(),
            title: id.into(),
            agent: AgentKind::Native,
            mode: AgentMode::Build,
            model: None,
            workspace: path.to_string_lossy().into(),
            worktree_slug: slug.map(str::to_string),
            status: SessionStatus::Idle,
            created_at: now,
            updated_at: now,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            estimated_cost_usd: 0.0,
        };
        let list = vec![
            make("exact-wt", &wt_dir, Some("feat-1")),
            make("nested-spoof", &nested_dir, Some("feat-1")),
            make("traversal-spoof", &wt_dir, Some("../evil")),
        ];
        let filtered = filter_workspace_sessions(list, ws.path());
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "exact-wt");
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

    #[test]
    fn customizations_crud_validates_names_and_blocks_symlinks() {
        let ws = tempfile::tempdir().unwrap();
        let ws_canon = std::fs::canonicalize(ws.path()).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("secret.md");
        std::fs::write(&outside_file, "SECRET").unwrap();

        let (path, _root, _) =
            resolve_customization_path("rule", "project", "Rust_Rules", Some(&ws_canon), true)
                .unwrap();
        assert!(path.ends_with(".tokion/rules/Rust_Rules.md"));
        std::fs::write(&path, "# Rust rules").unwrap();
        let items = collect_customizations(Some(&ws_canon));
        assert!(items
            .iter()
            .any(|i| i.kind == "rule" && i.name == "Rust_Rules"));
        assert!(
            resolve_customization_path("rule", "project", "../bad", Some(&ws_canon), false)
                .is_err()
        );

        #[cfg(unix)]
        {
            let ws2 = tempfile::tempdir().unwrap();
            let ws2_canon = std::fs::canonicalize(ws2.path()).unwrap();
            std::fs::create_dir_all(ws2_canon.join(".tokion")).unwrap();
            std::os::unix::fs::symlink(outside.path(), ws2_canon.join(".tokion/rules")).unwrap();
            assert!(resolve_customization_path(
                "rule",
                "project",
                "secret",
                Some(&ws2_canon),
                false
            )
            .is_err());

            let raw = "Привет".as_bytes();
            let mut dec = Utf8StreamDecoder::new();
            let mut joined = dec.push(&raw[..3]);
            joined.push_str(&dec.push(&raw[3..]));
            joined.push_str(&dec.finish());
            assert_eq!(joined, "Привет");
        }
    }

    #[test]
    fn device_auth_helpers_reject_unsafe_urls_and_presets() {
        assert_eq!(
            provider_origin(&ProviderPreset::Apirf).unwrap(),
            "https://apirf.ru"
        );
        assert_eq!(
            provider_origin(&ProviderPreset::Tokion).unwrap(),
            "https://tokion.io"
        );
        assert!(provider_origin(&ProviderPreset::Ollama).is_err());
        assert!(provider_origin(&ProviderPreset::Custom).is_err());
        assert!(
            validate_external_https_url("https://apirf.ru/code/connect?code=AB12-CD34").is_ok()
        );
        assert!(validate_external_https_url("http://apirf.ru/").is_err());
        assert!(validate_external_https_url("javascript:alert(1)").is_err());
        assert!(validate_external_https_url("file:///etc/passwd").is_err());
    }

    #[tokio::test]
    async fn apply_diff_hunk_validates_and_stages_or_reverts_cleanly() {
        let ws = tempfile::tempdir().unwrap();
        let ws_path = ws.path();

        let bad_traversal =
            "diff --git a/../evil b/../evil\n--- a/../evil\n+++ b/../evil\n@@ -1 +1 @@\n-a\n+b\n";
        assert!(validate_single_file_patch(ws_path, bad_traversal).is_err());

        let bad_multi = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-1\n+2\ndiff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-1\n+2\n";
        assert!(validate_single_file_patch(ws_path, bad_multi).is_err());

        let bad_truncated = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-1\n+2\n…[diff truncated]\n";
        assert!(validate_single_file_patch(ws_path, bad_truncated).is_err());

        let bad_git = "diff --git a/.GIT/config b/.GIT/config\n--- a/.GIT/config\n+++ b/.GIT/config\n@@ -1 +1 @@\n-1\n+2\n";
        assert!(validate_single_file_patch(ws_path, bad_git).is_err());

        let bad_rename = "diff --git a/a.txt b/b.txt\nrename from a.txt\nrename to b.txt\n--- a/a.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-1\n+2\n";
        assert!(validate_single_file_patch(ws_path, bad_rename).is_err());

        let ok_body_dashes = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n---- removed\n++++ added\n";
        assert!(validate_single_file_patch(ws_path, ok_body_dashes).is_ok());

        let run_git = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .arg("-C")
                .arg(ws_path)
                .args(args)
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        run_git(&["init"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "user.name", "Test"]);
        let orig = (1..=20)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(ws_path.join("hello.txt"), &orig).unwrap();
        run_git(&["add", "hello.txt"]);
        run_git(&["commit", "-m", "init"]);

        let modified = orig
            .replace("line2\n", "line2-mod\n")
            .replace("line18\n", "line18-mod\n");
        std::fs::write(ws_path.join("hello.txt"), &modified).unwrap();
        let diff_out = std::process::Command::new("git")
            .arg("-C")
            .arg(ws_path)
            .args(["diff", "hello.txt"])
            .output()
            .unwrap();
        let full_diff = String::from_utf8(diff_out.stdout).unwrap();
        // Multi-hunk patch must be rejected by single-hunk validator.
        assert!(validate_single_file_patch(ws_path, &full_diff).is_err());

        // Extract only the FIRST hunk with headers and stage it independently.
        let mut header = Vec::new();
        let mut hunk1 = Vec::new();
        let mut hunk_seen = 0;
        for line in full_diff.lines() {
            if line.starts_with("@@ ") {
                hunk_seen += 1;
                if hunk_seen == 2 {
                    break;
                }
            }
            if hunk_seen == 0 {
                header.push(line);
            } else {
                hunk1.push(line);
            }
        }
        let patch1 = [header, hunk1].concat().join("\n") + "\n";
        assert!(validate_single_file_patch(ws_path, &patch1).is_ok());

        apply_diff_hunk_impl(ws_path, &patch1, "stage")
            .await
            .unwrap();
        let staged_txt = String::from_utf8(
            std::process::Command::new("git")
                .arg("-C")
                .arg(ws_path)
                .args(["show", ":hello.txt"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(staged_txt.contains("line2-mod\n"));
        assert!(!staged_txt.contains("line18-mod\n"));

        // Revert first hunk from working tree leaves line18-mod intact.
        apply_diff_hunk_impl(ws_path, &patch1, "revert")
            .await
            .unwrap();
        let wt_txt = std::fs::read_to_string(ws_path.join("hello.txt")).unwrap();
        assert!(!wt_txt.contains("line2-mod\n"));
        assert!(wt_txt.contains("line18-mod\n"));
    }
}
