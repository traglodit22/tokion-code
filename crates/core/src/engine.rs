//! Core multi-turn native AI coding agent engine.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use futures_util::future::join_all;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tokion_code_protocol::{
    AgentKind, AgentMode, ApprovalPolicy, DaemonEvent, McpServerConfig, SessionStatus,
    SessionSummary,
};

use crate::approval::ApprovalBroker;
use crate::checkpoint;
use crate::context::{
    build_system_prompt, build_system_prompt_with_memory, compact_history, estimate_tokens,
    load_project_instructions, COMPACT_THRESHOLD_TOKENS,
};
use crate::lsp::check_file_diagnostics;
use crate::mcp::McpManager;
use crate::memory::{
    append_global_memory, append_project_memory, discover_slash_commands, expand_custom_command,
    format_memory_for_prompt, load_global_memory, load_project_memory,
};
use crate::provider::{
    stream_completion, validate_image_attachment, ContentBlock, ImageAttachment, LlmMessage,
    LlmRole, ProviderConfig, StreamEvent, ToolSpec, MAX_IMAGES_PER_PROMPT,
};
use crate::storage::SessionStore;
use crate::tools::{
    builtin_tool_specs, execute_builtin_tool, gate_approval, is_read_only_tool,
    read_only_tool_specs, ToolContext, WorkspaceGuard,
};

const MAX_AGENT_TURNS: usize = 40;
const MAX_SUBAGENT_TURNS: usize = 12;

#[derive(Clone)]
pub struct NativeAgentConfig {
    pub session_id: String,
    pub workspace: PathBuf,
    pub provider: ProviderConfig,
    pub mode: AgentMode,
    pub approval_policy: ApprovalPolicy,
    pub approvals: ApprovalBroker,
    pub store: Arc<SessionStore>,
    pub mcp_servers: Vec<McpServerConfig>,
    pub lsp_enabled: bool,
    pub initial_prompt: Option<String>,
    pub events_tx: mpsc::Sender<DaemonEvent>,
}

pub enum NativeAgentControl {
    Prompt(String),
    PromptWithImages {
        text: String,
        images: Vec<ImageAttachment>,
    },
    SetMode(AgentMode),
    UndoCheckpoint(String),
    Compact,
    Cancel,
}

#[derive(Clone)]
pub struct NativeAgentHandle {
    tx: mpsc::Sender<NativeAgentControl>,
    cancel: Arc<std::sync::Mutex<CancellationToken>>,
    cancel_requested: Arc<AtomicBool>,
}

impl NativeAgentHandle {
    pub fn try_send(&self, cmd: NativeAgentControl) -> Result<(), String> {
        if matches!(cmd, NativeAgentControl::Cancel) {
            self.cancel_requested.store(true, Ordering::Release);
            if let Ok(g) = self.cancel.lock() {
                g.cancel();
            }
        }
        self.tx
            .try_send(cmd)
            .map_err(|e| format!("native agent command rejected: {e}"))
    }

    pub async fn send(&self, cmd: NativeAgentControl) -> Result<(), String> {
        if matches!(cmd, NativeAgentControl::Cancel) {
            self.cancel_requested.store(true, Ordering::Release);
            if let Ok(g) = self.cancel.lock() {
                g.cancel();
            }
        }
        self.tx
            .send(cmd)
            .await
            .map_err(|_| "native agent session closed".into())
    }
}

