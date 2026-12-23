//! Unified agent adapter interface and provider environment builder.

pub mod claude;
pub mod codex;
pub mod opencode;
pub mod pty;

use std::collections::HashMap;
use std::path::Path;

use tokio::sync::mpsc;
use tokion_code_protocol::{AgentMode, ApprovalPolicy, DaemonEvent};

use crate::approval::ApprovalBroker;
use crate::config::DaemonConfig;

pub struct AgentEnv {
    pub vars: HashMap<String, String>,
    pub default_model: Option<String>,
}

impl AgentEnv {
    pub fn from_config(cfg: &DaemonConfig) -> Self {
        let mut vars = HashMap::new();
        let openai_base = cfg.openai_base_url();
        let anthropic_base = cfg.anthropic_base_url();
        if !cfg.api_key.trim().is_empty() {
            let key = cfg.api_key.trim().to_string();
            vars.insert("TOKION_API_KEY".into(), key.clone());
            vars.insert("OPENAI_API_KEY".into(), key.clone());
            if !anthropic_base.is_empty() {
                vars.insert("ANTHROPIC_BASE_URL".into(), anthropic_base.to_string());
                vars.insert("ANTHROPIC_AUTH_TOKEN".into(), key.clone());
                // Explicit empty string prevents Claude Code from conflicting with native logins.
                vars.insert("ANTHROPIC_API_KEY".into(), String::new());
            }
            if !openai_base.is_empty() {
                vars.insert("OPENAI_BASE_URL".into(), openai_base.to_string());
                vars.insert("OPENAI_API_BASE".into(), openai_base.to_string());
            }
        }
        let default_model = if cfg.default_model.trim().is_empty() {
            None
        } else {
            Some(cfg.default_model.trim().to_string())
        };
        Self {
            vars,
            default_model,
        }
    }
}

#[derive(Clone)]
pub struct SpawnContext {
    pub session_id: String,
    pub workspace: std::path::PathBuf,
    pub model: Option<String>,
    pub initial_prompt: Option<String>,
    pub command: Option<Vec<String>>,
    pub env: HashMap<String, String>,
    pub approval_policy: ApprovalPolicy,
    pub approvals: ApprovalBroker,
    pub events_tx: mpsc::Sender<DaemonEvent>,
}

pub enum AgentControl {
    Prompt(String),
    PtyInput(String),
    Resize { cols: u16, rows: u16 },
    SetMode(AgentMode),
    UndoCheckpoint(String),
    Compact,
    Cancel,
}

#[derive(Clone)]
pub struct AgentHandle {
    tx: mpsc::Sender<AgentControl>,
}

impl AgentHandle {
    pub fn new(tx: mpsc::Sender<AgentControl>) -> Self {
        Self { tx }
    }

    pub async fn send_prompt(&self, text: String) -> Result<(), String> {
        self.tx
            .send(AgentControl::Prompt(text))
            .await
            .map_err(|_| "agent session closed".to_string())
    }

    pub async fn send_pty_input(&self, data: String) -> Result<(), String> {
        self.tx
            .send(AgentControl::PtyInput(data))
            .await
            .map_err(|_| "agent session closed".to_string())
    }

    pub async fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        self.tx
            .send(AgentControl::Resize { cols, rows })
            .await
            .map_err(|_| "agent session closed".to_string())
    }

    pub async fn set_mode(&self, mode: AgentMode) -> Result<(), String> {
        self.tx
            .send(AgentControl::SetMode(mode))
            .await
            .map_err(|_| "agent session closed".to_string())
    }

    pub async fn undo_checkpoint(&self, checkpoint_id: String) -> Result<(), String> {
        self.tx
            .send(AgentControl::UndoCheckpoint(checkpoint_id))
            .await
            .map_err(|_| "agent session closed".to_string())
    }

    pub async fn compact(&self) -> Result<(), String> {
        self.tx
            .send(AgentControl::Compact)
            .await
            .map_err(|_| "agent session closed".to_string())
    }

    pub async fn cancel(&self) -> Result<(), String> {
        self.tx
            .send(AgentControl::Cancel)
            .await
            .map_err(|_| "agent session closed".to_string())
    }
}

pub fn check_binary_available(name: &str) -> Option<std::path::PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            for ext in ["cmd", "exe", "bat"] {
                let c = dir.join(format!("{name}.{ext}"));
                if c.is_file() {
                    return Some(c);
                }
            }
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(crate) fn truncate_preview(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}
