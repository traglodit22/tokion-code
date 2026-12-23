//! `ratatui` layout and rendering for Tokion Code TUI.

use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap};
use ratatui::Frame;
use tokion_code_protocol::{AgentMode, ApprovalRisk, SessionStatus};

use crate::render::{render_diff, render_markdown, ACCENT, BLUE, CYAN, GREEN, MUTED, RED, YELLOW};
use crate::state::{ActiveView, AppState, ChatEntry, Modal};

const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(frame: &mut Frame, state: &AppState) {
    let area = frame.area();
    let show_side = state.show_sidebar && area.width >= 96;

    let root_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),                                                // Header
            Constraint::Min(8),                                                   // Body
            Constraint::Length(if state.input.starts_with('/') { 1 } else { 0 }), // Slash hints
            Constraint::Length(5),                                                // Composer
            Constraint::Length(1),                                                // Footer
        ])
        .split(area);

    render_header(frame, root_chunks[0], state);

    let main_area = if show_side {
        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(26), Constraint::Min(40)])
            .split(root_chunks[1]);
        render_sidebar(frame, body[0], state);
        body[1]
    } else {
        root_chunks[1]
    };

    match state.view {
        ActiveView::Chat => render_chat(frame, main_area, state),
        ActiveView::Diff => render_diff_view(frame, main_area, state),
        ActiveView::Help => render_help_view(frame, main_area),
    }

    if state.input.starts_with('/') {
        let hints = Line::from(vec![
            Span::styled("  Slash: ", Style::default().fg(ACCENT)),
            Span::styled(
                "/build  /plan  /review  /compact  /undo  /clear  /model <id>  /new  /diff  /models  /sessions  /quit",
                Style::default().fg(MUTED),
            ),
        ]);
        frame.render_widget(Paragraph::new(hints), root_chunks[2]);
    }

    render_composer(frame, root_chunks[3], state);
    render_footer(frame, root_chunks[4], state);

    match &state.modal {
        Modal::None => {}
        Modal::Approval(req) => render_approval_modal(frame, area, req),
        Modal::ModelPicker { query, selected } => {
            render_model_picker(frame, area, state, query, *selected)
        }
        Modal::SessionPicker { selected } => render_session_picker(frame, area, state, *selected),
    }
}