pub fn spawn_native_agent(cfg: NativeAgentConfig) -> Result<NativeAgentHandle, String> {
    let guard = WorkspaceGuard::new(&cfg.workspace)?;
    let (tx, mut rx) = mpsc::channel::<NativeAgentControl>(32);
    let cancel_slot = Arc::new(std::sync::Mutex::new(CancellationToken::new()));
    let cancel_slot_task = Arc::clone(&cancel_slot);
    let cancel_requested = Arc::new(AtomicBool::new(false));
    let cancel_req_task = Arc::clone(&cancel_requested);

    tokio::spawn(async move {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(180))
            .build()
            .unwrap_or_default();

        // Only connect user-configured MCP servers (never auto-execute untrusted `.tokion/mcp.json`).
        let mcp = McpManager::connect_all(&cfg.mcp_servers, guard.root()).await;
        let project_instructions = load_project_instructions(guard.root());

        let mut provider = cfg.provider.clone();
        let mut mode = cfg.mode;
        let (mut history, mut total_in, mut total_out) =
            load_history_from_store(&cfg.store, &cfg.session_id);
        let mut total_cached: u64 = 0;

        if let Some(prompt) = cfg.initial_prompt.clone() {
            if !prompt.trim().is_empty() {
                if cancel_req_task.swap(false, Ordering::AcqRel) {
                    let _ = cfg
                        .events_tx
                        .send(DaemonEvent::SessionStatusChanged {
                            session_id: cfg.session_id.clone(),
                            status: SessionStatus::Canceled,
                            reason: Some("Canceled by user".into()),
                        })
                        .await;
                } else {
                    let token = fresh_cancel(&cancel_slot_task);
                    run_user_input(
                        &http,
                        &mut provider,
                        &mut mode,
                        &guard,
                        &cfg,
                        &mcp,
                        &project_instructions,
                        &mut history,
                        (&mut total_in, &mut total_out, &mut total_cached),
                        prompt,
                        Vec::new(),
                        &token,
                    )
                    .await;
                    if token.is_cancelled() {
                        cancel_req_task.store(false, Ordering::Release);
                    }
                }
            }
        } else {
            let _ = cfg
                .events_tx
                .send(DaemonEvent::SessionStatusChanged {
                    session_id: cfg.session_id.clone(),
                    status: SessionStatus::Idle,
                    reason: None,
                })
                .await;
        }

        while let Some(ctrl) = rx.recv().await {
            match ctrl {
                NativeAgentControl::Prompt(text) => {
                    if cancel_req_task.swap(false, Ordering::AcqRel) {
                        let _ = cfg
                            .events_tx
                            .send(DaemonEvent::SessionStatusChanged {
                                session_id: cfg.session_id.clone(),
                                status: SessionStatus::Canceled,
                                reason: Some("Canceled by user".into()),
                            })
                            .await;
                        continue;
                    }
                    let token = fresh_cancel(&cancel_slot_task);
                    run_user_input(
                        &http,
                        &mut provider,
                        &mut mode,
                        &guard,
                        &cfg,
                        &mcp,
                        &project_instructions,
                        &mut history,
                        (&mut total_in, &mut total_out, &mut total_cached),
                        text,
                        Vec::new(),
                        &token,
                    )
                    .await;
                    if token.is_cancelled() {
                        cancel_req_task.store(false, Ordering::Release);
                    }
                }
                NativeAgentControl::PromptWithImages { text, images } => {
                    if cancel_req_task.swap(false, Ordering::AcqRel) {
                        let _ = cfg
                            .events_tx
                            .send(DaemonEvent::SessionStatusChanged {
                                session_id: cfg.session_id.clone(),
                                status: SessionStatus::Canceled,
                                reason: Some("Canceled by user".into()),
                            })
                            .await;
                        continue;
                    }
                    let token = fresh_cancel(&cancel_slot_task);
                    run_user_input(
                        &http,
                        &mut provider,
                        &mut mode,
                        &guard,
                        &cfg,
                        &mcp,
                        &project_instructions,
                        &mut history,
                        (&mut total_in, &mut total_out, &mut total_cached),
                        text,
                        images,
                        &token,
                    )
                    .await;
                    if token.is_cancelled() {
                        cancel_req_task.store(false, Ordering::Release);
                    }
                }
                NativeAgentControl::SetMode(new_mode) => {
                    mode = new_mode;
                    let _ = cfg
                        .events_tx
                        .send(DaemonEvent::ModeChanged {
                            session_id: cfg.session_id.clone(),
                            mode,
                        })
                        .await;
                }
                NativeAgentControl::UndoCheckpoint(cp_id) => {
                    match perform_undo(&cfg, guard.root(), &cp_id).await {
                        Ok(msg) => {
                            emit_text(&cfg.events_tx, &cfg.session_id, &format!("{msg}\n")).await
                        }
                        Err(e) => {
                            let _ = cfg
                                .events_tx
                                .send(DaemonEvent::Error {
                                    session_id: Some(cfg.session_id.clone()),
                                    message: e,
                                })
                                .await;
                        }
                    }
                }
                NativeAgentControl::Compact => {
                    match compact_history(
                        &http,
                        &provider,
                        &cfg.store,
                        &cfg.session_id,
                        &mut history,
                    )
                    .await
                    {
                        Ok((removed, preview)) => {
                            let _ = cfg
                                .events_tx
                                .send(DaemonEvent::SessionCompacted {
                                    session_id: cfg.session_id.clone(),
                                    removed_messages: removed,
                                    summary_preview: preview,
                                })
                                .await;
                        }
                        Err(e) => {
                            let _ = cfg
                                .events_tx
                                .send(DaemonEvent::Error {
                                    session_id: Some(cfg.session_id.clone()),
                                    message: format!("Compaction failed: {e}"),
                                })
                                .await;
                        }
                    }
                }
                NativeAgentControl::Cancel => {
                    cancel_req_task.store(false, Ordering::Release);
                    let _ = cfg
                        .events_tx
                        .send(DaemonEvent::SessionStatusChanged {
                            session_id: cfg.session_id.clone(),
                            status: SessionStatus::Canceled,
                            reason: Some("Canceled by user".into()),
                        })
                        .await;
                }
            }
        }
    });

    Ok(NativeAgentHandle {
        tx,
        cancel: cancel_slot,
        cancel_requested,
    })
}

fn fresh_cancel(slot: &Arc<std::sync::Mutex<CancellationToken>>) -> CancellationToken {
    let tok = CancellationToken::new();
    if let Ok(mut g) = slot.lock() {
        *g = tok.clone();
    }
    tok
}

fn load_history_from_store(store: &SessionStore, session_id: &str) -> (Vec<LlmMessage>, u64, u64) {
    let Ok(rows) = store.load_messages(session_id) else {
        return (Vec::new(), 0, 0);
    };
    let mut out = Vec::with_capacity(rows.len());
    let mut in_sum = 0u64;
    let mut out_sum = 0u64;
    for r in rows {
        in_sum += r.input_tokens;
        out_sum += r.output_tokens;
        let role = match r.role.as_str() {
            "system" => LlmRole::System,
            "assistant" => LlmRole::Assistant,
            "tool" => LlmRole::Tool,
            _ => LlmRole::User,
        };
        let blocks: Vec<ContentBlock> =
            serde_json::from_str(&r.content_json).unwrap_or_else(|_| {
                vec![ContentBlock::Text {
                    text: r.content_json,
                }]
            });
        out.push(LlmMessage { role, blocks });
    }
    (out, in_sum, out_sum)
}

