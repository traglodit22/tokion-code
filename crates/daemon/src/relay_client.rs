//! Outbound zero-knowledge E2E WebSocket relay client with encrypted pairing,
//! per-epoch keys, immediate revocation checks, and connect/write timeouts.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokion_code_protocol::{ChannelRole, E2eChannel, EncryptedEnvelope, RelayFrame};
use tracing::{info, warn};

use crate::session::AppContext;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

async fn send_encrypted<S>(write: &mut S, ch: &mut E2eChannel, frame: &RelayFrame) -> Result<(), ()>
where
    S: SinkExt<Message> + Unpin,
{
    let enc = ch.encrypt_frame(frame).map_err(|_| ())?;
    let raw = serde_json::to_string(&enc).map_err(|_| ())?;
    match tokio::time::timeout(WRITE_TIMEOUT, write.send(Message::Text(raw.into()))).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

pub fn spawn_relay_loop(ctx: AppContext, relay_url: String) {
    tokio::spawn(async move {
        let mut backoff_secs = 1u64;
        loop {
            let (daemon_id, daemon_name, kp) = {
                let cfg = ctx.config.read().await;
                let Ok(kp) = cfg.keypair() else {
                    warn!("Invalid daemon X25519 keypair in config; stopping relay loop");
                    return;
                };
                (cfg.daemon_id.clone(), cfg.daemon_name.clone(), kp)
            };
            let sep = if relay_url.contains('?') { '&' } else { '?' };
            let url = format!("{relay_url}{sep}role=daemon&daemon_id={daemon_id}");

            let conn = tokio::time::timeout(CONNECT_TIMEOUT, connect_async(&url)).await;
            match conn {
                Ok(Ok((ws, _))) => {
                    backoff_secs = 1;
                    info!(relay = %relay_url, "Connected to E2E relay");
                    let (mut write, mut read) = ws.split();
                    let mut channels: HashMap<String, E2eChannel> = HashMap::new();
                    let mut events_rx = ctx.events_tx.subscribe();
                    let (cmd_reply_tx, mut cmd_reply_rx) =
                        tokio::sync::mpsc::channel::<(String, RelayFrame)>(64);

                    loop {
                        tokio::select! {
                            incoming = read.next() => {
                                let Some(Ok(msg)) = incoming else {
                                    break;
                                };
                                let Message::Text(text) = msg else {
                                    continue;
                                };
                                let Ok(env) = serde_json::from_str::<EncryptedEnvelope>(&text) else {
                                    continue;
                                };
                                if env.daemon_id != daemon_id {
                                    continue;
                                }

                                // Live revocation check against current paired_devices on every frame.
                                let paired_dev = ctx
                                    .list_devices()
                                    .await
                                    .into_iter()
                                    .find(|d| d.client_id == env.client_id);

                                let Some(dev) = paired_dev else {
                                    // Unknown client: authenticate AEAD FIRST, then check encrypted PairRequest.
                                    channels.remove(&env.client_id);
                                    let Ok(mut temp_ch) = E2eChannel::new(
                                        ChannelRole::Daemon,
                                        &kp,
                                        &env.sender_pk_b64,
                                        &daemon_id,
                                        &env.client_id,
                                    ) else {
                                        continue;
                                    };
                                    let Ok(RelayFrame::PairRequest { pairing_code, client_name }) =
                                        temp_ch.decrypt_envelope(&env)
                                    else {
                                        warn!(client = %env.client_id, "Dropped unauthenticated non-pairing frame");
                                        continue;
                                    };
                                    match ctx
                                        .verify_and_consume_pairing(
                                            &pairing_code,
                                            &env.client_id,
                                            client_name,
                                            &env.sender_pk_b64,
                                        )
                                        .await
                                    {
                                        Ok(true) => {
                                            let ack = RelayFrame::PairAck {
                                                daemon_id: daemon_id.clone(),
                                                daemon_name: daemon_name.clone(),
                                            };
                                            if send_encrypted(&mut write, &mut temp_ch, &ack).await.is_err() {
                                                break;
                                            }
                                            channels.insert(env.client_id.clone(), temp_ch);
                                        }
                                        _ => {
                                            warn!(client = %env.client_id, "Invalid or expired pairing code");
                                        }
                                    }
                                    continue;
                                };

                                // Verify pubkey matches the registered paired device.
                                if env.sender_pk_b64 != dev.public_key_b64 {
                                    warn!(client = %env.client_id, "Rejected frame with mismatched device pubkey");
                                    continue;
                                }

                                let ch = match channels.get_mut(&env.client_id) {
                                    Some(existing) if existing.peer_pk_b64() == dev.public_key_b64 => existing,
                                    _ => {
                                        let Ok(fresh) = E2eChannel::new(
                                            ChannelRole::Daemon,
                                            &kp,
                                            &dev.public_key_b64,
                                            &daemon_id,
                                            &env.client_id,
                                        ) else {
                                            continue;
                                        };
                                        channels.insert(env.client_id.clone(), fresh);
                                        channels.get_mut(&env.client_id).unwrap()
                                    }
                                };

                                let Ok(frame) = ch.decrypt_envelope(&env) else {
                                    warn!(client = %env.client_id, "Rejected invalid/replayed E2E frame");
                                    continue;
                                };

                                if let RelayFrame::Command { command, .. } = frame {
                                    // Execute off the relay loop so ApprovalRequested/ResolveApproval never deadlock.
                                    let ctx_c = ctx.clone();
                                    let rtx = cmd_reply_tx.clone();
                                    let cid = env.client_id.clone();
                                    tokio::spawn(async move {
                                        let reply_opt = match ctx_c.execute_command(command).await {
                                            Ok(opt) => opt,
                                            Err(e) => Some(RelayFrame::Event {
                                                event: tokion_code_protocol::DaemonEvent::Error {
                                                    session_id: None,
                                                    message: e,
                                                },
                                            }),
                                        };
                                        if let Some(reply) = reply_opt {
                                            let _ = rtx.send((cid, reply)).await;
                                        }
                                    });
                                }
                            }
                            Some((cid, reply)) = cmd_reply_rx.recv() => {
                                if let Some(ch) = channels.get_mut(&cid) {
                                    if send_encrypted(&mut write, ch, &reply).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            ev_res = events_rx.recv() => {
                                let Ok(event) = ev_res else {
                                    continue;
                                };
                                let frame = RelayFrame::Event { event };
                                let paired_ids: std::collections::HashSet<String> = ctx
                                    .list_devices()
                                    .await
                                    .into_iter()
                                    .map(|d| d.client_id)
                                    .collect();
                                let mut revoked = Vec::new();
                                let mut write_failed = false;
                                for (cid, ch) in &mut channels {
                                    if !paired_ids.contains(cid) {
                                        revoked.push(cid.clone());
                                        continue;
                                    }
                                    if send_encrypted(&mut write, ch, &frame).await.is_err() {
                                        write_failed = true;
                                        break;
                                    }
                                }
                                for cid in revoked {
                                    channels.remove(&cid);
                                }
                                if write_failed {
                                    break;
                                }
                            }
                        }
                    }
                    warn!("Disconnected from E2E relay; retrying");
                }
                Ok(Err(e)) => {
                    warn!(error = %e, retry_secs = backoff_secs, "Relay connection failed");
                }
                Err(_) => {
                    warn!(retry_secs = backoff_secs, "Relay connection timed out");
                }
            }
            tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
            backoff_secs = (backoff_secs * 2).min(30);
        }
    });
}