fn render_header(frame: &mut Frame, area: Rect, state: &AppState) {
    let ws_name = state
        .workspace
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("workspace");
    let (mode_label, mode_color) = match state.mode {
        AgentMode::Build => ("BUILD", GREEN),
        AgentMode::Plan => ("PLAN", BLUE),
        AgentMode::Review => ("REVIEW", YELLOW),
    };
    let (status_txt, status_color) = match state.status {
        SessionStatus::Running => (
            format!("{} running", SPINNER[(state.tick as usize) % SPINNER.len()]),
            ACCENT,
        ),
        SessionStatus::WaitingApproval => ("! approval".into(), YELLOW),
        SessionStatus::Failed => ("✗ error".into(), RED),
        SessionStatus::Canceled => ("■ canceled".into(), MUTED),
        SessionStatus::Completed => ("✓ ready".into(), GREEN),
        SessionStatus::Idle => ("● idle".into(), MUTED),
    };

    let line = Line::from(vec![
        Span::styled(
            " ◈ TOKION CODE ",
            Style::default()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(ws_name.to_string(), Style::default().fg(Color::White)),
        Span::styled(" · ", Style::default().fg(MUTED)),
        Span::styled(
            format!("[{mode_label}]"),
            Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", Style::default().fg(MUTED)),
        Span::styled(state.model.clone(), Style::default().fg(CYAN)),
        Span::styled(" · ", Style::default().fg(MUTED)),
        Span::styled(status_txt, Style::default().fg(status_color)),
        Span::styled(" · ", Style::default().fg(MUTED)),
        Span::styled(
            format!(
                "tok {}/{}/{}",
                state.input_tokens, state.output_tokens, state.cached_tokens
            ),
            Style::default().fg(MUTED),
        ),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn render_sidebar(frame: &mut Frame, area: Rect, state: &AppState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage(55),
            Constraint::Percentage(35),
            Constraint::Length(3),
        ])
        .split(area);

    let sess_items: Vec<ListItem> = state
        .sessions
        .iter()
        .take(12)
        .map(|s| {
            let active = s.id == state.active_session_id;
            let prefix = if active { "▸ " } else { "  " };
            let title: String = s.title.chars().take(20).collect();
            let style = if active {
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            ListItem::new(Line::from(Span::styled(format!("{prefix}{title}"), style)))
        })
        .collect();
    let sess_list = List::new(sess_items).block(
        Block::default()
            .title(" Sessions ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(MUTED)),
    );
    frame.render_widget(sess_list, chunks[0]);

    let todo_items: Vec<ListItem> = if state.todos.is_empty() {
        vec![ListItem::new(Line::from(Span::styled(
            "  (empty)",
            Style::default().fg(MUTED),
        )))]
    } else {
        state
            .todos
            .iter()
            .map(|t| {
                let (icon, col) = match t.status.as_str() {
                    "completed" => ("✓", GREEN),
                    "in_progress" => ("◐", ACCENT),
                    _ => ("○", MUTED),
                };
                let label: String = t.content.chars().take(20).collect();
                ListItem::new(Line::from(vec![
                    Span::styled(format!(" {icon} "), Style::default().fg(col)),
                    Span::raw(label),
                ]))
            })
            .collect()
    };
    let todo_list = List::new(todo_items).block(
        Block::default()
            .title(" Todos ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(MUTED)),
    );
    frame.render_widget(todo_list, chunks[1]);

    let cp_box = Paragraph::new(Line::from(vec![
        Span::styled("  Checkpoints: ", Style::default().fg(MUTED)),
        Span::styled(
            state.checkpoints_count.to_string(),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
    ]))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(MUTED)),
    );
    frame.render_widget(cp_box, chunks[2]);
}

fn render_chat(frame: &mut Frame, area: Rect, state: &AppState) {
    let block = Block::default()
        .title(" Tokion Native ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(MUTED));

    if state.entries.is_empty() {
        let mut lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                "◈ Welcome to Tokion Code",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "Native OpenCode-grade Rust agent — read, edit, grep, bash, checkpoints, MCP, LSP.",
                Style::default().fg(Color::Gray),
            )),
            Line::from(""),
            Line::from(vec![
                Span::styled("  Tab       ", Style::default().fg(CYAN)),
                Span::raw("Cycle mode: BUILD → PLAN → REVIEW"),
            ]),
            Line::from(vec![
                Span::styled("  Ctrl+P    ", Style::default().fg(CYAN)),
                Span::raw("Switch model (APIrf / Tokion / BYOK)"),
            ]),
            Line::from(vec![
                Span::styled("  Ctrl+S    ", Style::default().fg(CYAN)),
                Span::raw("Switch or create persistent SQLite session"),
            ]),
            Line::from(vec![
                Span::styled("  Ctrl+D    ", Style::default().fg(CYAN)),
                Span::raw("Toggle live git diff view"),
            ]),
            Line::from(vec![
                Span::styled("  /undo     ", Style::default().fg(CYAN)),
                Span::raw("Restore last git checkpoint"),
            ]),
        ];
        if !state.has_api_key {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "⚠ API key not configured. Run `tokion-code login --provider apirf --api-key YOUR_KEY`",
                Style::default().fg(YELLOW).add_modifier(Modifier::BOLD),
            )));
        }
        if let Some(ref note) = state.notice {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                note.clone(),
                Style::default().fg(YELLOW),
            )));
        }
        frame.render_widget(
            Paragraph::new(lines)
                .block(block)
                .wrap(Wrap { trim: false }),
            area,
        );
        return;
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    for entry in &state.entries {
        match entry {
            ChatEntry::User(txt) => {
                lines.push(Line::from(Span::styled(
                    "▶ You",
                    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                )));
                for l in txt.lines() {
                    lines.push(Line::from(Span::styled(
                        format!("  {l}"),
                        Style::default().fg(Color::White),
                    )));
                }
                lines.push(Line::from(""));
            }
            ChatEntry::Assistant { text, thinking } => {
                if state.show_thinking && !thinking.trim().is_empty() {
                    lines.push(Line::from(Span::styled(
                        "◇ Thinking",
                        Style::default().fg(MUTED).add_modifier(Modifier::ITALIC),
                    )));
                    for l in thinking.lines().take(20) {
                        lines.push(Line::from(Span::styled(
                            format!("  {l}"),
                            Style::default().fg(MUTED),
                        )));
                    }
                }
                if !text.is_empty() {
                    lines.push(Line::from(Span::styled(
                        "◈ Assistant",
                        Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                    )));
                    lines.extend(render_markdown(text));
                }
                lines.push(Line::from(""));
            }
            ChatEntry::Tool {
                name,
                input_preview,
                output_preview,
                is_error,
                finished,
                ..
            } => {
                let (badge, col) = if !*finished {
                    ("⋯", YELLOW)
                } else if *is_error {
                    ("✗", RED)
                } else {
                    ("✓", GREEN)
                };
                let short_in: String = input_preview.chars().take(120).collect();
                lines.push(Line::from(vec![
                    Span::styled(format!("  {badge} tool "), Style::default().fg(col)),
                    Span::styled(
                        name.clone(),
                        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!(" {short_in}"), Style::default().fg(MUTED)),
                ]));
                if let Some(ref out) = output_preview {
                    for l in out.lines().take(12) {
                        let st = if l.starts_with('+') && !l.starts_with("+++") {
                            Style::default().fg(GREEN)
                        } else if *is_error || (l.starts_with('-') && !l.starts_with("---")) {
                            Style::default().fg(RED)
                        } else {
                            Style::default().fg(MUTED)
                        };
                        lines.push(Line::from(Span::styled(format!("    {l}"), st)));
                    }
                }
            }
            ChatEntry::System(msg) => {
                lines.push(Line::from(Span::styled(
                    format!("  • {msg}"),
                    Style::default().fg(YELLOW),
                )));
            }
        }
    }

    let inner_height = area.height.saturating_sub(2) as usize;
    let total_lines = lines.len();
    let max_scroll = total_lines.saturating_sub(inner_height) as u16;
    let scroll = if state.auto_scroll {
        max_scroll
    } else {
        state.scroll_offset.min(max_scroll)
    };
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0)),
        area,
    );
}