#[allow(clippy::too_many_arguments)]
async fn run_user_input(
    http: &reqwest::Client,
    provider: &mut ProviderConfig,
    mode: &mut AgentMode,
    guard: &WorkspaceGuard,
    cfg: &NativeAgentConfig,
    mcp: &McpManager,
    project_instructions: &str,
    history: &mut Vec<LlmMessage>,
    totals: (&mut u64, &mut u64, &mut u64),
    raw_input: String,
    images: Vec<ImageAttachment>,
    cancel: &CancellationToken,
) {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() && images.is_empty() {
        return;
    }

    let mut effective_prompt = trimmed.to_string();

    if !images.is_empty() && trimmed.starts_with('/') {
        let _ = cfg
            .events_tx
            .send(DaemonEvent::Error {
                session_id: Some(cfg.session_id.clone()),
                message: "Slash commands cannot be combined with image attachments.".into(),
            })
            .await;
        return;
    }

    // Handle built-in and custom slash commands when no images are attached.
    if images.is_empty() && trimmed.starts_with('/') {
        match trimmed {
            "/plan" => {
                *mode = AgentMode::Plan;
                let _ = cfg
                    .events_tx
                    .send(DaemonEvent::ModeChanged {
                        session_id: cfg.session_id.clone(),
                        mode: *mode,
                    })
                    .await;
                emit_text(
                    &cfg.events_tx,
                    &cfg.session_id,
                    "Switched to PLAN mode (read-only).\n",
                )
                .await;
                return;
            }
            "/build" => {
                *mode = AgentMode::Build;
                let _ = cfg
                    .events_tx
                    .send(DaemonEvent::ModeChanged {
                        session_id: cfg.session_id.clone(),
                        mode: *mode,
                    })
                    .await;
                emit_text(
                    &cfg.events_tx,
                    &cfg.session_id,
                    "Switched to BUILD mode (read/write).\n",
                )
                .await;
                return;
            }
            "/review" => {
                *mode = AgentMode::Review;
                let _ = cfg
                    .events_tx
                    .send(DaemonEvent::ModeChanged {
                        session_id: cfg.session_id.clone(),
                        mode: *mode,
                    })
                    .await;
                emit_text(
                    &cfg.events_tx,
                    &cfg.session_id,
                    "Switched to REVIEW mode (read-only).\n",
                )
                .await;
                return;
            }
            "/compact" => {
                match compact_history(http, provider, &cfg.store, &cfg.session_id, history).await {
                    Ok((removed, preview)) => {
                        let _ = cfg
                            .events_tx
                            .send(DaemonEvent::SessionCompacted {
                                session_id: cfg.session_id.clone(),
                                removed_messages: removed,
                                summary_preview: preview.clone(),
                            })
                            .await;
                        emit_text(
                            &cfg.events_tx,
                            &cfg.session_id,
                            &format!("Compacted {removed} messages.\n{preview}\n"),
                        )
                        .await;
                    }
                    Err(e) => {
                        emit_text(
                            &cfg.events_tx,
                            &cfg.session_id,
                            &format!("Compact error: {e}\n"),
                        )
                        .await;
                    }
                }
                return;
            }
            "/undo" => {
                let latest = cfg
                    .store
                    .list_checkpoints(&cfg.session_id)
                    .ok()
                    .and_then(|v| v.into_iter().next());
                if let Some(cp) = latest {
                    match perform_undo(cfg, guard.root(), &cp.id).await {
                        Ok(msg) => {
                            emit_text(&cfg.events_tx, &cfg.session_id, &format!("{msg}\n")).await
                        }
                        Err(e) => {
                            emit_text(
                                &cfg.events_tx,
                                &cfg.session_id,
                                &format!("Undo failed: {e}\n"),
                            )
                            .await
                        }
                    }
                } else {
                    emit_text(
                        &cfg.events_tx,
                        &cfg.session_id,
                        "No checkpoints found for this session.\n",
                    )
                    .await;
                }
                return;
            }
            "/clear" => {
                match cfg.store.clear_messages(&cfg.session_id) {
                    Ok(()) => {
                        history.clear();
                        emit_text(
                            &cfg.events_tx,
                            &cfg.session_id,
                            "Session history cleared.\n",
                        )
                        .await;
                    }
                    Err(e) => {
                        let _ = cfg
                            .events_tx
                            .send(DaemonEvent::Error {
                                session_id: Some(cfg.session_id.clone()),
                                message: format!("Failed to clear history: {e}"),
                            })
                            .await;
                    }
                }
                return;
            }
            "/memory" => {
                let g = load_global_memory();
                let p = load_project_memory(guard.root());
                let body = format_memory_for_prompt(&g, &p);
                let msg = if body.is_empty() {
                    "Persistent memory is empty. Use `/remember <note>` or `/remember --global <note>`.\n".to_string()
                } else {
                    format!("{body}\n")
                };
                emit_text(&cfg.events_tx, &cfg.session_id, &msg).await;
                return;
            }
            "/help" => {
                let custom = discover_slash_commands(guard.root());
                let custom_line = if custom.is_empty() {
                    String::new()
                } else {
                    let names: Vec<String> =
                        custom.iter().map(|c| format!("/{}", c.name)).collect();
                    format!("Custom commands: {}\n", names.join(" "))
                };
                emit_text(
                    &cfg.events_tx,
                    &cfg.session_id,
                    &format!(
                        "Commands: /build /plan /review /compact /undo /clear /model <id> /remember [--global] <note> /memory /help\n{custom_line}"
                    ),
                )
                .await;
                return;
            }
            _ => {
                if let Some(rest) = trimmed.strip_prefix("/model ") {
                    let m = rest.trim();
                    if !m.is_empty() {
                        provider.model = m.to_string();
                        emit_text(
                            &cfg.events_tx,
                            &cfg.session_id,
                            &format!("Model switched to {m}\n"),
                        )
                        .await;
                        return;
                    }
                } else if let Some(rest) = trimmed.strip_prefix("/remember ") {
                    let rest = rest.trim();
                    let (is_global, note) = if let Some(g) = rest.strip_prefix("--global ") {
                        (true, g.trim())
                    } else {
                        (false, rest)
                    };
                    let res = if is_global {
                        append_global_memory(note).map(|()| "Saved to global memory.\n")
                    } else {
                        append_project_memory(guard.root(), note)
                            .map(|()| "Saved to project memory.\n")
                    };
                    match res {
                        Ok(ok_msg) => emit_text(&cfg.events_tx, &cfg.session_id, ok_msg).await,
                        Err(e) => {
                            emit_text(
                                &cfg.events_tx,
                                &cfg.session_id,
                                &format!("Memory error: {e}\n"),
                            )
                            .await
                        }
                    }
                    return;
                } else {
                    let mut parts = trimmed[1..].splitn(2, char::is_whitespace);
                    let cmd_name = parts.next().unwrap_or("").to_ascii_lowercase();
                    let cmd_args = parts.next().unwrap_or("");
                    if let Some(custom) = discover_slash_commands(guard.root())
                        .into_iter()
                        .find(|c| c.name == cmd_name)
                    {
                        effective_prompt = expand_custom_command(&custom, cmd_args);
                    }
                }
            }
        }
    }

    if images.len() > MAX_IMAGES_PER_PROMPT {
        let _ = cfg
            .events_tx
            .send(DaemonEvent::Error {
                session_id: Some(cfg.session_id.clone()),
                message: format!("Too many images (max {MAX_IMAGES_PER_PROMPT} per prompt)."),
            })
            .await;
        return;
    }
    for img in &images {
        if let Err(e) = validate_image_attachment(img) {
            let _ = cfg
                .events_tx
                .send(DaemonEvent::Error {
                    session_id: Some(cfg.session_id.clone()),
                    message: e,
                })
                .await;
            return;
        }
    }

    let _ = cfg
        .events_tx
        .send(DaemonEvent::SessionStatusChanged {
            session_id: cfg.session_id.clone(),
            status: SessionStatus::Running,
            reason: None,
        })
        .await;

    // Auto-checkpoint workspace before modifying files in Build mode.
    if *mode == AgentMode::Build {
        match checkpoint::create_checkpoint(guard.root()).await {
            Ok(Some(tree_oid)) => {
                let label: String = trimmed.chars().take(60).collect();
                if let Ok(cp) = cfg
                    .store
                    .save_checkpoint(&cfg.session_id, &tree_oid, &label)
                {
                    let _ = cfg
                        .events_tx
                        .send(DaemonEvent::CheckpointCreated {
                            session_id: cfg.session_id.clone(),
                            checkpoint: cp,
                        })
                        .await;
                }
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(session_id = %cfg.session_id, error = %e, "checkpoint creation failed");
            }
        }
    }

    // Persist & append user prompt (with optional Vision images).
    let has_images = !images.is_empty();
    let user_msg = if has_images {
        LlmMessage::user_with_images(effective_prompt, images)
    } else {
        LlmMessage::user_text(&effective_prompt)
    };
    let persisted_user_id = {
        let json = serde_json::to_string(&user_msg.blocks).unwrap_or_else(|_| "[]".into());
        cfg.store
            .append_message(&cfg.session_id, "user", &json, 0, 0, 0)
            .ok()
            .map(|m| m.id)
    };
    history.push(user_msg);

    let mcp_specs = if *mode == AgentMode::Build {
        mcp.tool_specs()
    } else {
        Vec::new()
    };
    let mut all_tools: Vec<ToolSpec> = builtin_tool_specs(true);
    all_tools.extend(mcp_specs.iter().cloned());
    let memory_section =
        format_memory_for_prompt(&load_global_memory(), &load_project_memory(guard.root()));
    let system_prompt = build_system_prompt_with_memory(
        guard.root(),
        *mode,
        project_instructions,
        &memory_section,
        mcp_specs.len(),
    );

    let (total_in, total_out, total_cached) = totals;
    let mut final_status = SessionStatus::Completed;
    let mut final_reason: Option<String> = None;
    let mut hit_turn_limit = false;

    for turn in 0..MAX_AGENT_TURNS {
        if cancel.is_cancelled() {
            final_status = SessionStatus::Canceled;
            final_reason = Some("Canceled by user".into());
            break;
        }
        if estimate_tokens(history) > COMPACT_THRESHOLD_TOKENS {
            if let Ok((removed, preview)) =
                compact_history(http, provider, &cfg.store, &cfg.session_id, history).await
            {
                let _ = cfg
                    .events_tx
                    .send(DaemonEvent::SessionCompacted {
                        session_id: cfg.session_id.clone(),
                        removed_messages: removed,
                        summary_preview: preview,
                    })
                    .await;
            }
        }

        let (ev_tx, mut ev_rx) = mpsc::channel::<StreamEvent>(128);
        let http_c = http.clone();
        let prov_c = provider.clone();
        let sys_c = system_prompt.clone();
        let hist_c = history.clone();
        let tools_c = all_tools.clone();
        let stream_task = tokio::spawn(async move {
            stream_completion(&http_c, &prov_c, &sys_c, &hist_c, &tools_c, ev_tx).await
        });

        let mut assistant_text = String::new();
        let mut assistant_thinking = String::new();
        let mut thinking_signature: Option<String> = None;
        let mut tool_calls: Vec<(String, String, Value)> = Vec::new();
        let mut turn_in = 0u64;
        let mut turn_out = 0u64;
        let mut turn_cached = 0u64;

        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    stream_task.abort();
                    final_status = SessionStatus::Canceled;
                    final_reason = Some("Canceled by user".into());
                    break;
                }
                maybe_ev = ev_rx.recv() => {
                    let Some(ev) = maybe_ev else { break; };
                    match ev {
                        StreamEvent::TextDelta(t) => {
                            assistant_text.push_str(&t);
                            let _ = cfg.events_tx.send(DaemonEvent::TextDelta {
                                session_id: cfg.session_id.clone(),
                                text: t,
                            }).await;
                        }
                        StreamEvent::ThinkingDelta(t) => {
                            assistant_thinking.push_str(&t);
                            let _ = cfg.events_tx.send(DaemonEvent::ThinkingDelta {
                                session_id: cfg.session_id.clone(),
                                text: t,
                            }).await;
                        }
                        StreamEvent::ThinkingSignature(sig) => {
                            thinking_signature = Some(sig);
                        }
                        StreamEvent::ToolUse { id, name, input } => {
                            let preview: String = input.to_string().chars().take(240).collect();
                            let _ = cfg.events_tx.send(DaemonEvent::ToolCall {
                                session_id: cfg.session_id.clone(),
                                call_id: id.clone(),
                                name: name.clone(),
                                input_preview: preview,
                            }).await;
                            tool_calls.push((id, name, input));
                        }
                        StreamEvent::Usage { input_tokens, output_tokens, cached_tokens } => {
                            turn_in = input_tokens;
                            turn_out = output_tokens;
                            turn_cached = cached_tokens;
                        }
                        StreamEvent::Done { .. } => {}
                    }
                }
            }
        }

        if final_status == SessionStatus::Canceled {
            break;
        }

        match stream_task.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                // Roll back rejected multimodal user message so a bad image never poisons future turns.
                if turn == 0 && has_images && assistant_text.is_empty() && tool_calls.is_empty() {
                    history.pop();
                    if let Some(ref mid) = persisted_user_id {
                        let _ = cfg.store.delete_message(mid);
                    }
                }
                let _ = cfg
                    .events_tx
                    .send(DaemonEvent::Error {
                        session_id: Some(cfg.session_id.clone()),
                        message: e.clone(),
                    })
                    .await;
                final_status = SessionStatus::Failed;
                final_reason = Some(e);
                break;
            }
            Err(e) => {
                let msg = format!("stream task panicked: {e}");
                final_status = SessionStatus::Failed;
                final_reason = Some(msg);
                break;
            }
        }

        *total_in += turn_in;
        *total_out += turn_out;
        *total_cached += turn_cached;
        if turn_in > 0 || turn_out > 0 {
            let _ = cfg
                .events_tx
                .send(DaemonEvent::UsageUpdated {
                    session_id: cfg.session_id.clone(),
                    input_tokens: *total_in,
                    output_tokens: *total_out,
                    cached_tokens: *total_cached,
                    cost_usd: 0.0,
                })
                .await;
        }

        let mut assistant_blocks = Vec::new();
        if !assistant_thinking.is_empty() {
            assistant_blocks.push(ContentBlock::Thinking {
                thinking: assistant_thinking,
                signature: thinking_signature,
            });
        }
        if !assistant_text.is_empty() {
            assistant_blocks.push(ContentBlock::Text {
                text: assistant_text,
            });
        }
        for (id, name, input) in &tool_calls {
            assistant_blocks.push(ContentBlock::ToolUse {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            });
        }
        if !assistant_blocks.is_empty() {
            persist_msg(
                &cfg.store,
                &cfg.session_id,
                "assistant",
                &assistant_blocks,
                turn_in,
                turn_out,
            );
            history.push(LlmMessage {
                role: LlmRole::Assistant,
                blocks: assistant_blocks,
            });
        }

        if tool_calls.is_empty() {
            break;
        }
        if turn + 1 == MAX_AGENT_TURNS {
            hit_turn_limit = true;
        }

        // Parallelize pure read-only tool batches; run side-effecting calls sequentially.
        let all_ro = tool_calls.iter().all(|(_, name, input)| {
            is_read_only_tool(name) && !input_targets_sensitive(guard, name, input)
        });

        let tctx = ToolContext {
            session_id: &cfg.session_id,
            guard,
            mode: *mode,
            policy: cfg.approval_policy,
            approvals: &cfg.approvals,
            store: &cfg.store,
            events_tx: &cfg.events_tx,
            cancel,
        };

        let results: Vec<(String, String, bool, Option<PathBuf>)> =
            if all_ro && tool_calls.len() > 1 {
                let tctx_ref = &tctx;
                let futs = tool_calls.iter().map(|(id, name, input)| {
                    let id_c = id.clone();
                    let name_c = name.clone();
                    let input_c = input.clone();
                    async move {
                        match execute_builtin_tool(tctx_ref, &name_c, &input_c).await {
                            Ok((out, touched)) => (id_c, out, false, touched),
                            Err(err) => (id_c, err, true, None),
                        }
                    }
                });
                join_all(futs).await
            } else {
                let mut out_vec = Vec::with_capacity(tool_calls.len());
                for (id, name, input) in &tool_calls {
                    if cancel.is_cancelled() {
                        out_vec.push((id.clone(), "canceled".into(), true, None));
                        continue;
                    }
                    let (content, is_error, touched) = if name == "subagent" {
                        match run_readonly_subagent(
                            http,
                            provider,
                            guard,
                            project_instructions,
                            &tctx,
                            input,
                        )
                        .await
                        {
                            Ok(txt) => (txt, false, None),
                            Err(e) => (e, true, None),
                        }
                    } else if mcp.is_mcp_tool(name) {
                        if *mode != AgentMode::Build {
                            (
                                format!(
                                    "MCP tools are disabled in {:?} mode; switch to /build",
                                    *mode
                                ),
                                true,
                                None,
                            )
                        } else {
                            let preview: String = input.to_string().chars().take(300).collect();
                            match gate_approval(&tctx, name, &preview).await {
                                Ok(()) => match mcp.call_tool(name, input).await {
                                    Ok(txt) => (txt, false, None),
                                    Err(e) => (e, true, None),
                                },
                                Err(e) => (e, true, None),
                            }
                        }
                    } else {
                        match execute_builtin_tool(&tctx, name, input).await {
                            Ok((txt, path)) => (txt, false, path),
                            Err(e) => (e, true, None),
                        }
                    };
                    out_vec.push((id.clone(), content, is_error, touched));
                }
                out_vec
            };

        let mut modified_any = false;
        let mut tool_blocks = Vec::with_capacity(results.len());
        for (call_id, mut content, is_error, touched) in results {
            if let Some(ref p) = touched {
                modified_any = true;
                if let Some(diag) = check_file_diagnostics(guard.root(), p, cfg.lsp_enabled).await {
                    content.push('\n');
                    content.push_str(&diag);
                }
            }
            let preview: String = content.chars().take(600).collect();
            let _ = cfg
                .events_tx
                .send(DaemonEvent::ToolResult {
                    session_id: cfg.session_id.clone(),
                    call_id: call_id.clone(),
                    is_error,
                    output_preview: preview,
                })
                .await;
            tool_blocks.push(ContentBlock::ToolResult {
                tool_use_id: call_id,
                content,
                is_error,
            });
        }

        persist_msg(&cfg.store, &cfg.session_id, "tool", &tool_blocks, 0, 0);
        history.push(LlmMessage {
            role: LlmRole::Tool,
            blocks: tool_blocks,
        });

        if modified_any {
            emit_git_diff(guard.root(), &cfg.session_id, &cfg.events_tx).await;
        }
    }

    if hit_turn_limit && final_status == SessionStatus::Completed {
        final_status = SessionStatus::Failed;
        final_reason = Some(format!(
            "reached maximum agent turn limit ({MAX_AGENT_TURNS})"
        ));
    }

    let _ = cfg
        .events_tx
        .send(DaemonEvent::SessionStatusChanged {
            session_id: cfg.session_id.clone(),
            status: final_status,
            reason: final_reason,
        })
        .await;
}

