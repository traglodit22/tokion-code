//! Session manager: lifecycle, ring-buffer event history, command execution, and cron loop.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{Timelike, Utc};
use tokio::sync::{broadcast, mpsc, Mutex, RwLock};
use tokion_code_protocol::{
    AgentKind, ApprovalDecision, ClientCommand, CronJobSummary, DaemonEvent, PairingUri,
    RelayFrame, SessionStatus, SessionSummary, WorktreeInfo,
};
use uuid::Uuid;

use crate::adapters::{
    claude::spawn_claude, codex::spawn_codex, opencode::spawn_opencode, pty::spawn_pty, AgentEnv,
    AgentHandle, SpawnContext,
};
use crate::approval::ApprovalBroker;
use crate::config::{DaemonConfig, PairedDevice, ProviderPreset};
use crate::scheduler::CronSchedule;
use crate::worktree;

const EVENT_HISTORY_PER_SESSION: usize = 500;

struct ActivePairing {
    code: String,
    expires_at: chrono::DateTime<Utc>,
}

struct SessionEntry {
    summary: SessionSummary,
    handle: Option<AgentHandle>,
    events: VecDeque<DaemonEvent>,
}

#[derive(Clone)]
pub struct AppContext {
    pub config: Arc<RwLock<DaemonConfig>>,
    pub config_path: PathBuf,
    pub approvals: ApprovalBroker,
    pub events_tx: broadcast::Sender<DaemonEvent>,
    sessions: Arc<Mutex<HashMap<String, SessionEntry>>>,
    pairing: Arc<Mutex<Option<ActivePairing>>>,
    http: reqwest::Client,
}

impl AppContext {
    pub fn new(config: DaemonConfig, config_path: PathBuf) -> Self {
        let (events_tx, _) = broadcast::channel(512);
        let ctx = Self {
            config: Arc::new(RwLock::new(config)),
            config_path,
            approvals: ApprovalBroker::default(),
            events_tx,
            sessions: Arc::new(Mutex::new(HashMap::new())),
            pairing: Arc::new(Mutex::new(None)),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .expect("reqwest client"),
        };
        ctx.spawn_cron_loop();
        ctx
    }

    #[allow(dead_code)]
    pub async fn persist_config(&self) -> Result<(), String> {
        let cfg = self.config.read().await.clone();
        cfg.save(&self.config_path).map_err(|e| e.to_string())
    }

    pub async fn emit_event(&self, event: DaemonEvent) {
        let sid_opt = event_session_id(&event).map(String::from);
        if let Some(sid) = sid_opt {
            let mut guard = self.sessions.lock().await;
            if let Some(entry) = guard.get_mut(&sid) {
                match &event {
                    DaemonEvent::SessionStatusChanged { status, .. } => {
                        entry.summary.status = *status;
                        entry.summary.updated_at = Utc::now();
                    }
                    DaemonEvent::UsageUpdated {
                        input_tokens,
                        output_tokens,
                        cached_tokens,
                        cost_usd,
                        ..
                    } => {
                        entry.summary.input_tokens = *input_tokens;
                        entry.summary.output_tokens = *output_tokens;
                        entry.summary.cached_tokens = *cached_tokens;
                        entry.summary.estimated_cost_usd = *cost_usd;
                        entry.summary.updated_at = Utc::now();
                    }
                    _ => {
                        entry.summary.updated_at = Utc::now();
                    }
                }
                if entry.events.len() >= EVENT_HISTORY_PER_SESSION {
                    entry.events.pop_front();
                }
                entry.events.push_back(event.clone());
            }
        }
        let _ = self.events_tx.send(event);
    }

    pub async fn list_sessions(&self) -> Vec<SessionSummary> {
        let guard = self.sessions.lock().await;
        let mut out: Vec<SessionSummary> = guard.values().map(|e| e.summary.clone()).collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
        out
    }

