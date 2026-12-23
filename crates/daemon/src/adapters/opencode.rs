//! OpenCode adapter using Agent Client Protocol (`opencode acp`, JSON-RPC 2.0 over stdio).

use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokion_code_protocol::{DaemonEvent, SessionStatus};

use super::{truncate_preview, AgentControl, AgentHandle, SpawnContext};

/// Pure ACP message parser converting `session/update` notifications into `DaemonEvent`s.
pub fn parse_acp_message(session_id: &str, line: &str) -> Vec<DaemonEvent> {
    let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
        return Vec::new();
    };
    let method = val.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let mut events = Vec::new();

    if method == "session/update" {
        let update = val.pointer("/params/update").unwrap_or(&Value::Null);
        match update
            .get("sessionUpdate")
            .and_then(|v| v.as_str())
            .unwrap_or("")
        {
            "agent_message_chunk" => {
                if let Some(txt) = update.pointer("/content/text").and_then(|v| v.as_str()) {
                    events.push(DaemonEvent::TextDelta {
                        session_id: session_id.to_string(),
                        text: txt.to_string(),
                    });
                }
            }
            "agent_thought_chunk" => {
                if let Some(txt) = update.pointer("/content/text").and_then(|v| v.as_str()) {
                    events.push(DaemonEvent::ThinkingDelta {
                        session_id: session_id.to_string(),
                        text: txt.to_string(),
                    });
                }
            }
            "tool_call" => {
                let call_id = update
                    .get("toolCallId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let name = update
                    .get("title")
                    .or_else(|| update.get("kind"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("tool")
                    .to_string();
                let input_preview = update
                    .get("rawInput")
                    .map(|i| truncate_preview(&i.to_string(), 400))
                    .unwrap_or_default();
                events.push(DaemonEvent::ToolCall {
                    session_id: session_id.to_string(),
                    call_id,
                    name,
                    input_preview,
                });
            }
            "tool_call_update" => {
                if let Some(status) = update.get("status").and_then(|v| v.as_str()) {
                    if status == "completed" || status == "failed" {
                        let call_id = update
                            .get("toolCallId")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let output_preview = update
                            .get("rawOutput")
                            .map(|o| truncate_preview(&o.to_string(), 500))
                            .unwrap_or_default();
                        events.push(DaemonEvent::ToolResult {
                            session_id: session_id.to_string(),
                            call_id,
                            is_error: status == "failed",
                            output_preview,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    events
}

fn rpc_req(id: u64, method: &str, params: Value) -> String {
    format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        })
    )
}

pub fn spawn_opencode(ctx: SpawnContext) -> Result<AgentHandle, String> {
    let mut cmd = Command::new("opencode");
    cmd.current_dir(&ctx.workspace)
        .arg("acp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in &ctx.env {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn `opencode acp`: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "opencode stdin unavailable".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "opencode stdout unavailable".to_string())?;
    let stderr = child.stderr.take();

    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<AgentControl>(32);
    let sid = ctx.session_id.clone();
    let tx = ctx.events_tx.clone();
    let initial = ctx.initial_prompt.clone();
    let cwd = ctx.workspace.to_string_lossy().to_string();
    let approvals = ctx.approvals.clone();
    let policy = ctx.approval_policy;

    tokio::spawn(async move {
        let next_id = AtomicU64::new(1);
        let init_id = next_id.fetch_add(1, Ordering::Relaxed);
        let _ = stdin
            .write_all(
                rpc_req(
                    init_id,
                    "initialize",
                    json!({
                        "protocolVersion": 1,
                        "clientCapabilities": {},
                        "clientInfo": { "name": "tokion-code", "version": env!("CARGO_PKG_VERSION") }
                    }),
                )
                .as_bytes(),
            )
            .await;

        let new_id = next_id.fetch_add(1, Ordering::Relaxed);
        let _ = stdin
            .write_all(
                rpc_req(
                    new_id,
                    "session/new",
                    json!({ "cwd": cwd, "mcpServers": [] }),
                )
                .as_bytes(),
            )
            .await;
        let _ = stdin.flush().await;

        let mut acp_session_id: Option<String> = None;
        let mut pending_prompt = initial;
        let mut reader = BufReader::new(stdout).lines();
        let mut err_reader = stderr.map(|s| BufReader::new(s).lines());

        loop {
            tokio::select! {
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
                line_res = reader.next_line() => {
                    match line_res {
                        Ok(Some(line)) => {
                            if let Ok(val) = serde_json::from_str::<Value>(line.trim()) {
                                if val.get("id").and_then(|v| v.as_u64()) == Some(new_id) {
                                    acp_session_id = val
                                        .pointer("/result/sessionId")
                                        .and_then(|v| v.as_str())
                                        .map(String::from);
                                    if let (Some(asid), Some(p)) = (acp_session_id.as_deref(), pending_prompt.take()) {
                                        let req = rpc_req(
                                            next_id.fetch_add(1, Ordering::Relaxed),
                                            "session/prompt",
                                            json!({
                                                "sessionId": asid,
                                                "prompt": [{ "type": "text", "text": p }]
                                            }),
                                        );
                                        let _ = stdin.write_all(req.as_bytes()).await;
                                        let _ = stdin.flush().await;
                                    }
                                    continue;
                                }
                                if val.get("method").and_then(|v| v.as_str()) == Some("session/request_permission") {
                                    if let Some(rpc_id) = val.get("id").cloned() {
                                        let title = val
                                            .pointer("/params/toolCall/title")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("opencode_tool");
                                        let raw_in = val
                                            .pointer("/params/toolCall/rawInput")
                                            .map(|v| v.to_string())
                                            .unwrap_or_default();
                                        let approved = match approvals
                                            .create_pending(policy, &sid, title, &raw_in)
                                            .await
                                        {
                                            Ok(Some((req, rx))) => {
                                                let _ = tx.send(DaemonEvent::ApprovalRequested { request: req.clone() }).await;
                                                let wait_fut = approvals.wait_for_decision(&req.id, rx);
                                                tokio::pin!(wait_fut);
                                                let dec = loop {
                                                    tokio::select! {
                                                        d = &mut wait_fut => break d,
                                                        ctrl = ctrl_rx.recv() => {
                                                            if matches!(ctrl, Some(AgentControl::Cancel) | None) {
                                                                approvals.cancel_request(&req.id).await;
                                                                let _ = child.kill().await;
                                                                let _ = tx.send(DaemonEvent::SessionStatusChanged {
                                                                    session_id: sid,
                                                                    status: SessionStatus::Canceled,
                                                                    reason: Some("canceled during approval".into()),
                                                                }).await;
                                                                return;
                                                            }
                                                        }
                                                    }
                                                };
                                                let _ = tx.send(DaemonEvent::ApprovalResolved { decision: dec.clone() }).await;
                                                dec.approved
                                            }
                                            Ok(None) => true,
                                            Err(_) => false,
                                        };
                                        let outcome = if approved {
                                            json!({ "outcome": "selected", "optionId": "allow_once" })
                                        } else {
                                            json!({ "outcome": "cancelled" })
                                        };
                                        let resp = format!(
                                            "{}\n",
                                            json!({ "jsonrpc": "2.0", "id": rpc_id, "result": { "outcome": outcome } })
                                        );
                                        let _ = stdin.write_all(resp.as_bytes()).await;
                                        let _ = stdin.flush().await;
                                        continue;
                                    }
                                }
                            }
                            for ev in parse_acp_message(&sid, &line) {
                                let _ = tx.send(ev).await;
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
                ctrl = ctrl_rx.recv() => {
                    match ctrl {
                        Some(AgentControl::Prompt(p)) => {
                            if let Some(ref asid) = acp_session_id {
                                let req = rpc_req(
                                    next_id.fetch_add(1, Ordering::Relaxed),
                                    "session/prompt",
                                    json!({
                                        "sessionId": asid,
                                        "prompt": [{ "type": "text", "text": p }]
                                    }),
                                );
                                let _ = tx.send(DaemonEvent::SessionStatusChanged {
                                    session_id: sid.clone(),
                                    status: SessionStatus::Running,
                                    reason: None,
                                }).await;
                                let _ = stdin.write_all(req.as_bytes()).await;
                                let _ = stdin.flush().await;
                            } else {
                                pending_prompt = Some(p);
                            }
                        }
                        Some(AgentControl::Cancel) | None => {
                            let _ = child.kill().await;
                            let _ = tx.send(DaemonEvent::SessionStatusChanged {
                                session_id: sid,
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
        let ok = child.wait().await.map(|s| s.success()).unwrap_or(false);
        let _ = tx
            .send(DaemonEvent::SessionStatusChanged {
                session_id: sid,
                status: if ok {
                    SessionStatus::Completed
                } else {
                    SessionStatus::Failed
                },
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
    fn parses_acp_session_updates() {
        let txt = parse_acp_message(
            "o1",
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"working"}}}}"#,
        );
        assert!(matches!(&txt[0], DaemonEvent::TextDelta { text, .. } if text == "working"));

        let tc = parse_acp_message(
            "o1",
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call","toolCallId":"x1","title":"edit","rawInput":{"file":"a.rs"}}}}"#,
        );
        assert!(
            matches!(&tc[0], DaemonEvent::ToolCall { call_id, name, .. } if call_id == "x1" && name == "edit")
        );

        let tr = parse_acp_message(
            "o1",
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call_update","toolCallId":"x1","status":"completed","rawOutput":"ok"}}}"#,
        );
        assert!(matches!(
            &tr[0],
            DaemonEvent::ToolResult {
                is_error: false,
                ..
            }
        ));
    }
}