fn render_diff_view(frame: &mut Frame, area: Rect, state: &AppState) {
    let mut lines = Vec::new();
    if !state.diff_status.trim().is_empty() {
        lines.push(Line::from(Span::styled(
            "Status:",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )));
        for l in state.diff_status.lines() {
            lines.push(Line::from(Span::styled(
                format!("  {l}"),
                Style::default().fg(CYAN),
            )));
        }
        lines.push(Line::from(""));
    }
    lines.extend(render_diff(&state.diff_text));
    let inner_h = area.height.saturating_sub(2) as usize;
    let max_scroll = lines.len().saturating_sub(inner_h) as u16;
    let scroll = state.scroll_offset.min(max_scroll);
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .title(" Git Diff (Ctrl+D to return) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(ACCENT)),
            )
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0)),
        area,
    );
}

fn render_help_view(frame: &mut Frame, area: Rect) {
    let lines = vec![
        Line::from(Span::styled(
            "Keyboard Shortcuts",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("  Enter         Send prompt / run slash command"),
        Line::from("  Alt+Enter     Insert newline"),
        Line::from("  Tab           Cycle mode: BUILD → PLAN → REVIEW"),
        Line::from("  Ctrl+P        Open model picker"),
        Line::from("  Ctrl+S        Open session picker / new session"),
        Line::from("  Ctrl+D        Toggle live git diff view"),
        Line::from("  Ctrl+B        Toggle sidebar"),
        Line::from("  Ctrl+T        Toggle thinking blocks"),
        Line::from("  PgUp / PgDn   Scroll chat or diff"),
        Line::from("  Esc           Close modal or cancel active run"),
        Line::from("  Ctrl+Q        Quit Tokion Code"),
    ];
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::default()
                .title(" Help (Esc to return) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(ACCENT)),
        ),
        area,
    );
}

fn render_composer(frame: &mut Frame, area: Rect, state: &AppState) {
    let border_col = match state.mode {
        AgentMode::Build => ACCENT,
        AgentMode::Plan => BLUE,
        AgentMode::Review => YELLOW,
    };
    let title = format!(" Prompt ({}) ", state.mode.as_str());
    let widget = Paragraph::new(state.input.as_str())
        .block(
            Block::default()
                .title(title)
                .borders(Borders::ALL)
                .border_style(Style::default().fg(border_col)),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(widget, area);

    if matches!(state.modal, Modal::None) {
        let prefix = &state.input[..state.cursor_byte.min(state.input.len())];
        let lines: Vec<&str> = prefix.split('\n').collect();
        let row = lines.len().saturating_sub(1) as u16;
        let col = lines.last().map(|s| s.chars().count()).unwrap_or(0) as u16;
        let inner_w = area.width.saturating_sub(2).max(1);
        let cur_x = area.x + 1 + (col % inner_w);
        let cur_y =
            (area.y + 1 + row + (col / inner_w)).min(area.y + area.height.saturating_sub(2));
        frame.set_cursor_position((cur_x, cur_y));
    }
}

fn render_footer(frame: &mut Frame, area: Rect, state: &AppState) {
    let msg = if let Some(ref note) = state.notice {
        note.clone()
    } else {
        " Tab: Mode · Ctrl+P: Model · Ctrl+S: Sessions · Ctrl+D: Diff · Ctrl+B: Sidebar · Ctrl+T: Thinking · Esc: Stop · Ctrl+Q: Quit".into()
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(msg, Style::default().fg(MUTED)))),
        area,
    );
}

