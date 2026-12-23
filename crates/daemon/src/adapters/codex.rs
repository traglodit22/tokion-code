//! OpenAI Codex CLI adapter using `codex app-server` (JSON-RPC 2.0 over stdio).

use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokion_code_protocol::{DaemonEvent, SessionStatus};

use super::{truncate_preview, AgentControl, AgentHandle, SpawnContext};

/// Pure JSON-RPC notification parser for `codex app-server`.
pub fn parse_codex_rpc_message(session_id: &str, line: &str) -> Vec<DaemonEvent> {
    let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
        return Vec::new();
    };
    let method = val.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = val.get("params").unwrap_or(&Value::Null);
    let mut events = Vec::new();

    match method {
        "item/agentMessage/delta" | "agent_message_delta" => {
            if let Some(delta) = params.get("delta").and_then(|v| v.as_str()) {
                events.push(DaemonEvent::TextDelta {
                    session_id: session_id.to_string(),
                    text: delta.to_string(),
                });
            }
        }
        "item/reasoning/summaryTextDelta" | "reasoning_delta" => {
            if let Some(delta) = params.get("delta").and_then(|v| v.as_str()) {
                events.push(DaemonEvent::ThinkingDelta {
                    session_id: session_id.to_string(),
                    text: delta.to_string(),
                });
            }
        }
        "item/started" => {
            if let Some(item) = params.get("item") {
                if item.get("type").and_then(|v| v.as_str()) == Some("commandExecution") {
                    let call_id = item
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let cmd = item.get("command").and_then(|v| v.as_str()).unwrap_or("");
                    events.push(DaemonEvent::ToolCall {
                        session_id: session_id.to_string(),
                        call_id,
                        name: "commandExecution".to_string(),
                        input_preview: truncate_preview(cmd, 400),
                    });
                }
            }
        }
        "turn/completed" => {
            events.push(DaemonEvent::SessionStatusChanged {
                session_id: session_id.to_string(),
                status: SessionStatus::Idle,
                reason: None,
            });
        }
        "error" => {
            let msg = params
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Codex error")
                .to_string();
            events.push(DaemonEvent::Error {
                session_id: Some(session_id.to_string()),
                message: msg,
            });
        }
        _ => {}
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

pub fn spawn_codex(ctx: SpawnContext) -> Result<AgentHandle, String> {
    let mut cmd = Command::new("codex");
    cmd.current_dir(&ctx.workspace)
        .arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in &ctx.env {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn `codex app-server`: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "codex stdin unavailable".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "codex stdout unavailable".to_string())?;
    let stderr = child.stderr.take();

    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<AgentControl>(32);
    let sid = ctx.session_id.clone();
    let tx = ctx.events_tx.clone();
    let initial = ctx.initial_prompt.clone();
    let model = ctx.model.clone();
    let cwd = ctx.workspace.to_string_lossy().to_string();
    let approvals = ctx.approvals.clone();
    let policy = ctx.approval_policy;

    tokio::spawn(async move {
        let next_id = AtomicU64::new(1);
        let init_msg = rpc_req(
            next_id.fetch_add(1, Ordering::Relaxed),
            "initialize",
            json!({
                "clientInfo": { "name": "tokion-code", "version": env!("CARGO_PKG_VERSION") }
            }),
        );
        let _ = stdin.write_all(init_msg.as_bytes()).await;

        let mut thread_params = json!({ "cwd": cwd });
        if let Some(ref m) = model {
            if !m.trim().is_empty() {
                thread_params["model"] = Value::String(m.trim().to_string());
            }
        }
        let thread_req_id = next_id.fetch_add(1, Ordering::Relaxed);
        let _ = stdin
            .write_all(rpc_req(thread_req_id, "thread/start", thread_params).as_bytes())
            .await;
        let _ = stdin.flush().await;

        let mut thread_id: Option<String> = None;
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
                                // Capture thread/start response.
                                if val.get("id").and_then(|v| v.as_u64()) == Some(thread_req_id) {
                                    thread_id = val
                                        .pointer("/result/thread/id")
                                        .or_else(|| val.pointer("/result/threadId"))
                                        .and_then(|v| v.as_str())
                                        .map(String::from);
                                    if let (Some(tid), Some(prompt)) = (thread_id.as_deref(), pending_prompt.take()) {
                                        let msg = rpc_req(
                                            next_id.fetch_add(1, Ordering::Relaxed),
                                            "turn/start",
                                            json!({
                                                "threadId": tid,
                                                "input": [{ "type": "text", "text": prompt }]
                                            }),
                                        );
                                        let _ = stdin.write_all(msg.as_bytes()).await;
                                        let _ = stdin.flush().await;
                                    }
                                    continue;
                                }

                                // Forward approval requests from Codex app-server to ApprovalBroker.
                                let method = val.get("method").and_then(|v| v.as_str()).unwrap_or("");
                                if matches!(method, "item/commandExecution/requestApproval" | "item/fileChange/requestApproval") {
                                    if let Some(rpc_id) = val.get("id").cloned() {
                                        let preview = val
                                            .pointer("/params/command")
                                            .or_else(|| val.pointer("/params/reason"))
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("Codex requested approval");
                                        let approved = match approvals
                                            .create_pending(policy, &sid, method, preview)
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
                                        let resp = format!(
                                            "{}\n",
                                            json!({
                                                "jsonrpc": "2.0",
                                                "id": rpc_id,
                                                "result": {
                                                    "decision": if approved { "accept" } else { "decline" }
                                                }
                                            })
                                        );
                                        let _ = stdin.write_all(resp.as_bytes()).await;
                                        let _ = stdin.flush().await;
                                        continue;
                                    }
                                }
                            }
                            for ev in parse_codex_rpc_message(&sid, &line) {
                                let _ = tx.send(ev).await;
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
                ctrl = ctrl_rx.recv() => {
                    match ctrl {
                        Some(AgentControl::Prompt(p)) => {
                            if let Some(ref tid) = thread_id {
                                let msg = rpc_req(
                                    next_id.fetch_add(1, Ordering::Relaxed),
                                    "turn/start",
                                    json!({
                                        "threadId": tid,
                                        "input": [{ "type": "text", "text": p }]
                                    }),
                                );
                                let _ = tx.send(DaemonEvent::SessionStatusChanged {
                                    session_id: sid.clone(),
                                    status: SessionStatus::Running,
                                    reason: None,
                                }).await;
                                let _ = stdin.write_all(msg.as_bytes()).await;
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
    fn parses_codex_deltas_and_commands() {
        let evs = parse_codex_rpc_message(
            "c1",
            r#"{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"delta":"hello"}}"#,
        );
        assert!(matches!(&evs[0], DaemonEvent::TextDelta { text, .. } if text == "hello"));

        let cmd = parse_codex_rpc_message(
            "c1",
            r#"{"jsonrpc":"2.0","method":"item/started","params":{"item":{"type":"commandExecution","id":"k1","command":"cargo test"}}}"#,
        );
        assert!(
            matches!(&cmd[0], DaemonEvent::ToolCall { name, input_preview, .. } if name == "commandExecution" && input_preview == "cargo test")
        );

        let done = parse_codex_rpc_message(
            "c1",
            r#"{"jsonrpc":"2.0","method":"turn/completed","params":{}}"#,
        );
        assert!(matches!(
            &done[0],
            DaemonEvent::SessionStatusChanged {
                status: SessionStatus::Idle,
                ..
            }
        ));
    }
}
