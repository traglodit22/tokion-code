//! Wire protocol types shared between the Tokion Code daemon, relay, and Web/mobile clients.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    #[default]
    Native,
    ClaudeCode,
    CodexCli,
    OpenCode,
    Pty,
}

impl AgentKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            AgentKind::Native => "native",
            AgentKind::ClaudeCode => "claude_code",
            AgentKind::CodexCli => "codex_cli",
            AgentKind::OpenCode => "open_code",
            AgentKind::Pty => "pty",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    #[default]
    Build,
    Plan,
    Review,
}

impl AgentMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            AgentMode::Build => "build",
            AgentMode::Plan => "plan",
            AgentMode::Review => "review",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    /// `"pending" | "in_progress" | "completed"`
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointInfo {
    pub id: String,
    pub session_id: String,
    pub tree_oid: String,
    pub label: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMessage {
    pub id: String,
    pub session_id: String,
    pub role: String,
    pub content_json: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_micros: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default = "default_true")]
    pub supports_tools: bool,
    #[serde(default)]
    pub supports_thinking: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub name: String,
    /// `"stdio" | "http"`
    pub transport: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Idle,
    Running,
    WaitingApproval,
    Completed,
    Failed,
    Canceled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalPolicy {
    #[default]
    Safe,
    AlwaysAsk,
    AutoApprove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRisk {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    pub session_id: String,
    pub tool_name: String,
    pub summary: String,
    pub command_preview: String,
    pub risk: ApprovalRisk,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalDecision {
    pub request_id: String,
    pub approved: bool,
    #[serde(default)]
    pub remember_for_session: bool,
    #[serde(default)]
    pub decided_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub agent: AgentKind,
    #[serde(default)]
    pub mode: AgentMode,
    pub model: Option<String>,
    pub workspace: String,
    pub worktree_slug: Option<String>,
    pub status: SessionStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub estimated_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub slug: String,
    pub path: String,
    pub branch: String,
    pub head: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CronJobSummary {
    pub id: String,
    pub name: String,
    pub schedule: String,
    pub agent: AgentKind,
    pub model: Option<String>,
    pub workspace: String,
    pub prompt: String,
    pub enabled: bool,
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonEvent {
    SessionCreated {
        session: SessionSummary,
    },
    SessionStatusChanged {
        session_id: String,
        status: SessionStatus,
        reason: Option<String>,
    },
    TextDelta {
        session_id: String,
        text: String,
    },
    ThinkingDelta {
        session_id: String,
        text: String,
    },
    ToolCall {
        session_id: String,
        call_id: String,
        name: String,
        input_preview: String,
    },
    ToolResult {
        session_id: String,
        call_id: String,
        is_error: bool,
        output_preview: String,
    },
    PtyOutput {
        session_id: String,
        data: String,
    },
    DiffUpdated {
        session_id: String,
        status: String,
        diff: String,
    },
    ApprovalRequested {
        request: ApprovalRequest,
    },
    ApprovalResolved {
        decision: ApprovalDecision,
    },
    UsageUpdated {
        session_id: String,
        input_tokens: u64,
        output_tokens: u64,
        cached_tokens: u64,
        cost_usd: f64,
    },
    CronRunFinished {
        job_id: String,
        session_id: Option<String>,
        ok: bool,
        summary: String,
    },
    CheckpointCreated {
        session_id: String,
        checkpoint: CheckpointInfo,
    },
    SessionCompacted {
        session_id: String,
        removed_messages: usize,
        summary_preview: String,
    },
    ModeChanged {
        session_id: String,
        mode: AgentMode,
    },
    TodoUpdated {
        session_id: String,
        todos: Vec<TodoItem>,
    },
    Error {
        session_id: Option<String>,
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientCommand {
    CreateSession {
        title: Option<String>,
        #[serde(default)]
        agent: AgentKind,
        #[serde(default)]
        mode: AgentMode,
        model: Option<String>,
        workspace: String,
        worktree_slug: Option<String>,
        initial_prompt: Option<String>,
        command: Option<Vec<String>>,
    },
    SendPrompt {
        session_id: String,
        text: String,
    },
    SendPtyInput {
        session_id: String,
        data: String,
    },
    ResizePty {
        session_id: String,
        cols: u16,
        rows: u16,
    },
    CancelSession {
        session_id: String,
    },
    ResolveApproval {
        decision: ApprovalDecision,
    },
    ListSessions,
    GetDiff {
        session_id: String,
    },
    CreateWorktree {
        repo_root: String,
        slug: String,
        base_ref: Option<String>,
    },
    RemoveWorktree {
        repo_root: String,
        slug: String,
        #[serde(default)]
        force: bool,
    },
    UpsertCronJob {
        job: CronJobSummary,
    },
    DeleteCronJob {
        job_id: String,
    },
    SetMode {
        session_id: String,
        mode: AgentMode,
    },
    UndoCheckpoint {
        session_id: String,
        checkpoint_id: String,
    },
    CompactSession {
        session_id: String,
    },
    ListModels,
    GetSessionMessages {
        session_id: String,
    },
    Ping {
        ts_ms: i64,
    },
}

/// Plaintext payload carried inside an `EncryptedEnvelope`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RelayFrame {
    PairRequest {
        pairing_code: String,
        #[serde(default)]
        client_name: Option<String>,
    },
    Command {
        id: String,
        command: ClientCommand,
    },
    Event {
        event: DaemonEvent,
    },
    SessionsSnapshot {
        sessions: Vec<SessionSummary>,
        pending_approvals: Vec<ApprovalRequest>,
    },
    PairAck {
        daemon_id: String,
        daemon_name: String,
    },
    Pong {
        ts_ms: i64,
    },
}

/// Opaque envelope routed by the zero-knowledge WebSocket relay.
/// Neither prompts nor pairing codes appear in plaintext outside `ciphertext_b64`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedEnvelope {
    pub version: u8,
    pub daemon_id: String,
    pub client_id: String,
    pub sender_pk_b64: String,
    /// Fresh 16-byte random epoch per connection; guarantees unique (key, nonce) pairs across reconnects.
    pub epoch_b64: String,
    pub seq: u64,
    pub ciphertext_b64: String,
}

#[derive(Debug, Error)]
pub enum PairingUriError {
    #[error("pairing URI must start with tokioncode://pair?")]
    InvalidScheme,
    #[error("missing required pairing parameter: {0}")]
    MissingParam(&'static str),
    #[error("invalid relay URL: {0}")]
    InvalidRelay(String),
    #[error("invalid pairing parameter {0}")]
    InvalidParam(&'static str),
}

/// Parsed pairing URI encoded in the terminal/web QR code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingUri {
    pub relay: String,
    pub daemon_id: String,
    pub daemon_pk_b64: String,
    pub code: String,
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return None;
                }
                let hi = (bytes[i + 1] as char).to_digit(16)?;
                let lo = (bytes[i + 2] as char).to_digit(16)?;
                out.push(((hi << 4) | lo) as u8);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn is_safe_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

impl PairingUri {
    pub fn to_uri(&self) -> String {
        format!(
            "tokioncode://pair?relay={}&daemon={}&pk={}&code={}",
            percent_encode(&self.relay),
            percent_encode(&self.daemon_id),
            percent_encode(&self.daemon_pk_b64),
            percent_encode(&self.code),
        )
    }

    pub fn parse_uri(uri: &str) -> Result<Self, PairingUriError> {
        let rest = uri
            .trim()
            .strip_prefix("tokioncode://pair?")
            .ok_or(PairingUriError::InvalidScheme)?;
        let mut relay = None;
        let mut daemon_id = None;
        let mut daemon_pk_b64 = None;
        let mut code = None;
        for part in rest.split('&') {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let decoded = percent_decode(v).ok_or(PairingUriError::InvalidParam("encoding"))?;
            match k {
                "relay" => relay = Some(decoded),
                "daemon" => daemon_id = Some(decoded),
                "pk" => daemon_pk_b64 = Some(decoded),
                "code" => code = Some(decoded),
                _ => {}
            }
        }
        let relay = relay.ok_or(PairingUriError::MissingParam("relay"))?;
        if !(relay.starts_with("wss://")
            || relay.starts_with("ws://127.0.0.1")
            || relay.starts_with("ws://localhost"))
        {
            return Err(PairingUriError::InvalidRelay(relay));
        }
        let daemon_id = daemon_id.ok_or(PairingUriError::MissingParam("daemon"))?;
        if !is_safe_id(&daemon_id) {
            return Err(PairingUriError::InvalidParam("daemon"));
        }
        let daemon_pk_b64 = daemon_pk_b64.ok_or(PairingUriError::MissingParam("pk"))?;
        if !is_safe_id(&daemon_pk_b64) {
            return Err(PairingUriError::InvalidParam("pk"));
        }
        let code = code.ok_or(PairingUriError::MissingParam("code"))?;
        if code.len() < 6 || !is_safe_id(&code) {
            return Err(PairingUriError::InvalidParam("code"));
        }
        Ok(Self {
            relay,
            daemon_id,
            daemon_pk_b64,
            code,
        })
    }
}
