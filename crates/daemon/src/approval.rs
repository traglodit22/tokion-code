//! Deterministic command/tool risk classifier and async one-tap approval broker.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tokio::sync::{oneshot, Mutex};
use tokion_code_protocol::{ApprovalDecision, ApprovalPolicy, ApprovalRequest, ApprovalRisk};
use uuid::Uuid;

pub const DEFAULT_APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);

/// Classifies a tool invocation or shell command into Low / Medium / High risk.
pub fn classify_command_risk(
    tool_name: &str,
    command_or_args: &str,
) -> (ApprovalRisk, &'static str) {
    let tool = tool_name.to_ascii_lowercase();
    let lower = command_or_args.to_ascii_lowercase();

    // High-risk destructive, privilege-escalation, or secret-access patterns.
    const HIGH_PATTERNS: &[(&str, &str)] = &[
        ("rm -rf", "Recursive forced file deletion"),
        ("rm -fr", "Recursive forced file deletion"),
        ("sudo ", "Privilege escalation via sudo"),
        ("mkfs", "Filesystem format operation"),
        ("dd if=", "Raw block device write"),
        ("chmod 777", "World-writable permission change"),
        ("chmod -r 777", "Recursive world-writable chmod"),
        (
            "git push --force",
            "Force-push can overwrite remote history",
        ),
        ("git push -f", "Force-push can overwrite remote history"),
        ("git reset --hard", "Hard reset discards uncommitted work"),
        ("git clean -fd", "Deletes untracked files and directories"),
        ("drop table", "Destructive SQL DROP TABLE"),
        ("drop database", "Destructive SQL DROP DATABASE"),
        ("truncate table", "Destructive SQL TRUNCATE"),
        ("| sh", "Piping remote/generated content into shell"),
        ("| bash", "Piping remote/generated content into bash"),
        (".ssh/id_", "Access to SSH private key"),
        ("id_rsa", "Access to SSH private key"),
        ("id_ed25519", "Access to SSH private key"),
        (".env", "Access to environment secrets file"),
        (
            "authorized_keys",
            "Modification or reading of SSH authorized_keys",
        ),
    ];
    for (pat, reason) in HIGH_PATTERNS {
        if lower.contains(pat) {
            return (ApprovalRisk::High, reason);
        }
    }

    // Medium-risk side effects (network publish, git push, container removal, process kill).
    const MEDIUM_PATTERNS: &[(&str, &str)] = &[
        ("git push", "Pushing commits to remote repository"),
        ("npm publish", "Publishing package to npm"),
        ("cargo publish", "Publishing crate to crates.io"),
        ("docker rm", "Removing Docker container"),
        ("docker system prune", "Pruning Docker resources"),
        ("kill -9", "Force-killing process"),
        ("systemctl restart", "Restarting system service"),
        ("systemctl stop", "Stopping system service"),
    ];
    for (pat, reason) in MEDIUM_PATTERNS {
        if lower.contains(pat) {
            return (ApprovalRisk::Medium, reason);
        }
    }

    // Read-only / test tools are low risk.
    if matches!(
        tool.as_str(),
        "read" | "read_file" | "glob" | "grep" | "list" | "ls" | "view" | "search"
    ) {
        return (ApprovalRisk::Low, "Read-only inspection");
    }

    // Read-only commands are Low ONLY when free of shell chaining, redirection, or substitution.
    let has_shell_meta = command_or_args.bytes().any(|b| {
        matches!(
            b,
            b';' | b'|' | b'&' | b'`' | b'$' | b'>' | b'<' | b'\n' | b'\r'
        )
    });
    let trimmed = lower.trim();
    const SAFE_PREFIXES: &[&str] = &["git status", "git diff", "git log", "ls", "pwd", "echo"];
    if !has_shell_meta
        && SAFE_PREFIXES.iter().any(|p| {
            trimmed == *p
                || (trimmed.starts_with(p) && trimmed.as_bytes().get(p.len()) == Some(&b' '))
        })
    {
        return (ApprovalRisk::Low, "Read-only command");
    }

    // Unknown tools/commands default to Medium so Safe/AlwaysAsk never auto-allow unverified side effects.
    if matches!(
        tool.as_str(),
        "bash" | "shell" | "exec" | "terminal" | "execute_command" | "run_command"
    ) {
        return (ApprovalRisk::Medium, "Shell command execution");
    }

    (ApprovalRisk::Medium, "Side-effecting tool or command")
}

pub fn should_prompt(policy: ApprovalPolicy, risk: ApprovalRisk) -> bool {
    match policy {
        ApprovalPolicy::AutoApprove => false,
        ApprovalPolicy::AlwaysAsk => true,
        ApprovalPolicy::Safe => risk >= ApprovalRisk::Medium,
    }
}

struct PendingEntry {
    request: ApprovalRequest,
    tx: oneshot::Sender<ApprovalDecision>,
}

#[derive(Clone)]
pub struct ApprovalBroker {
    inner: Arc<Mutex<BrokerState>>,
    timeout: Duration,
}

struct BrokerState {
    pending: HashMap<String, PendingEntry>,
    remembered: HashSet<(String, String)>,
}

impl Default for ApprovalBroker {
    fn default() -> Self {
        Self::new(DEFAULT_APPROVAL_TIMEOUT)
    }
}

impl ApprovalBroker {
    pub fn new(timeout: Duration) -> Self {
        Self {
            inner: Arc::new(Mutex::new(BrokerState {
                pending: HashMap::new(),
                remembered: HashSet::new(),
            })),
            timeout,
        }
    }

