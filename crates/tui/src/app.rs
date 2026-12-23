//! Interactive `crossterm` + `ratatui` event loop wired directly to `tokion-code-core`.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, Event, EventStream, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use futures_util::StreamExt;
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;
use tokion_code_core::approval::ApprovalBroker;
use tokion_code_core::engine::{
    spawn_native_agent, NativeAgentConfig, NativeAgentControl, NativeAgentHandle,
};
use tokion_code_core::provider::fetch_models;
use tokion_code_core::storage::SessionStore;
use tokion_code_protocol::{
    AgentKind, ApprovalDecision, ApprovalRisk, DaemonEvent, ModelInfo, SessionStatus,
    SessionSummary,
};
use uuid::Uuid;

use crate::state::{ActiveView, AppState, ChatEntry, Modal, TuiConfig};
use crate::ui::draw;

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self, String> {
        enable_raw_mode().map_err(|e| format!("failed to enable raw mode: {e}"))?;
        let guard = Self;
        execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture)
            .map_err(|e| format!("failed to initialize terminal UI: {e}"))?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture);
    }
}

pub async fn run_tui(cfg: TuiConfig) -> Result<(), String> {
    let store = match SessionStore::open(&cfg.db_path) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            tracing::warn!(path = %cfg.db_path.display(), error = %e, "SQLite open failed; using in-memory DB");
            Arc::new(SessionStore::open_in_memory()?)
        }
    };
    let approvals = ApprovalBroker::default();
    let (ev_tx, mut ev_rx) = mpsc::channel::<DaemonEvent>(256);
    let (models_tx, mut models_rx) = mpsc::channel::<Vec<ModelInfo>>(4);

    // Fetch live model catalog in the background.
    let prov_bg = cfg.provider.clone();
    tokio::spawn(async move {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap_or_default();
        let list = fetch_models(&http, &prov_bg).await;
        let _ = models_tx.send(list).await;
    });

    let mut handles: HashMap<String, NativeAgentHandle> = HashMap::new();
    let canon_ws = std::fs::canonicalize(&cfg.workspace).unwrap_or_else(|_| cfg.workspace.clone());
    let initial_session = create_session_summary(&cfg, "New session");
    let _ = store.upsert_session(&initial_session);
    // Strict workspace isolation: only show/resume Native sessions belonging to this workspace.
    let mut existing: Vec<SessionSummary> = store
        .list_sessions()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| {
            s.agent == AgentKind::Native
                && std::fs::canonicalize(&s.workspace)
                    .map(|p| p == canon_ws)
                    .unwrap_or(false)
        })
        .collect();
    if !existing.iter().any(|s| s.id == initial_session.id) {
        existing.insert(0, initial_session.clone());
    }
    let init_handle = spawn_session(&cfg, &store, &approvals, &ev_tx, &initial_session)?;
    handles.insert(initial_session.id.clone(), init_handle);

    let mut state = AppState::new(&cfg, initial_session.id.clone(), existing);
    let _guard = TerminalGuard::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))
        .map_err(|e| format!("failed to init terminal: {e}"))?;
    let mut reader = EventStream::new();
    let mut tick_interval = tokio::time::interval(Duration::from_millis(60));
    tick_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    while !state.should_quit {
        terminal
            .draw(|f| draw(f, &state))
            .map_err(|e| format!("draw error: {e}"))?;

        tokio::select! {
            _ = tick_interval.tick() => {
                state.tick = state.tick.wrapping_add(1);
            }
            Some(models) = models_rx.recv() => {
                if !models.is_empty() {
                    state.models = models;
                }
            }
            Some(ev) = ev_rx.recv() => {
                let persist_sid = match &ev {
                    DaemonEvent::SessionCreated { session } => Some(session.id.clone()),
                    DaemonEvent::SessionStatusChanged { session_id, .. }
                    | DaemonEvent::UsageUpdated { session_id, .. }
                    | DaemonEvent::ModeChanged { session_id, .. } => Some(session_id.clone()),
                    _ => None,
                };
                state.apply_daemon_event(ev);
                if let Some(sid) = persist_sid {
                    if let Some(s) = state.sessions.iter().find(|s| s.id == sid) {
                        let _ = store.upsert_session(s);
                    }
                }
            }
            maybe_term_ev = reader.next() => {
                let Some(Ok(term_ev)) = maybe_term_ev else {
                    break;
                };
                match term_ev {
                    Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                        let is_repeat = key.kind == KeyEventKind::Repeat;
                        handle_key(
                            key,
                            is_repeat,
                            &cfg,
                            &store,
                            &approvals,
                            &ev_tx,
                            &mut handles,
                            &mut state,
                        ).await;
                    }
                    Event::Mouse(m) => {
                        match m.kind {
                            MouseEventKind::ScrollUp => {
                                state.auto_scroll = false;
                                state.scroll_offset = state.scroll_offset.saturating_sub(3);
                            }
                            MouseEventKind::ScrollDown => {
                                state.scroll_offset = state.scroll_offset.saturating_add(3);
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    Ok(())
}

fn create_session_summary(cfg: &TuiConfig, title: &str) -> SessionSummary {
    let now = Utc::now();
    SessionSummary {
        id: Uuid::new_v4().to_string(),
        title: title.to_string(),
        agent: AgentKind::Native,
        mode: cfg.initial_mode,
        model: Some(cfg.provider.model.clone()),
        workspace: cfg.workspace.to_string_lossy().to_string(),
        worktree_slug: None,
        status: SessionStatus::Idle,
        created_at: now,
        updated_at: now,
        input_tokens: 0,
        output_tokens: 0,
        cached_tokens: 0,
        estimated_cost_usd: 0.0,
    }
}

fn spawn_session(
    cfg: &TuiConfig,
    store: &Arc<SessionStore>,
    approvals: &ApprovalBroker,
    ev_tx: &mpsc::Sender<DaemonEvent>,
    summary: &SessionSummary,
) -> Result<NativeAgentHandle, String> {
    let mut provider = cfg.provider.clone();
    if let Some(ref m) = summary.model {
        if !m.trim().is_empty() {
            provider.model = m.clone();
        }
    }
    spawn_native_agent(NativeAgentConfig {
        session_id: summary.id.clone(),
        workspace: std::path::PathBuf::from(&summary.workspace),
        provider,
        mode: summary.mode,
        approval_policy: cfg.approval_policy,
        approvals: approvals.clone(),
        store: Arc::clone(store),
        mcp_servers: cfg.mcp_servers.clone(),
        lsp_enabled: cfg.lsp_enabled,
        initial_prompt: None,
        events_tx: ev_tx.clone(),
    })
}

#[allow(clippy::too_many_arguments)]
async fn handle_key(
    key: KeyEvent,
    is_repeat: bool,
    cfg: &TuiConfig,
    store: &Arc<SessionStore>,
    approvals: &ApprovalBroker,
    ev_tx: &mpsc::Sender<DaemonEvent>,
    handles: &mut HashMap<String, NativeAgentHandle>,
    state: &mut AppState,
) {
    state.notice = None;

    // 1. Handle active modal first. Never allow key-repeat to approve/deny commands.
    match state.modal.clone() {
        Modal::Approval(req) => {
            if is_repeat {
                return;
            }
            let decision = match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => Some((true, false)),
                KeyCode::Char('a') | KeyCode::Char('A') if req.risk != ApprovalRisk::High => {
                    Some((true, true))
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Some((false, false)),
                _ => None,
            };
            if let Some((approved, remember)) = decision {
                let dec = ApprovalDecision {
                    request_id: req.id.clone(),
                    approved,
                    remember_for_session: remember,
                    decided_by: "tui".into(),
                };
                approvals.resolve(dec.clone()).await;
                state.apply_daemon_event(DaemonEvent::ApprovalResolved { decision: dec });
            }
            return;
        }
        Modal::ModelPicker {
            mut query,
            mut selected,
        } => {
            let count = state.filtered_models().len();
            match key.code {
                KeyCode::Esc => state.modal = Modal::None,
                KeyCode::Up => {
                    selected = selected.saturating_sub(1);
                    state.modal = Modal::ModelPicker { query, selected };
                }
                KeyCode::Down => {
                    if count > 0 {
                        selected = (selected + 1).min(count - 1);
                    }
                    state.modal = Modal::ModelPicker { query, selected };
                }
                KeyCode::Backspace => {
                    query.pop();
                    state.modal = Modal::ModelPicker { query, selected: 0 };
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    query.push(c);
                    state.modal = Modal::ModelPicker { query, selected: 0 };
                }
                KeyCode::Enter => {
                    let chosen = state.filtered_models().get(selected).map(|m| m.id.clone());
                    if let Some(model_id) = chosen {
                        state.model = model_id.clone();
                        if let Some(h) = handles.get(&state.active_session_id) {
                            let _ = h
                                .try_send(NativeAgentControl::Prompt(format!("/model {model_id}")));
                        }
                        if let Some(s) = state
                            .sessions
                            .iter_mut()
                            .find(|s| s.id == state.active_session_id)
                        {
                            s.model = Some(model_id.clone());
                            let _ = store.upsert_session(s);
                        }
                        state
                            .entries
                            .push(ChatEntry::System(format!("Switched model to {model_id}")));
                    }
                    state.modal = Modal::None;
                }
                _ => {}
            }
            return;
        }
        Modal::SessionPicker { mut selected } => {
            let count = state.sessions.len();
            match key.code {
                KeyCode::Esc => state.modal = Modal::None,
                KeyCode::Up => {
                    selected = selected.saturating_sub(1);
                    state.modal = Modal::SessionPicker { selected };
                }
                KeyCode::Down => {
                    if count > 0 {
                        selected = (selected + 1).min(count - 1);
                    }
                    state.modal = Modal::SessionPicker { selected };
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    start_new_session(cfg, store, approvals, ev_tx, handles, state);
                    state.modal = Modal::None;
                }
                KeyCode::Enter => {
                    if let Some(target) = state.sessions.get(selected).cloned() {
                        switch_to_session(cfg, store, approvals, ev_tx, handles, state, target);
                    }
                    state.modal = Modal::None;
                }
                _ => {}
            }
            return;
        }
        Modal::None => {}
    }

    // 2. Global shortcuts.
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('q') => {
                state.should_quit = true;
                return;
            }
            KeyCode::Char('c') => {
                if matches!(
                    state.status,
                    SessionStatus::Running | SessionStatus::WaitingApproval
                ) {
                    if let Some(h) = handles.get(&state.active_session_id) {
                        let _ = h.try_send(NativeAgentControl::Cancel);
                    }
                    state.notice = Some("Canceling active turn…".into());
                } else {
                    let now = Instant::now();
                    if state
                        .last_ctrl_c
                        .map(|t| now.duration_since(t) < Duration::from_millis(1500))
                        .unwrap_or(false)
                    {
                        state.should_quit = true;
                    } else {
                        state.last_ctrl_c = Some(now);
                        state.notice = Some("Press Ctrl+C again (or Ctrl+Q) to quit".into());
                    }
                }
                return;
            }
            KeyCode::Char('p') => {
                state.modal = Modal::ModelPicker {
                    query: String::new(),
                    selected: 0,
                };
                return;
            }
            KeyCode::Char('s') => {
                let idx = state
                    .sessions
                    .iter()
                    .position(|s| s.id == state.active_session_id)
                    .unwrap_or(0);
                state.modal = Modal::SessionPicker { selected: idx };
                return;
            }
            KeyCode::Char('d') => {
                state.view = if state.view == ActiveView::Diff {
                    ActiveView::Chat
                } else {
                    refresh_diff_into_state(state).await;
                    ActiveView::Diff
                };
                state.scroll_offset = 0;
                return;
            }
            KeyCode::Char('b') => {
                state.show_sidebar = !state.show_sidebar;
                return;
            }
            KeyCode::Char('t') => {
                state.show_thinking = !state.show_thinking;
                return;
            }
            _ => {}
        }
    }

    match key.code {
        KeyCode::Tab => {
            let next = state.next_mode();
            state.mode = next;
            if let Some(h) = handles.get(&state.active_session_id) {
                let _ = h.try_send(NativeAgentControl::SetMode(next));
            }
        }
        KeyCode::Esc => {
            if state.view != ActiveView::Chat {
                state.view = ActiveView::Chat;
                state.auto_scroll = true;
            } else if matches!(
                state.status,
                SessionStatus::Running | SessionStatus::WaitingApproval
            ) {
                if let Some(h) = handles.get(&state.active_session_id) {
                    let _ = h.try_send(NativeAgentControl::Cancel);
                }
            }
        }
        KeyCode::PageUp => {
            state.auto_scroll = false;
            state.scroll_offset = state.scroll_offset.saturating_sub(10);
        }
        KeyCode::PageDown => {
            state.scroll_offset = state.scroll_offset.saturating_add(10);
        }
        KeyCode::Left => state.move_left(),
        KeyCode::Right => state.move_right(),
        KeyCode::Home => state.move_home(),
        KeyCode::End => state.move_end(),
        KeyCode::Up => state.history_prev(),
        KeyCode::Down => state.history_next(),
        KeyCode::Backspace => state.backspace(),
        KeyCode::Delete => state.delete_char(),
        KeyCode::Enter => {
            if key.modifiers.contains(KeyModifiers::ALT)
                || key.modifiers.contains(KeyModifiers::SHIFT)
            {
                state.insert_char('\n');
                return;
            }
            let text = state.take_input();
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return;
            }
            match trimmed {
                "/quit" | "/exit" => {
                    state.should_quit = true;
                }
                "/new" => {
                    start_new_session(cfg, store, approvals, ev_tx, handles, state);
                }
                "/diff" => {
                    refresh_diff_into_state(state).await;
                    state.view = ActiveView::Diff;
                    state.scroll_offset = 0;
                }
                "/models" => {
                    state.modal = Modal::ModelPicker {
                        query: String::new(),
                        selected: 0,
                    };
                }
                "/sessions" => {
                    state.modal = Modal::SessionPicker { selected: 0 };
                }
                "/help" => {
                    state.view = ActiveView::Help;
                }
                _ => {
                    if !trimmed.starts_with('/') {
                        state.entries.push(ChatEntry::User(trimmed.to_string()));
                        if let Some(s) = state
                            .sessions
                            .iter_mut()
                            .find(|s| s.id == state.active_session_id)
                        {
                            if s.title == "New session" {
                                s.title = trimmed.chars().take(36).collect();
                                let _ = store.upsert_session(s);
                            }
                        }
                    }
                    state.view = ActiveView::Chat;
                    state.auto_scroll = true;
                    if let Some(h) = handles.get(&state.active_session_id) {
                        if let Err(e) = h.try_send(NativeAgentControl::Prompt(trimmed.to_string()))
                        {
                            state
                                .entries
                                .push(ChatEntry::System(format!("[error] {e}")));
                        }
                    }
                }
            }
        }
        KeyCode::Char(c) => state.insert_char(c),
        _ => {}
    }
}

fn start_new_session(
    cfg: &TuiConfig,
    store: &Arc<SessionStore>,
    approvals: &ApprovalBroker,
    ev_tx: &mpsc::Sender<DaemonEvent>,
    handles: &mut HashMap<String, NativeAgentHandle>,
    state: &mut AppState,
) {
    let summary = create_session_summary(cfg, "New session");
    let _ = store.upsert_session(&summary);
    match spawn_session(cfg, store, approvals, ev_tx, &summary) {
        Ok(h) => {
            handles.insert(summary.id.clone(), h);
            state.sessions.insert(0, summary.clone());
            state.active_session_id = summary.id;
            state.entries.clear();
            state.todos.clear();
            state.checkpoints_count = 0;
            state.mode = summary.mode;
            state.model = summary
                .model
                .clone()
                .unwrap_or_else(|| cfg.provider.model.clone());
            state.status = SessionStatus::Idle;
            state.input_tokens = 0;
            state.output_tokens = 0;
            state.cached_tokens = 0;
            state.view = ActiveView::Chat;
        }
        Err(e) => {
            state.notice = Some(format!("Failed to create session: {e}"));
        }
    }
}

fn switch_to_session(
    cfg: &TuiConfig,
    store: &Arc<SessionStore>,
    approvals: &ApprovalBroker,
    ev_tx: &mpsc::Sender<DaemonEvent>,
    handles: &mut HashMap<String, NativeAgentHandle>,
    state: &mut AppState,
    target: SessionSummary,
) {
    if !handles.contains_key(&target.id) {
        match spawn_session(cfg, store, approvals, ev_tx, &target) {
            Ok(h) => {
                handles.insert(target.id.clone(), h);
            }
            Err(e) => {
                state.notice = Some(format!("Failed to resume session: {e}"));
                return;
            }
        }
    }
    state.active_session_id = target.id.clone();
    state.mode = target.mode;
    if let Some(m) = target.model {
        state.model = m;
    }
    state.status = target.status;
    let msgs = store.load_messages(&target.id).unwrap_or_default();
    state.load_session_messages(&msgs);
    state.todos = store.load_todos(&target.id).unwrap_or_default();
    state.checkpoints_count = store
        .list_checkpoints(&target.id)
        .map(|v| v.len())
        .unwrap_or(0);
    state.view = ActiveView::Chat;
}

async fn refresh_diff_into_state(state: &mut AppState) {
    let status = tokio::process::Command::new("git")
        .arg("-C")
        .arg(&state.workspace)
        .args(["status", "--short"])
        .output()
        .await
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let diff = tokio::process::Command::new("git")
        .arg("-C")
        .arg(&state.workspace)
        .args(["diff", "--stat", "-p"])
        .output()
        .await
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    state.diff_status = status;
    state.diff_text = diff;
}