fn input_targets_sensitive(guard: &WorkspaceGuard, name: &str, input: &Value) -> bool {
    if name != "read" {
        return false;
    }
    let Some(raw) = input.get("path").and_then(|v| v.as_str()) else {
        return false;
    };
    guard.is_sensitive(std::path::Path::new(raw))
}

async fn run_readonly_subagent(
    http: &reqwest::Client,
    provider: &ProviderConfig,
    guard: &WorkspaceGuard,
    project_instructions: &str,
    parent_ctx: &ToolContext<'_>,
    input: &Value,
) -> Result<String, String> {
    let prompt = input
        .get("prompt")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "subagent missing 'prompt'".to_string())?;
    let role = input
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("explore");
    let sys = build_system_prompt(
        guard.root(),
        if role == "review" {
            AgentMode::Review
        } else {
            AgentMode::Plan
        },
        project_instructions,
        0,
    );
    let tools = read_only_tool_specs();
    let mut history = vec![LlmMessage::user_text(prompt)];
    let sub_ctx = ToolContext {
        session_id: parent_ctx.session_id,
        guard,
        mode: AgentMode::Plan,
        policy: parent_ctx.policy,
        approvals: parent_ctx.approvals,
        store: parent_ctx.store,
        events_tx: parent_ctx.events_tx,
        cancel: parent_ctx.cancel,
    };

    for _ in 0..MAX_SUBAGENT_TURNS {
        let (tx, mut rx) = mpsc::channel(64);
        let http_c = http.clone();
        let prov_c = provider.clone();
        let sys_c = sys.clone();
        let hist_c = history.clone();
        let tools_c = tools.clone();
        let task = tokio::spawn(async move {
            stream_completion(&http_c, &prov_c, &sys_c, &hist_c, &tools_c, tx).await
        });
        let mut text = String::new();
        let mut calls = Vec::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                StreamEvent::TextDelta(t) => text.push_str(&t),
                StreamEvent::ToolUse { id, name, input } => calls.push((id, name, input)),
                _ => {}
            }
        }
        task.await.map_err(|e| e.to_string())??;
        let mut ablocks = Vec::new();
        if !text.is_empty() {
            ablocks.push(ContentBlock::Text { text: text.clone() });
        }
        for (id, name, inp) in &calls {
            ablocks.push(ContentBlock::ToolUse {
                id: id.clone(),
                name: name.clone(),
                input: inp.clone(),
            });
        }
        history.push(LlmMessage {
            role: LlmRole::Assistant,
            blocks: ablocks,
        });
        if calls.is_empty() {
            return Ok(text);
        }
        let mut tblocks = Vec::new();
        for (id, name, inp) in calls {
            let (body, is_err) = if is_read_only_tool(&name) {
                match execute_builtin_tool(&sub_ctx, &name, &inp).await {
                    Ok((out, _)) => (out, false),
                    Err(e) => (e, true),
                }
            } else {
                ("subagent is strictly read-only".into(), true)
            };
            tblocks.push(ContentBlock::ToolResult {
                tool_use_id: id,
                content: body,
                is_error: is_err,
            });
        }
        history.push(LlmMessage {
            role: LlmRole::Tool,
            blocks: tblocks,
        });
    }
    Ok(history
        .last()
        .map(|m| m.text_content())
        .unwrap_or_else(|| "Subagent reached turn limit.".into()))
}