fn centered_rect(percent_x: u16, height: u16, r: Rect) -> Option<Rect> {
    if r.width < 12 || r.height < 6 {
        return None;
    }
    let w = ((r.width as u32 * percent_x as u32) / 100)
        .max(40.min(r.width as u32))
        .min(r.width as u32) as u16;
    let h = height.min(r.height.saturating_sub(2)).max(4.min(r.height));
    let x = r.x + (r.width.saturating_sub(w)) / 2;
    let y = r.y + (r.height.saturating_sub(h)) / 2;
    Some(Rect::new(x, y, w, h))
}

fn render_approval_modal(
    frame: &mut Frame,
    area: Rect,
    req: &tokion_code_protocol::ApprovalRequest,
) {
    let Some(box_area) = centered_rect(72, 12, area) else {
        return;
    };
    frame.render_widget(Clear, box_area);
    let risk_col = match req.risk {
        ApprovalRisk::High => RED,
        ApprovalRisk::Medium => YELLOW,
        ApprovalRisk::Low => GREEN,
    };
    let actions = if req.risk == ApprovalRisk::High {
        "[Y] Allow once   [N / Esc] Deny"
    } else {
        "[Y] Allow once   [A] Allow tool for session   [N / Esc] Deny"
    };
    let sid_short: String = req.session_id.chars().take(8).collect();
    let lines = vec![
        Line::from(vec![
            Span::styled("Tool: ", Style::default().fg(MUTED)),
            Span::styled(
                req.tool_name.clone(),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            Span::styled(
                format!("[{:?} RISK]", req.risk),
                Style::default().fg(risk_col).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("  session {sid_short}"), Style::default().fg(MUTED)),
        ]),
        Line::from(Span::styled(
            req.summary.clone(),
            Style::default().fg(Color::Gray),
        )),
        Line::from(""),
        Line::from(Span::styled(
            req.command_preview.clone(),
            Style::default().fg(ACCENT),
        )),
        Line::from(""),
        Line::from(Span::styled(
            actions,
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        )),
    ];
    let p = Paragraph::new(lines)
        .alignment(Alignment::Left)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" Approval Required ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(risk_col)),
        );
    frame.render_widget(p, box_area);
}