    pub async fn session_events(&self, session_id: &str) -> Vec<DaemonEvent> {
        let guard = self.sessions.lock().await;
        guard
            .get(session_id)
            .map(|e| e.events.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub async fn create_pairing_code(&self, ttl_secs: i64) -> Result<(PairingUri, String), String> {
        use rand::RngCore;
        let mut bytes = [0u8; 9];
        rand::thread_rng().fill_bytes(&mut bytes);
        let code = hex::encode(bytes);
        let expires_at = Utc::now() + chrono::Duration::seconds(ttl_secs.max(30));
        *self.pairing.lock().await = Some(ActivePairing {
            code: code.clone(),
            expires_at,
        });
        let cfg = self.config.read().await;
        let kp = cfg.keypair().map_err(|e| e.to_string())?;
        let uri = PairingUri {
            relay: cfg.effective_relay_url().to_string(),
            daemon_id: cfg.daemon_id.clone(),
            daemon_pk_b64: kp.public_b64(),
            code,
        };
        let uri_str = uri.to_uri();
        Ok((uri, uri_str))
    }

    pub async fn verify_and_consume_pairing(
        &self,
        code: &str,
        client_id: &str,
        client_name: Option<String>,
        client_pk_b64: &str,
    ) -> Result<bool, String> {
        use subtle::ConstantTimeEq;
        let mut pguard = self.pairing.lock().await;
        let Some(ref active) = *pguard else {
            return Ok(false);
        };
        if Utc::now() > active.expires_at {
            *pguard = None;
            return Ok(false);
        }
        let eq = active.code.as_bytes().ct_eq(code.trim().as_bytes());
        if eq.unwrap_u8() != 1 {
            return Ok(false);
        }
        // Save updated config to disk BEFORE mutating in-memory paired_devices or consuming code.
        let mut next_cfg = self.config.read().await.clone();
        next_cfg.paired_devices.retain(|d| d.client_id != client_id);
        next_cfg.paired_devices.push(PairedDevice {
            client_id: client_id.to_string(),
            name: client_name.unwrap_or_else(|| "Remote device".to_string()),
            public_key_b64: client_pk_b64.to_string(),
            paired_at: Utc::now(),
            last_seen_at: Some(Utc::now()),
        });
        next_cfg
            .save(&self.config_path)
            .map_err(|e| e.to_string())?;
        *self.config.write().await = next_cfg;
        *pguard = None;
        Ok(true)
    }

    pub async fn list_devices(&self) -> Vec<PairedDevice> {
        self.config.read().await.paired_devices.clone()
    }

    pub async fn revoke_device(&self, client_id: &str) -> Result<bool, String> {
        let mut cfg = self.config.write().await;
        let before = cfg.paired_devices.len();
        cfg.paired_devices.retain(|d| d.client_id != client_id);
        let removed = cfg.paired_devices.len() < before;
        if removed {
            cfg.save(&self.config_path).map_err(|e| e.to_string())?;
        }
        Ok(removed)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_session(
        &self,
        title: Option<String>,
        agent: AgentKind,
        model: Option<String>,
        workspace: String,
        worktree_slug: Option<String>,
        initial_prompt: Option<String>,
        command: Option<Vec<String>>,
    ) -> Result<SessionSummary, String> {
        let cfg = self.config.read().await.clone();
        let ws_path = PathBuf::from(&workspace);
        if !cfg.is_path_allowed(&ws_path) {
            return Err("workspace path is outside allowed_roots".to_string());
        }
        let target_dir = if let Some(ref slug) = worktree_slug {
            let wt = worktree::create_worktree(&ws_path, &cfg.allowed_roots, slug, None)
                .await
                .map_err(|e| e.to_string())?;
            PathBuf::from(wt.path)
        } else {
            std::fs::canonicalize(&ws_path).map_err(|e| e.to_string())?
        };

        let session_id = Uuid::new_v4().to_string();

        // Gate EVERY PTY session launch (including default interactive shell) via ApprovalBroker.
        if agent == AgentKind::Pty {
            let preview = command
                .as_ref()
                .map(|argv| argv.join(" "))
                .unwrap_or_else(|| "interactive shell".to_string());
            if let Ok(Some((req, rx))) = self
                .approvals
                .create_pending(cfg.approval_policy, &session_id, "bash", &preview)
                .await
            {
                self.emit_event(DaemonEvent::ApprovalRequested {
                    request: req.clone(),
                })
                .await;
                let dec = self.approvals.wait_for_decision(&req.id, rx).await;
                self.emit_event(DaemonEvent::ApprovalResolved {
                    decision: dec.clone(),
                })
                .await;
                if !dec.approved {
                    return Err("PTY session denied by approval policy".to_string());
                }
            }
        }

        let now = Utc::now();
        let agent_env = AgentEnv::from_config(&cfg);
        let eff_model = model.or(agent_env.default_model);
        let summary = SessionSummary {
            id: session_id.clone(),
            title: title
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("{} · {}", agent.as_str(), short_dir(&target_dir))),
            agent,
            model: eff_model.clone(),
            workspace: target_dir.to_string_lossy().to_string(),
            worktree_slug,
            status: SessionStatus::Running,
            created_at: now,
            updated_at: now,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            estimated_cost_usd: 0.0,
        };

        // Register session BEFORE spawning process / event forwarder so fast exits never lose events.
        self.sessions.lock().await.insert(
            session_id.clone(),
            SessionEntry {
                summary: summary.clone(),
                handle: None,
                events: VecDeque::new(),
            },
        );

        let (ev_tx, mut ev_rx) = mpsc::channel::<DaemonEvent>(128);
        let this = self.clone();
        tokio::spawn(async move {
            while let Some(ev) = ev_rx.recv().await {
                this.emit_event(ev).await;
            }
        });

        // Only inject API keys into known coding-agent binaries, not arbitrary shells.
        let inject_keys = match agent {
            AgentKind::ClaudeCode | AgentKind::CodexCli | AgentKind::OpenCode => true,
            AgentKind::Pty => command
                .as_ref()
                .and_then(|argv| argv.first())
                .and_then(|b| Path::new(b).file_name().and_then(|n| n.to_str()))
                .is_some_and(|n| matches!(n, "claude" | "codex" | "opencode" | "aider")),
        };
        let env_vars = if inject_keys {
            agent_env.vars
        } else {
            HashMap::new()
        };

        let spawn_ctx = SpawnContext {
            session_id: session_id.clone(),
            workspace: target_dir,
            model: eff_model,
            initial_prompt,
            command,
            env: env_vars,
            approval_policy: cfg.approval_policy,
            approvals: self.approvals.clone(),
            events_tx: ev_tx,
        };

        let spawn_res = match agent {
            AgentKind::ClaudeCode => spawn_claude(spawn_ctx),
            AgentKind::CodexCli => spawn_codex(spawn_ctx),
            AgentKind::OpenCode => spawn_opencode(spawn_ctx),
            AgentKind::Pty => spawn_pty(spawn_ctx),
        };
        let handle = match spawn_res {
            Ok(h) => h,
            Err(e) => {
                self.sessions.lock().await.remove(&session_id);
                return Err(e);
            }
        };
        if let Some(entry) = self.sessions.lock().await.get_mut(&session_id) {
            entry.handle = Some(handle);
        }
        self.emit_event(DaemonEvent::SessionCreated {
            session: summary.clone(),
        })
        .await;
        Ok(summary)
    }

    pub async fn send_prompt(&self, session_id: &str, text: String) -> Result<(), String> {
        let handle = self
            .sessions
            .lock()
            .await
            .get(session_id)
            .and_then(|e| e.handle.clone())
            .ok_or_else(|| "session not found".to_string())?;
        handle.send_prompt(text).await
    }

    pub async fn send_pty_input(&self, session_id: &str, data: String) -> Result<(), String> {
        let handle = self
            .sessions
            .lock()
            .await
            .get(session_id)
            .and_then(|e| e.handle.clone())
            .ok_or_else(|| "session not found".to_string())?;
        handle.send_pty_input(data).await
    }

    pub async fn resize_pty(&self, session_id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let handle = self
            .sessions
            .lock()
            .await
            .get(session_id)
            .and_then(|e| e.handle.clone())
            .ok_or_else(|| "session not found".to_string())?;
        handle.resize(cols, rows).await
    }

    pub async fn cancel_session(&self, session_id: &str) -> Result<(), String> {
        let handle = self
            .sessions
            .lock()
            .await
            .get(session_id)
            .and_then(|e| e.handle.clone())
            .ok_or_else(|| "session not found".to_string())?;
        handle.cancel().await
    }

    pub async fn resolve_approval(&self, decision: ApprovalDecision) -> bool {
        let ok = self.approvals.resolve(decision.clone()).await;
        if ok {
            self.emit_event(DaemonEvent::ApprovalResolved { decision })
                .await;
        }
        ok
    }

    pub async fn session_diff(&self, session_id: &str) -> Result<(String, String), String> {
        let ws = self
            .sessions
            .lock()
            .await
            .get(session_id)
            .map(|e| PathBuf::from(&e.summary.workspace))
            .ok_or_else(|| "session not found".to_string())?;
        worktree::worktree_diff(&ws)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn list_worktrees(&self, repo_root: &str) -> Result<Vec<WorktreeInfo>, String> {
        let p = Path::new(repo_root);
        let roots = self.config.read().await.allowed_roots.clone();
        worktree::list_worktrees(p, &roots)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn create_worktree(
        &self,
        repo_root: &str,
        slug: &str,
        base_ref: Option<&str>,
    ) -> Result<WorktreeInfo, String> {
        let p = Path::new(repo_root);
        let roots = self.config.read().await.allowed_roots.clone();
        worktree::create_worktree(p, &roots, slug, base_ref)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn remove_worktree(
        &self,
        repo_root: &str,
        slug: &str,
        force: bool,
    ) -> Result<(), String> {
        let p = Path::new(repo_root);
        let roots = self.config.read().await.allowed_roots.clone();
        worktree::remove_worktree(p, &roots, slug, force)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn list_cron_jobs(&self) -> Vec<CronJobSummary> {
        self.config.read().await.cron_jobs.clone()
    }

    pub async fn upsert_cron_job(&self, job: CronJobSummary) -> Result<CronJobSummary, String> {
        CronSchedule::parse(&job.schedule).map_err(|e| e.to_string())?;
        let mut cfg = self.config.write().await;
        if !cfg.is_path_allowed(Path::new(&job.workspace)) {
            return Err("cron workspace outside allowed_roots".into());
        }
        cfg.cron_jobs.retain(|j| j.id != job.id);
        cfg.cron_jobs.push(job.clone());
        cfg.save(&self.config_path).map_err(|e| e.to_string())?;
        Ok(job)
    }

    pub async fn delete_cron_job(&self, job_id: &str) -> Result<bool, String> {
        let mut cfg = self.config.write().await;
        let before = cfg.cron_jobs.len();
        cfg.cron_jobs.retain(|j| j.id != job_id);
        let removed = cfg.cron_jobs.len() < before;
        if removed {
            cfg.save(&self.config_path).map_err(|e| e.to_string())?;
        }
        Ok(removed)
    }

    pub async fn fetch_usage(&self) -> Result<serde_json::Value, String> {
        let cfg = self.config.read().await.clone();
        if cfg.provider == ProviderPreset::Custom {
            return Err("usage endpoint is not available for custom BYOK providers".into());
        }
        if cfg.api_key.trim().is_empty() {
            return Err("API key not configured".into());
        }
        let url = format!("{}/api/v1/key/usage", cfg.provider.origin());
        let resp = self
            .http
            .get(&url)
            .bearer_auth(cfg.api_key.trim())
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("usage endpoint returned HTTP {}", resp.status()));
        }
        resp.json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())
    }

    /// Executes a `ClientCommand` arriving either from local Web/PWA or an E2E relay frame.
    pub async fn execute_command(&self, cmd: ClientCommand) -> Result<Option<RelayFrame>, String> {
        match cmd {
            ClientCommand::CreateSession {
                title,
                agent,
                model,
                workspace,
                worktree_slug,
                initial_prompt,
                command,
            } => {
                let _ = self
                    .create_session(
                        title,
                        agent,
                        model,
                        workspace,
                        worktree_slug,
                        initial_prompt,
                        command,
                    )
                    .await?;
                Ok(None)
            }
            ClientCommand::SendPrompt { session_id, text } => {
                self.send_prompt(&session_id, text).await?;
                Ok(None)
            }
            ClientCommand::SendPtyInput { session_id, data } => {
                self.send_pty_input(&session_id, data).await?;
                Ok(None)
            }
            ClientCommand::ResizePty {
                session_id,
                cols,
                rows,
            } => {
                self.resize_pty(&session_id, cols, rows).await?;
                Ok(None)
            }
            ClientCommand::CancelSession { session_id } => {
                self.cancel_session(&session_id).await?;
                Ok(None)
            }
            ClientCommand::ResolveApproval { decision } => {
                self.resolve_approval(decision).await;
                Ok(None)
            }
            ClientCommand::ListSessions => Ok(Some(RelayFrame::SessionsSnapshot {
                sessions: self.list_sessions().await,
                pending_approvals: self.approvals.list_pending().await,
            })),
            ClientCommand::GetDiff { session_id } => {
                let (status, diff) = self.session_diff(&session_id).await?;
                Ok(Some(RelayFrame::Event {
                    event: DaemonEvent::DiffUpdated {
                        session_id,
                        status,
                        diff,
                    },
                }))
            }
            ClientCommand::CreateWorktree {
                repo_root,
                slug,
                base_ref,
            } => {
                self.create_worktree(&repo_root, &slug, base_ref.as_deref())
                    .await?;
                Ok(None)
            }
            ClientCommand::RemoveWorktree {
                repo_root,
                slug,
                force,
            } => {
                self.remove_worktree(&repo_root, &slug, force).await?;
                Ok(None)
            }
            ClientCommand::UpsertCronJob { job } => {
                self.upsert_cron_job(job).await?;
                Ok(None)
            }
            ClientCommand::DeleteCronJob { job_id } => {
                self.delete_cron_job(&job_id).await?;
                Ok(None)
            }
            ClientCommand::Ping { ts_ms } => Ok(Some(RelayFrame::Pong { ts_ms })),
        }
    }

    fn spawn_cron_loop(&self) {
        let this = self.clone();
        tokio::spawn(async move {
            let mut last_tick_minute: Option<(i32, u32, u32, u32, u32)> = None;
            loop {
                tokio::time::sleep(Duration::from_secs(20)).await;
                let now = Utc::now();
                let key = (
                    now.format("%Y").to_string().parse().unwrap_or(0),
                    now.format("%m").to_string().parse().unwrap_or(0),
                    now.format("%d").to_string().parse().unwrap_or(0),
                    now.hour(),
                    now.minute(),
                );
                if last_tick_minute == Some(key) {
                    continue;
                }
                last_tick_minute = Some(key);

                let jobs = this.list_cron_jobs().await;
                for job in jobs {
                    if !job.enabled {
                        continue;
                    }
                    let Ok(sched) = CronSchedule::parse(&job.schedule) else {
                        continue;
                    };
                    if !sched.matches(now) {
                        continue;
                    }
                    let res = this
                        .create_session(
                            Some(format!("[cron] {}", job.name)),
                            job.agent,
                            job.model.clone(),
                            job.workspace.clone(),
                            None,
                            Some(job.prompt.clone()),
                            None,
                        )
                        .await;
                    let (ok, sid, summary) = match res {
                        Ok(s) => (true, Some(s.id), format!("started {}", job.name)),
                        Err(e) => (false, None, e),
                    };
                    {
                        let mut cfg = this.config.write().await;
                        if let Some(j) = cfg.cron_jobs.iter_mut().find(|x| x.id == job.id) {
                            j.last_run_at = Some(now);
                            j.last_status = Some(if ok { "ok".into() } else { "error".into() });
                        }
                        let _ = cfg.save(&this.config_path);
                    }
                    this.emit_event(DaemonEvent::CronRunFinished {
                        job_id: job.id,
                        session_id: sid,
                        ok,
                        summary,
                    })
                    .await;
                }
            }
        });
    }
}

fn short_dir(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("workspace")
        .to_string()
}

fn event_session_id(ev: &DaemonEvent) -> Option<&str> {
    match ev {
        DaemonEvent::SessionCreated { session } => Some(&session.id),
        DaemonEvent::SessionStatusChanged { session_id, .. }
        | DaemonEvent::TextDelta { session_id, .. }
        | DaemonEvent::ThinkingDelta { session_id, .. }
        | DaemonEvent::ToolCall { session_id, .. }
        | DaemonEvent::ToolResult { session_id, .. }
        | DaemonEvent::PtyOutput { session_id, .. }
        | DaemonEvent::DiffUpdated { session_id, .. }
        | DaemonEvent::UsageUpdated { session_id, .. } => Some(session_id),
        DaemonEvent::ApprovalRequested { request } => Some(&request.session_id),
        DaemonEvent::Error { session_id, .. } => session_id.as_deref(),
        DaemonEvent::ApprovalResolved { .. } | DaemonEvent::CronRunFinished { .. } => None,
    }
}