async fn perform_undo(
    cfg: &NativeAgentConfig,
    workspace: &std::path::Path,
    cp_id: &str,
) -> Result<String, String> {
    let cp = cfg
        .store
        .get_checkpoint(&cfg.session_id, cp_id)?
        .ok_or_else(|| format!("checkpoint '{cp_id}' not found"))?;
    checkpoint::restore_checkpoint(workspace, &cp.tree_oid).await?;
    emit_git_diff(workspace, &cfg.session_id, &cfg.events_tx).await;
    Ok(format!(
        "Restored checkpoint {} ({})",
        &cp.id[..8.min(cp.id.len())],
        cp.label
    ))
}

async fn emit_git_diff(
    workspace: &std::path::Path,
    session_id: &str,
    events_tx: &mpsc::Sender<DaemonEvent>,
) {
    let status = tokio::process::Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(["status", "--short"])
        .output()
        .await
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let diff = tokio::process::Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(["diff", "--stat", "-p"])
        .output()
        .await
        .map(|o| {
            let s = String::from_utf8_lossy(&o.stdout);
            if s.chars().count() > 32_000 {
                let mut t: String = s.chars().take(32_000).collect();
                t.push_str("\n…[diff truncated]");
                t
            } else {
                s.to_string()
            }
        })
        .unwrap_or_default();
    let _ = events_tx
        .send(DaemonEvent::DiffUpdated {
            session_id: session_id.to_string(),
            status,
            diff,
        })
        .await;
}

