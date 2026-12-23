//! Claude Code adapter using official NDJSON `stream-json` stdio protocol.

use std::process::Stdio;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokion_code_protocol::{DaemonEvent, SessionStatus};

use super::{truncate_preview, AgentControl, AgentHandle, SpawnContext};

/// Pure NDJSON parser converting one line of `claude --output-format stream-json` into events.
pub fn parse_claude_ndjson_line(session_id: &str, line: &str) -> Vec<DaemonEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return Vec::new();
    };
    let mut events = Vec::new();
    let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");

    match kind {
        "assistant" => {
            if let Some(blocks) = val.pointer("/message/content").and_then(|v| v.as_array()) {
                for b in blocks {
                    match b.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                        "text" => {
                            if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                                if !t.is_empty() {
                                    events.push(DaemonEvent::TextDelta {
                                        session_id: session_id.to_string(),
                                        text: t.to_string(),
                                    });
                                }
                            }
                        }
                        "thinking" => {
                            if let Some(t) = b.get("thinking").and_then(|v| v.as_str()) {
                                if !t.is_empty() {
                                    events.push(DaemonEvent::ThinkingDelta {
                                        session_id: session_id.to_string(),
                                        text: t.to_string(),
                                    });
                                }
                            }
                        }
                        "tool_use" => {
                            let call_id = b
                                .get("id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let name = b
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("tool")
                                .to_string();
                            let input_preview = b
                                .get("input")
                                .map(|i| truncate_preview(&i.to_string(), 400))
                                .unwrap_or_default();
                            events.push(DaemonEvent::ToolCall {
                                session_id: session_id.to_string(),
                                call_id,
                                name,
                                input_preview,
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
        "user" => {
            if let Some(blocks) = val.pointer("/message/content").and_then(|v| v.as_array()) {
                for b in blocks {
                    if b.get("type").and_then(|v| v.as_str()) == Some("tool_result") {
                        let call_id = b
                            .get("tool_use_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let is_error = b.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false);
                        let raw_out = match b.get("content") {
                            Some(Value::String(s)) => s.clone(),
                            Some(other) => other.to_string(),
                            None => String::new(),
                        };
                        events.push(DaemonEvent::ToolResult {
                            session_id: session_id.to_string(),
                            call_id,
                            is_error,
                            output_preview: truncate_preview(&raw_out, 500),
                        });
                    }
                }
            }
        }
        "content_block_delta" => {
            if let Some(delta) = val.get("delta") {
                match delta.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                    "text_delta" => {
                        if let Some(t) = delta.get("text").and_then(|v| v.as_str()) {
                            events.push(DaemonEvent::TextDelta {
                                session_id: session_id.to_string(),
                                text: t.to_string(),
                            });
                        }
                    }
                    "thinking_delta" => {
                        if let Some(t) = delta.get("thinking").and_then(|v| v.as_str()) {
                            events.push(DaemonEvent::ThinkingDelta {
                                session_id: session_id.to_string(),
                                text: t.to_string(),
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        "result" => {
            if let Some(usage) = val.get("usage") {
                let input_tokens = usage
                    .get("input_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let output_tokens = usage
                    .get("output_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let cached_tokens = usage
                    .get("cache_read_input_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let cost_usd = val
                    .get("total_cost_usd")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                events.push(DaemonEvent::UsageUpdated {
                    session_id: session_id.to_string(),
                    input_tokens,
                    output_tokens,
                    cached_tokens,
                    cost_usd,
                });
            }
            let is_err = val
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if is_err {
                let msg = val
                    .get("result")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Claude Code turn failed")
                    .to_string();
                events.push(DaemonEvent::Error {
                    session_id: Some(session_id.to_string()),
                    message: msg,
                });
            }
            events.push(DaemonEvent::SessionStatusChanged {
                session_id: session_id.to_string(),
                status: if is_err {
                    SessionStatus::Failed
                } else {
                    SessionStatus::Idle
                },
                reason: None,
            });
        }
        _ => {}
    }
    events
}

fn format_claude_user_line(prompt: &str) -> String {
    let payload = json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": [{ "type": "text", "text": prompt }]
        }
    });
    format!("{payload}\n")
}

pub fn spawn_claude(ctx: SpawnContext) -> Result<AgentHandle, String> {
    let mut cmd = Command::new("claude");
    cmd.current_dir(&ctx.workspace)
        .args([
            "-p",
            "--output-format",
            "stream-json",
            "--input-format",
            "stream-json",
            "--verbose",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(ref model) = ctx.model {
        if !model.trim().is_empty() {
            cmd.arg("--model").arg(model.trim());
        }
    }
    if ctx.approval_policy == tokion_code_protocol::ApprovalPolicy::AlwaysAsk {
        // Headless stream-json cannot present interactive Claude prompts, so restrict to plan mode.
        cmd.args(["--permission-mode", "plan"]);
    }
    for (k, v) in &ctx.env {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn `claude`: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "claude stdin unavailable".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "claude stdout unavailable".to_string())?;
    let stderr = child.stderr.take();

    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<AgentControl>(32);
    let sid = ctx.session_id.clone();
    let tx = ctx.events_tx.clone();
    let initial = ctx.initial_prompt.clone();

    tokio::spawn(async move {
        if let Some(prompt) = initial {
            let line = format_claude_user_line(&prompt);
            let _ = stdin.write_all(line.as_bytes()).await;
            let _ = stdin.flush().await;
        }
        let mut reader = BufReader::new(stdout).lines();
        let mut err_reader = stderr.map(|s| BufReader::new(s).lines());

        loop {
            tokio::select! {
                line_res = reader.next_line() => {
                    match line_res {
                        Ok(Some(line)) => {
                            for ev in parse_claude_ndjson_line(&sid, &line) {
                                let _ = tx.send(ev).await;
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
                err_res = async {
                    match err_reader.as_mut() {
                        Some(r) => r.next_line().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let Ok(Some(line)) = err_res {
                        let clean = line.trim();
                        if !clean.is_empty() {
                            let _ = tx.send(DaemonEvent::Error {
                                session_id: Some(sid.clone()),
                                message: truncate_preview(clean, 300),
                            }).await;
                        }
                    } else {
                        err_reader = None;
                    }
                }
                ctrl = ctrl_rx.recv() => {
                    match ctrl {
                        Some(AgentControl::Prompt(p)) => {
                            let line = format_claude_user_line(&p);
                            let _ = tx.send(DaemonEvent::SessionStatusChanged {
                                session_id: sid.clone(),
                                status: SessionStatus::Running,
                                reason: None,
                            }).await;
                            if stdin.write_all(line.as_bytes()).await.is_err() {
                                break;
                            }
                            let _ = stdin.flush().await;
                        }
                        Some(AgentControl::Cancel) | None => {
                            let _ = child.kill().await;
                            let _ = tx.send(DaemonEvent::SessionStatusChanged {
                                session_id: sid.clone(),
                                status: SessionStatus::Canceled,
                                reason: Some("canceled by user".into()),
                            }).await;
                            return;
                        }
                        Some(AgentControl::PtyInput(_))
                        | Some(AgentControl::Resize { .. })
                        | Some(AgentControl::SetMode(_))
                        | Some(AgentControl::UndoCheckpoint(_))
                        | Some(AgentControl::Compact) => {}
                    }
                }
            }
        }
        let status = child.wait().await;
        let final_status = match status {
            Ok(s) if s.success() => SessionStatus::Completed,
            _ => SessionStatus::Failed,
        };
        let _ = tx
            .send(DaemonEvent::SessionStatusChanged {
                session_id: sid,
                status: final_status,
                reason: None,
            })
            .await;
    });

    Ok(AgentHandle::new(ctrl_tx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_assistant_tool_result_and_usage_ndjson() {
        let evs = parse_claude_ndjson_line(
            "s1",
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"plan"},{"type":"text","text":"hi"},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
        );
        assert_eq!(evs.len(), 3);
        assert!(matches!(&evs[0], DaemonEvent::ThinkingDelta { text, .. } if text == "plan"));
        assert!(matches!(&evs[1], DaemonEvent::TextDelta { text, .. } if text == "hi"));
        assert!(matches!(&evs[2], DaemonEvent::ToolCall { name, .. } if name == "Bash"));

        let res = parse_claude_ndjson_line(
            "s1",
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok","is_error":false}]}}"#,
        );
        assert!(
            matches!(&res[0], DaemonEvent::ToolResult { call_id, is_error: false, .. } if call_id == "t1")
        );

        let usage = parse_claude_ndjson_line(
            "s1",
            r#"{"type":"result","is_error":false,"total_cost_usd":0.12,"usage":{"input_tokens":100,"output_tokens":50,"cache_read_input_tokens":80}}"#,
        );
        assert!(matches!(
            &usage[0],
            DaemonEvent::UsageUpdated {
                input_tokens: 100,
                output_tokens: 50,
                cached_tokens: 80,
                ..
            }
        ));
        assert!(matches!(
            &usage[1],
            DaemonEvent::SessionStatusChanged {
                status: SessionStatus::Idle,
                ..
            }
        ));
    }
}
