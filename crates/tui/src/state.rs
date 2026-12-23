//! Pure, testable state machine for the Tokion Code terminal UI.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Instant;

use tokion_code_core::provider::{fallback_models, ContentBlock, ProviderConfig};
use tokion_code_protocol::{
    AgentMode, ApprovalPolicy, ApprovalRequest, DaemonEvent, McpServerConfig, ModelInfo,
    SessionMessage, SessionStatus, SessionSummary, TodoItem,
};

#[derive(Clone)]
pub struct TuiConfig {
    pub workspace: PathBuf,
    pub provider: ProviderConfig,
    pub initial_mode: AgentMode,
    pub approval_policy: ApprovalPolicy,
    pub mcp_servers: Vec<McpServerConfig>,
    pub lsp_enabled: bool,
    pub db_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEntry {
    User(String),
    Assistant {
        text: String,
        thinking: String,
    },
    Tool {
        call_id: String,
        name: String,
        input_preview: String,
        output_preview: Option<String>,
        is_error: bool,
        finished: bool,
    },
    System(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveView {
    Chat,
    Diff,
    Help,
}

#[derive(Debug, Clone)]
pub enum Modal {
    None,
    Approval(ApprovalRequest),
    ModelPicker { query: String, selected: usize },
    SessionPicker { selected: usize },
}

pub struct AppState {
    pub workspace: PathBuf,
    pub sessions: Vec<SessionSummary>,
    pub active_session_id: String,
    pub entries: Vec<ChatEntry>,
    pub todos: Vec<TodoItem>,
    pub checkpoints_count: usize,
    pub diff_status: String,
    pub diff_text: String,
    pub mode: AgentMode,
    pub model: String,
    pub approval_policy: ApprovalPolicy,
    pub status: SessionStatus,
    pub has_api_key: bool,
    pub input: String,
    pub cursor_byte: usize,
    pub input_history: Vec<String>,
    pub history_idx: Option<usize>,
    pub scroll_offset: u16,
    pub auto_scroll: bool,
    pub show_sidebar: bool,
    pub show_thinking: bool,
    pub view: ActiveView,
    pub modal: Modal,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub models: Vec<ModelInfo>,
    pub pending_approvals: VecDeque<ApprovalRequest>,
    pub should_quit: bool,
    pub last_ctrl_c: Option<Instant>,
    pub tick: u64,
    pub notice: Option<String>,
}

impl AppState {
    pub fn new(cfg: &TuiConfig, session_id: String, sessions: Vec<SessionSummary>) -> Self {
        Self {
            workspace: cfg.workspace.clone(),
            sessions,
            active_session_id: session_id,
            entries: Vec::new(),
            todos: Vec::new(),
            checkpoints_count: 0,
            diff_status: String::new(),
            diff_text: String::new(),
            mode: cfg.initial_mode,
            model: cfg.provider.model.clone(),
            approval_policy: cfg.approval_policy,
            status: SessionStatus::Idle,
            has_api_key: !cfg.provider.api_key.trim().is_empty(),
            input: String::new(),
            cursor_byte: 0,
            input_history: Vec::new(),
            history_idx: None,
            scroll_offset: 0,
            auto_scroll: true,
            show_sidebar: true,
            show_thinking: true,
            view: ActiveView::Chat,
            modal: Modal::None,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            models: fallback_models(),
            pending_approvals: VecDeque::new(),
            should_quit: false,
            last_ctrl_c: None,
            tick: 0,
            notice: None,
        }
    }

    pub fn apply_daemon_event(&mut self, ev: DaemonEvent) {
        match ev {
            DaemonEvent::SessionCreated { session } => {
                self.sessions.retain(|s| s.id != session.id);
                self.sessions.insert(0, session);
            }
            DaemonEvent::SessionStatusChanged {
                session_id,
                status,
                reason,
            } => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                    s.status = status;
                }
                if session_id == self.active_session_id {
                    self.status = status;
                    if let Some(r) = reason {
                        if matches!(status, SessionStatus::Failed | SessionStatus::Canceled) {
                            self.entries
                                .push(ChatEntry::System(format!("[{status:?}] {r}")));
                            self.auto_scroll = true;
                        }
                    }
                }
            }
            DaemonEvent::TextDelta { session_id, text } if session_id == self.active_session_id => {
                if let Some(ChatEntry::Assistant { text: cur, .. }) = self.entries.last_mut() {
                    cur.push_str(&text);
                } else {
                    self.entries.push(ChatEntry::Assistant {
                        text,
                        thinking: String::new(),
                    });
                }
                self.auto_scroll = true;
            }
            DaemonEvent::ThinkingDelta { session_id, text }
                if session_id == self.active_session_id =>
            {
                if let Some(ChatEntry::Assistant { thinking: cur, .. }) = self.entries.last_mut() {
                    cur.push_str(&text);
                } else {
                    self.entries.push(ChatEntry::Assistant {
                        text: String::new(),
                        thinking: text,
                    });
                }
                self.auto_scroll = true;
            }
            DaemonEvent::ToolCall {
                session_id,
                call_id,
                name,
                input_preview,
            } if session_id == self.active_session_id => {
                self.entries.push(ChatEntry::Tool {
                    call_id,
                    name,
                    input_preview,
                    output_preview: None,
                    is_error: false,
                    finished: false,
                });
                self.auto_scroll = true;
            }
            DaemonEvent::ToolResult {
                session_id,
                call_id,
                is_error,
                output_preview,
            } if session_id == self.active_session_id => {
                if let Some(ChatEntry::Tool {
                    output_preview: out,
                    is_error: err,
                    finished,
                    ..
                }) =
                    self.entries.iter_mut().rev().find(
                        |e| matches!(e, ChatEntry::Tool { call_id: cid, .. } if cid == &call_id),
                    )
                {
                    *out = Some(output_preview);
                    *err = is_error;
                    *finished = true;
                }
                self.auto_scroll = true;
            }
            DaemonEvent::DiffUpdated {
                session_id,
                status,
                diff,
            } if session_id == self.active_session_id => {
                self.diff_status = status;
                self.diff_text = diff;
            }
            DaemonEvent::ApprovalRequested { request } => {
                if request.session_id == self.active_session_id {
                    self.status = SessionStatus::WaitingApproval;
                }
                // Only open immediately when no modal is active so typing never approves accidentally.
                if matches!(self.modal, Modal::None) {
                    self.modal = Modal::Approval(request);
                } else {
                    self.pending_approvals.push_back(request);
                    self.notice = Some(format!(
                        "Pending approval queued ({}) — close modal to review",
                        self.pending_approvals.len()
                    ));
                }
            }
            DaemonEvent::ApprovalResolved { decision } => {
                self.pending_approvals
                    .retain(|r| r.id != decision.request_id);
                if matches!(&self.modal, Modal::Approval(r) if r.id == decision.request_id) {
                    if let Some(next) = self.pending_approvals.pop_front() {
                        self.modal = Modal::Approval(next);
                    } else {
                        self.modal = Modal::None;
                    }
                }
                let still_waiting_active = matches!(&self.modal, Modal::Approval(r) if r.session_id == self.active_session_id)
                    || self
                        .pending_approvals
                        .iter()
                        .any(|r| r.session_id == self.active_session_id);
                if !still_waiting_active && self.status == SessionStatus::WaitingApproval {
                    self.status = SessionStatus::Running;
                }
            }
            DaemonEvent::UsageUpdated {
                session_id,
                input_tokens,
                output_tokens,
                cached_tokens,
                ..
            } => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                    s.input_tokens = input_tokens;
                    s.output_tokens = output_tokens;
                    s.cached_tokens = cached_tokens;
                }
                if session_id == self.active_session_id {
                    self.input_tokens = input_tokens;
                    self.output_tokens = output_tokens;
                    self.cached_tokens = cached_tokens;
                }
            }
            DaemonEvent::CheckpointCreated { session_id, .. }
                if session_id == self.active_session_id =>
            {
                self.checkpoints_count += 1;
            }
            DaemonEvent::SessionCompacted {
                session_id,
                removed_messages,
                summary_preview,
            } if session_id == self.active_session_id => {
                self.entries.push(ChatEntry::System(format!(
                    "Compacted {removed_messages} messages: {summary_preview}"
                )));
                self.auto_scroll = true;
            }
            DaemonEvent::ModeChanged { session_id, mode } => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                    s.mode = mode;
                }
                if session_id == self.active_session_id {
                    self.mode = mode;
                }
            }
            DaemonEvent::TodoUpdated { session_id, todos }
                if session_id == self.active_session_id =>
            {
                self.todos = todos;
            }
            DaemonEvent::Error {
                session_id,
                message,
            } if session_id.is_none() || session_id.as_deref() == Some(&self.active_session_id) => {
                self.entries
                    .push(ChatEntry::System(format!("[error] {message}")));
                self.auto_scroll = true;
            }
            _ => {}
        }
    }

    /// Reconstructs chat transcript from persisted SQLite messages when resuming a session.
    pub fn load_session_messages(&mut self, msgs: &[SessionMessage]) {
        self.entries.clear();
        self.input_tokens = 0;
        self.output_tokens = 0;
        for m in msgs {
            self.input_tokens += m.input_tokens;
            self.output_tokens += m.output_tokens;
            let blocks: Vec<ContentBlock> =
                serde_json::from_str(&m.content_json).unwrap_or_else(|_| {
                    vec![ContentBlock::Text {
                        text: m.content_json.clone(),
                    }]
                });
            match m.role.as_str() {
                "user" => {
                    let text = blocks
                        .iter()
                        .filter_map(|b| match b {
                            ContentBlock::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !text.is_empty() {
                        self.entries.push(ChatEntry::User(text));
                    }
                }
                "assistant" => {
                    let mut text = String::new();
                    let mut thinking = String::new();
                    for b in &blocks {
                        match b {
                            ContentBlock::Text { text: t } => text.push_str(t),
                            ContentBlock::Thinking { thinking: t, .. } => thinking.push_str(t),
                            _ => {}
                        }
                    }
                    if !text.is_empty() || !thinking.is_empty() {
                        self.entries.push(ChatEntry::Assistant { text, thinking });
                    }
                    for b in blocks {
                        if let ContentBlock::ToolUse { id, name, input } = b {
                            let preview: String = input.to_string().chars().take(240).collect();
                            self.entries.push(ChatEntry::Tool {
                                call_id: id,
                                name,
                                input_preview: preview,
                                output_preview: None,
                                is_error: false,
                                finished: true,
                            });
                        }
                    }
                }
                "tool" => {
                    for b in blocks {
                        if let ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } = b
                        {
                            if let Some(ChatEntry::Tool {
                                output_preview,
                                is_error: err,
                                finished,
                                ..
                            }) = self.entries.iter_mut().rev().find(
                                |e| matches!(e, ChatEntry::Tool { call_id, .. } if call_id == &tool_use_id),
                            ) {
                                let snip: String = content.chars().take(600).collect();
                                *output_preview = Some(snip);
                                *err = is_error;
                                *finished = true;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        self.auto_scroll = true;
    }

    pub fn insert_char(&mut self, c: char) {
        self.input.insert(self.cursor_byte, c);
        self.cursor_byte += c.len_utf8();
        self.history_idx = None;
    }

    pub fn backspace(&mut self) {
        if self.cursor_byte == 0 {
            return;
        }
        let prev = prev_char_boundary(&self.input, self.cursor_byte);
        self.input.drain(prev..self.cursor_byte);
        self.cursor_byte = prev;
    }

    pub fn delete_char(&mut self) {
        if self.cursor_byte >= self.input.len() {
            return;
        }
        let next = next_char_boundary(&self.input, self.cursor_byte);
        self.input.drain(self.cursor_byte..next);
    }

    pub fn move_left(&mut self) {
        if self.cursor_byte > 0 {
            self.cursor_byte = prev_char_boundary(&self.input, self.cursor_byte);
        }
    }

    pub fn move_right(&mut self) {
        if self.cursor_byte < self.input.len() {
            self.cursor_byte = next_char_boundary(&self.input, self.cursor_byte);
        }
    }

    pub fn move_home(&mut self) {
        self.cursor_byte = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor_byte = self.input.len();
    }

    pub fn take_input(&mut self) -> String {
        let out = std::mem::take(&mut self.input);
        self.cursor_byte = 0;
        self.history_idx = None;
        let trimmed = out.trim();
        if !trimmed.is_empty() && self.input_history.last().map(|s| s.as_str()) != Some(trimmed) {
            self.input_history.push(trimmed.to_string());
            if self.input_history.len() > 200 {
                self.input_history.remove(0);
            }
        }
        out
    }

    pub fn history_prev(&mut self) {
        if self.input_history.is_empty() {
            return;
        }
        let idx = match self.history_idx {
            None => self.input_history.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_idx = Some(idx);
        self.input = self.input_history[idx].clone();
        self.cursor_byte = self.input.len();
    }

    pub fn history_next(&mut self) {
        let Some(idx) = self.history_idx else {
            return;
        };
        if idx + 1 >= self.input_history.len() {
            self.history_idx = None;
            self.input.clear();
            self.cursor_byte = 0;
        } else {
            let next = idx + 1;
            self.history_idx = Some(next);
            self.input = self.input_history[next].clone();
            self.cursor_byte = self.input.len();
        }
    }

    pub fn filtered_models(&self) -> Vec<&ModelInfo> {
        let q = match &self.modal {
            Modal::ModelPicker { query, .. } => query.trim().to_ascii_lowercase(),
            _ => String::new(),
        };
        self.models
            .iter()
            .filter(|m| {
                q.is_empty()
                    || m.id.to_ascii_lowercase().contains(&q)
                    || m.name.to_ascii_lowercase().contains(&q)
                    || m.provider.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn next_mode(&self) -> AgentMode {
        match self.mode {
            AgentMode::Build => AgentMode::Plan,
            AgentMode::Plan => AgentMode::Review,
            AgentMode::Review => AgentMode::Build,
        }
    }
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.saturating_sub(1).min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = (idx + 1).min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use tokion_code_protocol::ApprovalRisk;

    fn sample_cfg() -> TuiConfig {
        TuiConfig {
            workspace: PathBuf::from("/tmp/ws"),
            provider: ProviderConfig {
                openai_base_url: "https://apirf.ru/v1".into(),
                anthropic_base_url: "https://apirf.ru/api".into(),
                api_key: "sk-test".into(),
                model: "claude-sonnet-5.5".into(),
                max_tokens: 4096,
                thinking_budget: None,
            },
            initial_mode: AgentMode::Build,
            approval_policy: ApprovalPolicy::Safe,
            mcp_servers: Vec::new(),
            lsp_enabled: true,
            db_path: PathBuf::from("/tmp/ws.db"),
        }
    }

    #[test]
    fn utf8_cursor_editing_and_history_work_with_cyrillic() {
        let mut st = AppState::new(&sample_cfg(), "s1".into(), vec![]);
        for c in "Привет".chars() {
            st.insert_char(c);
        }
        assert_eq!(st.input, "Привет");
        st.move_left();
        st.backspace();
        assert_eq!(st.input, "Привт");
        st.move_home();
        st.insert_char('!');
        assert_eq!(st.input, "!Привт");
        let sent = st.take_input();
        assert_eq!(sent, "!Привт");
        assert!(st.input.is_empty());
        st.history_prev();
        assert_eq!(st.input, "!Привт");
    }

    #[test]
    fn daemon_events_merge_deltas_pair_tools_and_queue_approvals() {
        let mut st = AppState::new(&sample_cfg(), "s1".into(), vec![]);
        st.apply_daemon_event(DaemonEvent::ThinkingDelta {
            session_id: "s1".into(),
            text: "hmm".into(),
        });
        st.apply_daemon_event(DaemonEvent::TextDelta {
            session_id: "s1".into(),
            text: "Hi ".into(),
        });
        st.apply_daemon_event(DaemonEvent::TextDelta {
            session_id: "s1".into(),
            text: "there".into(),
        });
        assert_eq!(st.entries.len(), 1);
        assert!(matches!(
            &st.entries[0],
            ChatEntry::Assistant { text, thinking } if text == "Hi there" && thinking == "hmm"
        ));

        st.apply_daemon_event(DaemonEvent::ToolCall {
            session_id: "s1".into(),
            call_id: "c1".into(),
            name: "read".into(),
            input_preview: "{\"path\":\"a.rs\"}".into(),
        });
        st.apply_daemon_event(DaemonEvent::ToolResult {
            session_id: "s1".into(),
            call_id: "c1".into(),
            is_error: false,
            output_preview: "fn main() {}".into(),
        });
        assert!(matches!(
            &st.entries[1],
            ChatEntry::Tool { finished: true, output_preview: Some(out), .. } if out.contains("main")
        ));

        let r1 = ApprovalRequest {
            id: "a1".into(),
            session_id: "s1".into(),
            tool_name: "bash".into(),
            summary: "cmd".into(),
            command_preview: "cargo test".into(),
            risk: ApprovalRisk::Medium,
            created_at: Utc::now(),
        };
        let r2 = ApprovalRequest {
            id: "a2".into(),
            ..r1.clone()
        };
        st.apply_daemon_event(DaemonEvent::ApprovalRequested { request: r1 });
        st.apply_daemon_event(DaemonEvent::ApprovalRequested { request: r2 });
        assert!(matches!(&st.modal, Modal::Approval(r) if r.id == "a1"));
        assert_eq!(st.pending_approvals.len(), 1);
    }
}
