//! Opt-in `@tokionaibot` notification, approval & task bridge (`telegram_bridge.rs`).
//!
//! Strictly opt-in (`--telegram-notify` / `telegram_notify = true` in config.toml) and
//! strictly disabled for BYOK (`ProviderPreset::Custom`) or empty API keys so zero data
//! ever leaks to Tokion/APIrf servers when a user brings their own provider key.
//!
//! Privacy guarantee: approval prompts transmit only classified `request.summary`
//! (never raw command arguments, tokens, passwords, or file contents).

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;
use tokion_code_protocol::{
    AgentKind, ApprovalDecision, ApprovalRequest, ApprovalRisk, DaemonEvent, SessionStatus,
};
use tracing::{info, warn};

use crate::config::{DaemonConfig, ProviderPreset};
use crate::session::AppContext;

const POLL_WAIT_APPROVAL_SECS: u64 = 25;
const POLL_WAIT_TASK_SECS: u64 = 20;
const LOCAL_APPROVAL_TTL_SECS: i64 = 300;
const MAX_CONCURRENT_TG_TASKS: usize = 2;
const MAX_SEEN_IDS: usize = 512;
const MAX_TASK_PROMPT_CHARS: usize = 2000;

pub fn should_enable_bridge(cfg: &DaemonConfig, cli_enable: bool, cli_disable: bool) -> bool {
    let opted_in = if cli_disable {
        false
    } else {
        cli_enable || cfg.telegram_notify
    };
    opted_in && cfg.provider != ProviderPreset::Custom && !cfg.api_key.trim().is_empty()
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    let mut out = String::new();
    for (i, ch) in trimmed.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn risk_str(r: ApprovalRisk) -> &'static str {
    match r {
        ApprovalRisk::High => "high",
        ApprovalRisk::Medium => "medium",
        ApprovalRisk::Low => "low",
    }
}

fn remaining_ttl_secs(req: &ApprovalRequest) -> Option<i64> {
    let elapsed = (Utc::now() - req.created_at).num_seconds().max(0);
    let rem = LOCAL_APPROVAL_TTL_SECS - elapsed;
    if rem <= 5 {
        None
    } else {
        Some(rem.min(LOCAL_APPROVAL_TTL_SECS))
    }
}

fn parse_strict_decision(p: &ApprovalPollResp) -> Option<(bool, bool)> {
    match (p.status.as_str(), p.approved) {
        ("approved", Some(true)) => Some((true, p.remember_for_session)),
        ("denied", Some(false)) | ("expired", Some(false)) => Some((false, false)),
        _ => None,
    }
}

struct BoundedSeen {
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl BoundedSeen {
    fn new() -> Self {
        Self {
            set: HashSet::new(),
            order: VecDeque::new(),
        }
    }

    fn insert(&mut self, id: String) -> bool {
        if !self.set.insert(id.clone()) {
            return false;
        }
        self.order.push_back(id);
        if self.order.len() > MAX_SEEN_IDS {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }
}

#[derive(Debug, Deserialize)]
struct ApprovalPollResp {
    status: String,
    #[serde(default)]
    approved: Option<bool>,
    #[serde(default)]
    remember_for_session: bool,
}

#[derive(Debug, Deserialize)]
struct TaskItem {
    #[serde(default)]
    id: String,
    prompt: String,
    #[serde(default)]
    source: String,
}

#[derive(Debug, Deserialize)]
struct TasksPollResp {
    #[serde(default)]
    tasks: Vec<TaskItem>,
}

async fn post_approval_summary(
    ctx: &AppContext,
    http: &reqwest::Client,
    origin: &str,
    api_key: &str,
    daemon_id: &str,
    daemon_name: &str,
    request: &ApprovalRequest,
) {
    let Some(ttl_secs) = remaining_ttl_secs(req_ref(request)) else {
        return;
    };
    let notify_url = format!("{origin}/api/v1/code/notify");
    // Summary-only privacy: send classified risk summary, never raw command arguments or file contents.
    let body = json!({
        "kind": "approval_request",
        "request_id": request.id,
        "daemon_id": daemon_id,
        "daemon_name": truncate_chars(daemon_name, 64),
        "session_id": request.session_id,
        "tool_name": truncate_chars(&request.tool_name, 64),
        "risk": risk_str(request.risk),
        "command_preview": truncate_chars(&request.summary, 240),
        "ttl_secs": ttl_secs,
    });
    match http
        .post(&notify_url)
        .bearer_auth(api_key)
        .json(&body)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            spawn_approval_poller(
                ctx.clone(),
                http.clone(),
                origin.to_string(),
                api_key.to_string(),
                request.id.clone(),
                Duration::from_secs(ttl_secs as u64),
            );
        }
        Ok(resp) => {
            warn!(status = %resp.status(), "Telegram notify rejected");
        }
        Err(e) => {
            warn!(error = %e, "Telegram notify request failed");
        }
    }
}