fn render_model_picker(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    query: &str,
    selected: usize,
) {
    let Some(box_area) = centered_rect(64, 16, area) else {
        return;
    };
    frame.render_widget(Clear, box_area);
    let filtered = state.filtered_models();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(5)])
        .split(box_area);
    frame.render_widget(
        Paragraph::new(query).block(
            Block::default()
                .title(" Search Model (Enter: Select · Esc: Close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(ACCENT)),
        ),
        chunks[0],
    );
    let items: Vec<ListItem> = filtered
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let active = i == selected;
            let st = if active {
                Style::default()
                    .fg(Color::Black)
                    .bg(ACCENT)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(Line::from(Span::styled(
                format!(" {}  [{}]", m.id, m.provider),
                st,
            )))
        })
        .collect();
    frame.render_widget(
        List::new(items).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(MUTED)),
        ),
        chunks[1],
    );
}

fn render_session_picker(frame: &mut Frame, area: Rect, state: &AppState, selected: usize) {
    let Some(box_area) = centered_rect(68, 16, area) else {
        return;
    };
    frame.render_widget(Clear, box_area);
    let items: Vec<ListItem> = state
        .sessions
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let active = i == selected;
            let marker = if s.id == state.active_session_id {
                "● "
            } else {
                "  "
            };
            let st = if active {
                Style::default()
                    .fg(Color::Black)
                    .bg(ACCENT)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(Line::from(Span::styled(
                format!(
                    "{marker}{}  [{} · {}]",
                    s.title,
                    s.mode.as_str(),
                    s.status_label()
                ),
                st,
            )))
        })
        .collect();
    frame.render_widget(
        List::new(items).block(
            Block::default()
                .title(" Sessions (Enter: Open · N: New · Esc: Close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(ACCENT)),
        ),
        box_area,
    );
}

trait SessionStatusExt {
    fn status_label(&self) -> &'static str;
}

impl SessionStatusExt for tokion_code_protocol::SessionSummary {
    fn status_label(&self) -> &'static str {
        match self.status {
            SessionStatus::Idle => "idle",
            SessionStatus::Running => "running",
            SessionStatus::WaitingApproval => "approval",
            SessionStatus::Completed => "ok",
            SessionStatus::Failed => "err",
            SessionStatus::Canceled => "canceled",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::path::PathBuf;
    use tokion_code_core::provider::ProviderConfig;
    use tokion_code_protocol::{ApprovalPolicy, ApprovalRequest};

    fn make_state() -> AppState {
        let cfg = crate::state::TuiConfig {
            workspace: PathBuf::from("/tmp/demo"),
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
            db_path: PathBuf::from("/tmp/demo.db"),
        };
        AppState::new(&cfg, "s1".into(), vec![])
    }

    #[test]
    fn renders_all_views_and_modals_without_panicking() {
        let mut st = make_state();
        for (w, h) in [(120, 36), (72, 24), (10, 3)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| draw(f, &st)).unwrap();
        }

        st.view = ActiveView::Diff;
        st.diff_text = "@@ -1 +1 @@\n-old\n+new\n".into();
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| draw(f, &st)).unwrap();

        for risk in [ApprovalRisk::Medium, ApprovalRisk::High] {
            st.modal = Modal::Approval(ApprovalRequest {
                id: "a1".into(),
                session_id: "s1".into(),
                tool_name: "bash".into(),
                summary: "Run command".into(),
                command_preview: "rm -rf /tmp/x".into(),
                risk,
                created_at: Utc::now(),
            });
            term.draw(|f| draw(f, &st)).unwrap();
        }

        st.modal = Modal::ModelPicker {
            query: "claude".into(),
            selected: 0,
        };
        term.draw(|f| draw(f, &st)).unwrap();

        st.modal = Modal::SessionPicker { selected: 0 };
        term.draw(|f| draw(f, &st)).unwrap();
    }
}