fn persist_msg(
    store: &SessionStore,
    session_id: &str,
    role: &str,
    blocks: &[ContentBlock],
    in_tok: u64,
    out_tok: u64,
) {
    let json_s = serde_json::to_string(blocks).unwrap_or_else(|_| "[]".into());
    let _ = store.append_message(session_id, role, &json_s, in_tok, out_tok, 0);
}

async fn emit_text(tx: &mpsc::Sender<DaemonEvent>, session_id: &str, text: &str) {
    let _ = tx
        .send(DaemonEvent::TextDelta {
            session_id: session_id.to_string(),
            text: text.to_string(),
        })
        .await;
}

/// Convenience helper for headless one-shot CLI execution (`tokion-code run`).
pub async fn run_oneshot(
    workspace: PathBuf,
    provider: ProviderConfig,
    mode: AgentMode,
    policy: ApprovalPolicy,
    mcp_servers: Vec<McpServerConfig>,
    lsp_enabled: bool,
    prompt: String,
) -> Result<(), String> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return Err("prompt cannot be empty".into());
    }
    if trimmed.starts_with('/') {
        return Err("slash commands require interactive session mode (`tokion-code serve`)".into());
    }
    let store = Arc::new(SessionStore::open_in_memory()?);
    let approvals = ApprovalBroker::default();
    let session_id = uuid::Uuid::new_v4().to_string();
    let now = Utc::now();
    store.upsert_session(&SessionSummary {
        id: session_id.clone(),
        title: trimmed.chars().take(50).collect(),
        agent: AgentKind::Native,
        mode,
        model: Some(provider.model.clone()),
        workspace: workspace.to_string_lossy().into(),
        worktree_slug: None,
        status: SessionStatus::Running,
        created_at: now,
        updated_at: now,
        input_tokens: 0,
        output_tokens: 0,
        cached_tokens: 0,
        estimated_cost_usd: 0.0,
    })?;

    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let _handle = spawn_native_agent(NativeAgentConfig {
        session_id: session_id.clone(),
        workspace,
        provider,
        mode,
        approval_policy: policy,
        approvals: approvals.clone(),
        store,
        mcp_servers,
        lsp_enabled,
        initial_prompt: Some(trimmed.to_string()),
        events_tx: ev_tx,
    })?;

    while let Some(ev) = ev_rx.recv().await {
        match ev {
            DaemonEvent::TextDelta { text, .. } => {
                print!("{text}");
                let _ = std::io::Write::flush(&mut std::io::stdout());
            }
            DaemonEvent::ToolCall {
                name,
                input_preview,
                ..
            } => {
                eprintln!("\n[tool] {name} {input_preview}");
            }
            DaemonEvent::ToolResult {
                is_error,
                output_preview,
                ..
            } => {
                let tag = if is_error { "error" } else { "ok" };
                let first = output_preview.lines().next().unwrap_or("");
                eprintln!("[{tag}] {first}");
            }
            DaemonEvent::ApprovalRequested { request } => {
                eprintln!(
                    "[approval denied in non-interactive mode ({:?})] {}: {} (pass --policy auto_approve to allow)",
                    request.risk, request.tool_name, request.command_preview
                );
                approvals
                    .resolve(tokion_code_protocol::ApprovalDecision {
                        request_id: request.id,
                        approved: false,
                        remember_for_session: false,
                        decided_by: "non-interactive".into(),
                    })
                    .await;
            }
            DaemonEvent::Error { message, .. } => {
                eprintln!("\n[error] {message}");
            }
            DaemonEvent::SessionStatusChanged { status, reason, .. } => {
                if matches!(
                    status,
                    SessionStatus::Completed | SessionStatus::Failed | SessionStatus::Canceled
                ) {
                    println!();
                    return if status == SessionStatus::Completed {
                        Ok(())
                    } else {
                        Err(reason.unwrap_or_else(|| format!("session ended: {status:?}")))
                    };
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn native_agent_multi_turn_edit_and_plan_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("app.txt");
        std::fs::write(&file, "hello old\n").unwrap();

        let server = MockServer::start().await;
        // Turn 1: call `edit`
        let sse1 = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"edit\",\"arguments\":\"{\\\"path\\\":\\\"app.txt\\\",\\\"old_string\\\":\\\"old\\\",\\\"new_string\\\":\\\"new\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        // Turn 2: final reply
        let sse2 = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Updated app.txt!\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse1),
            )
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse2),
            )
            .mount(&server)
            .await;

        let store = Arc::new(SessionStore::open_in_memory().unwrap());
        let now = Utc::now();
        store
            .upsert_session(&SessionSummary {
                id: "s-eng".into(),
                title: "eng".into(),
                agent: AgentKind::Native,
                mode: AgentMode::Build,
                model: Some("gpt-6.2-astra".into()),
                workspace: tmp.path().to_string_lossy().into(),
                worktree_slug: None,
                status: SessionStatus::Running,
                created_at: now,
                updated_at: now,
                input_tokens: 0,
                output_tokens: 0,
                cached_tokens: 0,
                estimated_cost_usd: 0.0,
            })
            .unwrap();

        let (ev_tx, mut ev_rx) = mpsc::channel(64);
        let handle = spawn_native_agent(NativeAgentConfig {
            session_id: "s-eng".into(),
            workspace: tmp.path().to_path_buf(),
            provider: ProviderConfig {
                openai_base_url: server.uri(),
                anthropic_base_url: String::new(),
                api_key: "sk-test".into(),
                model: "gpt-6.2-astra".into(),
                max_tokens: 1024,
                thinking_budget: None,
            },
            mode: AgentMode::Build,
            approval_policy: ApprovalPolicy::Safe,
            approvals: ApprovalBroker::default(),
            store: Arc::clone(&store),
            mcp_servers: Vec::new(),
            lsp_enabled: false,
            initial_prompt: Some("replace old with new".into()),
            events_tx: ev_tx,
        })
        .unwrap();

        let mut saw_done = false;
        let mut collected = String::new();
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), ev_rx.recv()).await {
            match ev {
                DaemonEvent::TextDelta { text, .. } => collected.push_str(&text),
                DaemonEvent::SessionStatusChanged {
                    status: SessionStatus::Completed,
                    ..
                } => {
                    saw_done = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_done);
        assert!(collected.contains("Updated app.txt!"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello new\n");
        assert!(store.load_messages("s-eng").unwrap().len() >= 3);

        // Slash command /plan switches mode locally
        handle
            .send(NativeAgentControl::Prompt("/plan".into()))
            .await
            .unwrap();
        let mut switched = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv()).await {
            if matches!(
                ev,
                DaemonEvent::ModeChanged {
                    mode: AgentMode::Plan,
                    ..
                }
            ) {
                switched = true;
                break;
            }
        }
        assert!(switched);
    }
}