fn req_ref(r: &ApprovalRequest) -> &ApprovalRequest {
    r
}

pub fn spawn_telegram_bridge(ctx: AppContext, preferred_workspace: Option<PathBuf>) {
    tokio::spawn(async move {
        let (origin, api_key, daemon_id, daemon_name, target_ws) = {
            let cfg = ctx.config.read().await;
            if cfg.provider == ProviderPreset::Custom || cfg.api_key.trim().is_empty() {
                warn!(
                    "Telegram bridge skipped: requires non-custom provider (apirf/tokion) and non-empty API key"
                );
                return;
            }
            let ws = preferred_workspace
                .filter(|p| cfg.is_path_allowed(p))
                .or_else(|| {
                    if cfg.allowed_roots.len() == 1 {
                        cfg.allowed_roots.first().cloned()
                    } else {
                        None
                    }
                });
            (
                cfg.provider.origin().to_string(),
                cfg.api_key.trim().to_string(),
                cfg.daemon_id.clone(),
                cfg.daemon_name.clone(),
                ws,
            )
        };

        let http = match reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(40))
            .build()
        {
            Ok(c) => c,
            Err(e) => {
                warn!(error = %e, "Telegram bridge HTTP client init failed; disabling bridge");
                return;
            }
        };

        info!(
            origin = %origin,
            task_dispatch = target_ws.is_some(),
            "Opt-in @tokionaibot bridge enabled (summary-only)"
        );

        // Loop 1: forward summary-only approvals & terminal events, recovering gracefully from Lagged.
        let ctx_ev = ctx.clone();
        let http_ev = http.clone();
        let origin_ev = origin.clone();
        let key_ev = api_key.clone();
        let did_ev = daemon_id.clone();
        let dname_ev = daemon_name.clone();
        tokio::spawn(async move {
            let mut rx = ctx_ev.events_tx.subscribe();
            let mut notified_approvals = BoundedSeen::new();
            let notify_url = format!("{origin_ev}/api/v1/code/notify");
            loop {
                match rx.recv().await {
                    Ok(DaemonEvent::ApprovalRequested { request }) => {
                        if notified_approvals.insert(request.id.clone()) {
                            post_approval_summary(
                                &ctx_ev, &http_ev, &origin_ev, &key_ev, &did_ev, &dname_ev,
                                &request,
                            )
                            .await;
                        }
                    }
                    Ok(DaemonEvent::CronRunFinished {
                        job_id,
                        ok,
                        summary,
                        ..
                    }) => {
                        let title = if ok {
                            format!("Cron {job_id}: готово")
                        } else {
                            format!("Cron {job_id}: ошибка")
                        };
                        let body = json!({
                            "kind": "event_summary",
                            "daemon_id": did_ev,
                            "daemon_name": truncate_chars(&dname_ev, 64),
                            "title": truncate_chars(&title, 120),
                            "body": truncate_chars(&summary, 350),
                        });
                        let _ = http_ev
                            .post(&notify_url)
                            .bearer_auth(&key_ev)
                            .json(&body)
                            .send()
                            .await;
                    }
                    Ok(DaemonEvent::SessionStatusChanged {
                        session_id,
                        status: st @ (SessionStatus::Completed | SessionStatus::Failed),
                        reason,
                    }) => {
                        let title = if st == SessionStatus::Completed {
                            format!("Сессия {} завершена", truncate_chars(&session_id, 12))
                        } else {
                            format!(
                                "Сессия {} завершилась с ошибкой",
                                truncate_chars(&session_id, 12)
                            )
                        };
                        let body = json!({
                            "kind": "event_summary",
                            "daemon_id": did_ev,
                            "daemon_name": truncate_chars(&dname_ev, 64),
                            "session_id": session_id,
                            "title": title,
                            "body": truncate_chars(reason.as_deref().unwrap_or(""), 350),
                        });
                        let _ = http_ev
                            .post(&notify_url)
                            .bearer_auth(&key_ev)
                            .json(&body)
                            .send()
                            .await;
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(skipped)) => {
                        warn!(
                            skipped,
                            "Telegram bridge event queue lagged; recovering pending approvals"
                        );
                        for pending in ctx_ev.approvals.list_pending().await {
                            if notified_approvals.insert(pending.id.clone()) {
                                post_approval_summary(
                                    &ctx_ev, &http_ev, &origin_ev, &key_ev, &did_ev, &dname_ev,
                                    &pending,
                                )
                                .await;
                            }
                        }
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });

        // Loop 2: long-poll queued /code and voice tasks ONLY when an unambiguous target workspace is bound.
        let Some(workspace_path) = target_ws else {
            warn!(
                "Telegram task dispatch disabled: multiple allowed_roots configured; pass --workspace <dir> to bind Telegram tasks"
            );
            return;
        };
        let workspace_str = workspace_path.display().to_string();
        let poll_url = format!(
            "{origin}/api/v1/code/tasks/poll?daemon_id={daemon_id}&wait_secs={POLL_WAIT_TASK_SECS}"
        );
        let active_tasks = Arc::new(AtomicUsize::new(0));
        let mut seen_tasks = BoundedSeen::new();
        let mut backoff_secs = 2u64;

        loop {
            let started = Instant::now();
            match http.get(&poll_url).bearer_auth(&api_key).send().await {
                Ok(resp) if resp.status().is_success() => {
                    match resp.json::<TasksPollResp>().await {
                        Ok(data) => {
                            backoff_secs = 2;
                            if data.tasks.is_empty()
                                && started.elapsed() < Duration::from_millis(500)
                            {
                                tokio::time::sleep(Duration::from_millis(1500)).await;
                            }
                            for task in data.tasks {
                                if !task.id.is_empty() && !seen_tasks.insert(task.id.clone()) {
                                    continue;
                                }
                                let prompt = truncate_chars(&task.prompt, MAX_TASK_PROMPT_CHARS);
                                if prompt.is_empty() {
                                    continue;
                                }
                                if active_tasks.load(Ordering::Relaxed) >= MAX_CONCURRENT_TG_TASKS {
                                    warn!("Skipping Telegram task: concurrent task limit reached");
                                    continue;
                                }
                                active_tasks.fetch_add(1, Ordering::Relaxed);
                                let counter = Arc::clone(&active_tasks);
                                let title = truncate_chars(&prompt, 48);
                                let ctx_c = ctx.clone();
                                let ws_c = workspace_str.clone();
                                let src = task.source.clone();
                                tokio::spawn(async move {
                                    info!(source = %src, "Starting session from @tokionaibot task");
                                    if let Err(e) = ctx_c
                                        .create_session(
                                            Some(title),
                                            AgentKind::ClaudeCode,
                                            None,
                                            ws_c,
                                            None,
                                            Some(prompt),
                                            None,
                                        )
                                        .await
                                    {
                                        warn!(error = %e, "Failed to start Telegram task session");
                                    }
                                    counter.fetch_sub(1, Ordering::Relaxed);
                                });
                            }
                        }
                        Err(e) => {
                            warn!(error = %e, retry_secs = backoff_secs, "Telegram task poll invalid JSON");
                            tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                            backoff_secs = (backoff_secs * 2).min(30);
                        }
                    }
                }
                Ok(resp) => {
                    warn!(status = %resp.status(), retry_secs = backoff_secs, "Telegram task poll failed");
                    tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                    backoff_secs = (backoff_secs * 2).min(30);
                }
                Err(e) => {
                    warn!(error = %e, retry_secs = backoff_secs, "Telegram task poll network error");
                    tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                    backoff_secs = (backoff_secs * 2).min(30);
                }
            }
        }
    });
}

fn spawn_approval_poller(
    ctx: AppContext,
    http: reqwest::Client,
    origin: String,
    api_key: String,
    request_id: String,
    max_wait: Duration,
) {
    tokio::spawn(async move {
        let url = format!(
            "{origin}/api/v1/code/approvals/{request_id}?wait_secs={POLL_WAIT_APPROVAL_SECS}"
        );
        let deadline = Instant::now() + max_wait;
        while Instant::now() < deadline {
            if !ctx.approvals.is_pending(&request_id).await {
                return;
            }
            let started = Instant::now();
            match http.get(&url).bearer_auth(&api_key).send().await {
                Ok(resp) if resp.status().is_success() => {
                    if let Ok(p) = resp.json::<ApprovalPollResp>().await {
                        if p.status != "pending" {
                            if let Some((approved, remember)) = parse_strict_decision(&p) {
                                let _ = ctx
                                    .approvals
                                    .resolve(ApprovalDecision {
                                        request_id,
                                        approved,
                                        remember_for_session: remember,
                                        decided_by: "telegram".to_string(),
                                    })
                                    .await;
                            }
                            return;
                        }
                        if started.elapsed() < Duration::from_millis(500) {
                            tokio::time::sleep(Duration::from_millis(1500)).await;
                        }
                    } else {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                }
                Ok(resp) if resp.status().as_u16() == 404 => return,
                _ => {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_disabled_for_byok_and_respects_cli_overrides() {
        let mut cfg = DaemonConfig::generate_default();
        assert!(!should_enable_bridge(&cfg, false, false));

        cfg.api_key = "sk-byok".to_string();
        cfg.provider = ProviderPreset::Custom;
        assert!(!should_enable_bridge(&cfg, true, false)); // BYOK must NEVER leak to Tokion

        cfg.provider = ProviderPreset::Apirf;
        cfg.api_key = "tok_test123".to_string();
        assert!(!should_enable_bridge(&cfg, false, false));
        assert!(should_enable_bridge(&cfg, true, false));

        cfg.telegram_notify = true;
        assert!(should_enable_bridge(&cfg, false, false));
        assert!(!should_enable_bridge(&cfg, false, true)); // --no-telegram-notify wins
    }

    #[test]
    fn strict_decision_rejects_ambiguous_statuses() {
        assert_eq!(
            parse_strict_decision(&ApprovalPollResp {
                status: "approved".into(),
                approved: Some(true),
                remember_for_session: true,
            }),
            Some((true, true))
        );
        assert_eq!(
            parse_strict_decision(&ApprovalPollResp {
                status: "denied".into(),
                approved: Some(false),
                remember_for_session: true,
            }),
            Some((false, false))
        );
        assert_eq!(
            parse_strict_decision(&ApprovalPollResp {
                status: "weird_status".into(),
                approved: Some(true),
                remember_for_session: false,
            }),
            None
        );
        assert_eq!(
            parse_strict_decision(&ApprovalPollResp {
                status: "approved".into(),
                approved: Some(false),
                remember_for_session: false,
            }),
            None
        );
    }

    #[test]
    fn truncate_chars_handles_cyrillic_safely() {
        assert_eq!(truncate_chars("привет мир", 6), "привет…");
        assert_eq!(truncate_chars("  ls -la  ", 20), "ls -la");
    }
}