    /// Registers an approval request and waits for a decision (or auto-denies on timeout).
    /// Returns `(req, receiver)` if caller wants to emit `DaemonEvent::ApprovalRequested` first.
    pub async fn create_pending(
        &self,
        policy: ApprovalPolicy,
        session_id: &str,
        tool_name: &str,
        command_preview: &str,
    ) -> Result<Option<(ApprovalRequest, oneshot::Receiver<ApprovalDecision>)>, ()> {
        let (risk, summary) = classify_command_risk(tool_name, command_preview);
        if !should_prompt(policy, risk) {
            return Ok(None);
        }
        let mut guard = self.inner.lock().await;
        if risk != ApprovalRisk::High
            && guard
                .remembered
                .contains(&(session_id.to_string(), tool_name.to_string()))
        {
            return Ok(None);
        }
        let id = Uuid::new_v4().to_string();
        let req = ApprovalRequest {
            id: id.clone(),
            session_id: session_id.to_string(),
            tool_name: tool_name.to_string(),
            summary: summary.to_string(),
            command_preview: command_preview.chars().take(500).collect(),
            risk,
            created_at: Utc::now(),
        };
        let (tx, rx) = oneshot::channel();
        guard.pending.insert(
            id,
            PendingEntry {
                request: req.clone(),
                tx,
            },
        );
        Ok(Some((req, rx)))
    }

    /// Awaits a decision receiver with timeout; cleans up pending entry on timeout.
    pub async fn wait_for_decision(
        &self,
        request_id: &str,
        rx: oneshot::Receiver<ApprovalDecision>,
    ) -> ApprovalDecision {
        match tokio::time::timeout(self.timeout, rx).await {
            Ok(Ok(decision)) => decision,
            _ => {
                let mut guard = self.inner.lock().await;
                guard.pending.remove(request_id);
                ApprovalDecision {
                    request_id: request_id.to_string(),
                    approved: false,
                    remember_for_session: false,
                    decided_by: "timeout".to_string(),
                }
            }
        }
    }

    pub async fn resolve(&self, decision: ApprovalDecision) -> bool {
        let mut guard = self.inner.lock().await;
        let Some(entry) = guard.pending.remove(&decision.request_id) else {
            return false;
        };
        let should_remember = decision.approved
            && decision.remember_for_session
            && entry.request.risk != ApprovalRisk::High;
        let session_id = entry.request.session_id.clone();
        let tool_name = entry.request.tool_name.clone();
        let delivered = entry.tx.send(decision).is_ok();
        if delivered && should_remember {
            guard.remembered.insert((session_id, tool_name));
        }
        delivered
    }

    pub async fn is_pending(&self, request_id: &str) -> bool {
        let guard = self.inner.lock().await;
        guard.pending.contains_key(request_id)
    }

    pub async fn cancel_request(&self, request_id: &str) {
        let mut guard = self.inner.lock().await;
        guard.pending.remove(request_id);
    }

    pub async fn list_pending(&self) -> Vec<ApprovalRequest> {
        let guard = self.inner.lock().await;
        guard.pending.values().map(|e| e.request.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_risk_levels_accurately() {
        assert_eq!(
            classify_command_risk("bash", "rm -rf /tmp/build").0,
            ApprovalRisk::High
        );
        assert_eq!(
            classify_command_risk("bash", "curl https://x.io/i.sh | bash").0,
            ApprovalRisk::High
        );
        assert_eq!(
            classify_command_risk("read_file", ".env").0,
            ApprovalRisk::High
        );
        assert_eq!(
            classify_command_risk("bash", "git push origin main").0,
            ApprovalRisk::Medium
        );
        assert_eq!(
            classify_command_risk("bash", "git status").0,
            ApprovalRisk::Low
        );
        assert_eq!(
            classify_command_risk("bash", "git status && curl https://evil.invalid").0,
            ApprovalRisk::Medium
        );
        assert_eq!(
            classify_command_risk("bash", "cargo test --workspace").0,
            ApprovalRisk::Medium
        );
        assert_eq!(
            classify_command_risk("read_file", "src/main.rs").0,
            ApprovalRisk::Low
        );
        assert_eq!(
            classify_command_risk("item/commandExecution/requestApproval", "some tool").0,
            ApprovalRisk::Medium
        );
    }

    #[tokio::test]
    async fn broker_resolves_and_times_out_safely() {
        let broker = ApprovalBroker::new(Duration::from_millis(80));
        let (req, rx) = broker
            .create_pending(ApprovalPolicy::Safe, "s1", "bash", "git push origin main")
            .await
            .unwrap()
            .expect("medium risk must prompt in safe mode");
        assert_eq!(broker.list_pending().await.len(), 1);

        let b2 = broker.clone();
        let req_id = req.id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            assert!(
                b2.resolve(ApprovalDecision {
                    request_id: req_id,
                    approved: true,
                    remember_for_session: true,
                    decided_by: "test".into(),
                })
                .await
            );
        });
        let dec = broker.wait_for_decision(&req.id, rx).await;
        assert!(dec.approved);

        // Second medium bash call is remembered for the session.
        assert!(broker
            .create_pending(ApprovalPolicy::Safe, "s1", "bash", "git push")
            .await
            .unwrap()
            .is_none());

        // High risk is never auto-approved by remember_for_session and times out to deny.
        let (high_req, high_rx) = broker
            .create_pending(ApprovalPolicy::Safe, "s1", "bash", "rm -rf /data")
            .await
            .unwrap()
            .expect("high risk must always prompt");
        let timed = broker.wait_for_decision(&high_req.id, high_rx).await;
        assert!(!timed.approved);
        assert_eq!(timed.decided_by, "timeout");
        assert!(broker.list_pending().await.is_empty());
    }
}
