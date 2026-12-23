//! Universal PTY adapter (`portable-pty`) supporting Aider, DeepSeek Harness, or any interactive CLI.

use std::io::{Read, Write};

use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use tokio::sync::mpsc;
use tokion_code_protocol::{DaemonEvent, SessionStatus};

use super::{AgentControl, AgentHandle, SpawnContext};

pub fn spawn_pty(ctx: SpawnContext) -> Result<AgentHandle, String> {
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 36,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| format!("openpty failed: {e}"))?;

    let argv = ctx.command.clone().unwrap_or_else(|| {
        #[cfg(unix)]
        {
            vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())]
        }
        #[cfg(windows)]
        {
            vec!["cmd.exe".into()]
        }
    });
    if argv.is_empty() {
        return Err("PTY command cannot be empty".into());
    }

    let mut cmd = CommandBuilder::new(&argv[0]);
    for arg in &argv[1..] {
        cmd.arg(arg);
    }
    cmd.cwd(&ctx.workspace);
    for (k, v) in &ctx.env {
        cmd.env(k, v);
    }

    let mut child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| format!("failed to spawn PTY command '{}': {e}", argv[0]))?;
    drop(pair.slave);

    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| format!("pty reader failed: {e}"))?;
    let mut writer = pair
        .master
        .take_writer()
        .map_err(|e| format!("pty writer failed: {e}"))?;
    let master = pair.master;

    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<AgentControl>(64);
    let sid = ctx.session_id.clone();
    let events_tx = ctx.events_tx.clone();
    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(64);

    // Blocking PTY reader thread.
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if out_tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    // Optional initial prompt written to PTY stdin.
    if let Some(prompt) = ctx.initial_prompt {
        let _ = writer.write_all(prompt.as_bytes());
        let _ = writer.write_all(b"\n");
        let _ = writer.flush();
    }

    tokio::spawn(async move {
        let mut writer = writer;
        let master = master;
        loop {
            tokio::select! {
                chunk = out_rx.recv() => {
                    match chunk {
                        Some(bytes) => {
                            let data = String::from_utf8_lossy(&bytes).into_owned();
                            let _ = events_tx.send(DaemonEvent::PtyOutput {
                                session_id: sid.clone(),
                                data,
                            }).await;
                        }
                        None => break,
                    }
                }
                ctrl = ctrl_rx.recv() => {
                    match ctrl {
                        Some(AgentControl::Prompt(p)) => {
                            let _ = writer.write_all(p.as_bytes());
                            let _ = writer.write_all(b"\n");
                            let _ = writer.flush();
                        }
                        Some(AgentControl::PtyInput(d)) => {
                            let _ = writer.write_all(d.as_bytes());
                            let _ = writer.flush();
                        }
                        Some(AgentControl::Resize { cols, rows }) => {
                            let _ = master.resize(PtySize {
                                rows: rows.max(4),
                                cols: cols.max(10),
                                pixel_width: 0,
                                pixel_height: 0,
                            });
                        }
                        Some(AgentControl::Cancel) | None => {
                            let _ = child.kill();
                            let _ = child.wait();
                            let _ = events_tx.send(DaemonEvent::SessionStatusChanged {
                                session_id: sid,
                                status: SessionStatus::Canceled,
                                reason: Some("canceled by user".into()),
                            }).await;
                            return;
                        }
                        Some(AgentControl::SetMode(_))
                        | Some(AgentControl::UndoCheckpoint(_))
                        | Some(AgentControl::Compact) => {}
                    }
                }
            }
        }
        let ok = child.wait().map(|s| s.success()).unwrap_or(false);
        let _ = events_tx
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
    use crate::approval::ApprovalBroker;
    use std::collections::HashMap;
    use tokion_code_protocol::ApprovalPolicy;

    #[cfg(unix)]
    #[tokio::test]
    async fn spawns_real_pty_and_captures_output() {
        let (tx, mut rx) = mpsc::channel(32);
        let ctx = SpawnContext {
            session_id: "pty-1".into(),
            workspace: std::env::temp_dir(),
            model: None,
            initial_prompt: None,
            command: Some(vec!["/bin/echo".into(), "tokion-pty-ok".into()]),
            env: HashMap::new(),
            approval_policy: ApprovalPolicy::Safe,
            approvals: ApprovalBroker::default(),
            events_tx: tx,
        };
        let _handle = spawn_pty(ctx).expect("pty spawn should succeed");
        let mut saw_output = false;
        let mut saw_done = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline && (!saw_output || !saw_done) {
            match tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv()).await {
                Ok(Some(DaemonEvent::PtyOutput { data, .. })) if data.contains("tokion-pty-ok") => {
                    saw_output = true;
                }
                Ok(Some(DaemonEvent::SessionStatusChanged {
                    status: SessionStatus::Completed,
                    ..
                })) => {
                    saw_done = true;
                }
                Ok(None) | Err(_) => break,
                _ => {}
            }
        }
        assert!(saw_output, "expected PTY echo output");
        assert!(saw_done, "expected PTY completion event");
    }
}
