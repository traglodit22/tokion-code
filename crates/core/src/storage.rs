//! Persistent SQLite store for Tokion Code sessions, messages, checkpoints, and todos.

use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use tokion_code_protocol::{
    AgentKind, AgentMode, CheckpointInfo, SessionMessage, SessionStatus, SessionSummary, TodoItem,
};
use uuid::Uuid;

#[derive(Clone)]
pub struct SessionStore {
    conn: Arc<Mutex<Connection>>,
}

impl SessionStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let conn = Connection::open(path).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS sessions (
                 id TEXT PRIMARY KEY,
                 title TEXT NOT NULL,
                 agent TEXT NOT NULL,
                 model TEXT,
                 mode TEXT NOT NULL DEFAULT 'build',
                 workspace TEXT NOT NULL,
                 worktree_slug TEXT,
                 status TEXT NOT NULL,
                 input_tokens INTEGER NOT NULL DEFAULT 0,
                 output_tokens INTEGER NOT NULL DEFAULT 0,
                 cached_tokens INTEGER NOT NULL DEFAULT 0,
                 cost_micros INTEGER NOT NULL DEFAULT 0,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS messages (
                 id TEXT PRIMARY KEY,
                 session_id TEXT NOT NULL,
                 seq INTEGER NOT NULL,
                 role TEXT NOT NULL,
                 content_json TEXT NOT NULL,
                 input_tokens INTEGER NOT NULL DEFAULT 0,
                 output_tokens INTEGER NOT NULL DEFAULT 0,
                 cost_micros INTEGER NOT NULL DEFAULT 0,
                 created_at TEXT NOT NULL,
                 FOREIGN KEY(session_id) REFERENCES sessions(id) ON DELETE CASCADE
             );
             CREATE INDEX IF NOT EXISTS idx_messages_session_seq ON messages(session_id, seq);
             CREATE TABLE IF NOT EXISTS checkpoints (
                 id TEXT PRIMARY KEY,
                 session_id TEXT NOT NULL,
                 tree_oid TEXT NOT NULL,
                 label TEXT NOT NULL,
                 created_at TEXT NOT NULL,
                 FOREIGN KEY(session_id) REFERENCES sessions(id) ON DELETE CASCADE
             );
             CREATE INDEX IF NOT EXISTS idx_checkpoints_session ON checkpoints(session_id, created_at DESC);
             CREATE TABLE IF NOT EXISTS todos (
                 session_id TEXT PRIMARY KEY,
                 json TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 FOREIGN KEY(session_id) REFERENCES sessions(id) ON DELETE CASCADE
             );",
        )
        .map_err(|e| e.to_string())
    }

    pub fn upsert_session(&self, s: &SessionSummary) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let cost_micros = usd_to_micros(s.estimated_cost_usd);
        conn.execute(
            "INSERT INTO sessions (
                 id, title, agent, model, mode, workspace, worktree_slug, status,
                 input_tokens, output_tokens, cached_tokens, cost_micros, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(id) DO UPDATE SET
                 title = excluded.title,
                 agent = excluded.agent,
                 model = excluded.model,
                 mode = excluded.mode,
                 workspace = excluded.workspace,
                 worktree_slug = excluded.worktree_slug,
                 status = excluded.status,
                 input_tokens = excluded.input_tokens,
                 output_tokens = excluded.output_tokens,
                 cached_tokens = excluded.cached_tokens,
                 cost_micros = excluded.cost_micros,
                 updated_at = excluded.updated_at",
            params![
                s.id,
                s.title,
                s.agent.as_str(),
                s.model,
                s.mode.as_str(),
                s.workspace,
                s.worktree_slug,
                status_to_str(s.status),
                s.input_tokens as i64,
                s.output_tokens as i64,
                s.cached_tokens as i64,
                cost_micros,
                s.created_at.to_rfc3339(),
                s.updated_at.to_rfc3339(),
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_sessions(&self) -> Result<Vec<SessionSummary>, String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let mut stmt = conn
            .prepare(
                "SELECT id, title, agent, model, mode, workspace, worktree_slug, status,
                        input_tokens, output_tokens, cached_tokens, cost_micros, created_at, updated_at
                 FROM sessions
                 ORDER BY updated_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                let agent_s: String = row.get(2)?;
                let mode_s: String = row.get(4)?;
                let status_s: String = row.get(7)?;
                let cost_micros: i64 = row.get(11)?;
                let created_s: String = row.get(12)?;
                let updated_s: String = row.get(13)?;
                Ok(SessionSummary {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    agent: str_to_agent(&agent_s),
                    model: row.get(3)?,
                    mode: str_to_mode(&mode_s),
                    workspace: row.get(5)?,
                    worktree_slug: row.get(6)?,
                    status: str_to_status(&status_s),
                    input_tokens: row.get::<_, i64>(8)?.max(0) as u64,
                    output_tokens: row.get::<_, i64>(9)?.max(0) as u64,
                    cached_tokens: row.get::<_, i64>(10)?.max(0) as u64,
                    estimated_cost_usd: (cost_micros as f64) / 1_000_000.0,
                    created_at: parse_dt(&created_s),
                    updated_at: parse_dt(&updated_s),
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn append_message(
        &self,
        session_id: &str,
        role: &str,
        content_json: &str,
        input_tokens: u64,
        output_tokens: u64,
        cost_micros: i64,
    ) -> Result<SessionMessage, String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let next_seq: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM messages WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let id = Uuid::new_v4().to_string();
        let now = Utc::now();
        conn.execute(
            "INSERT INTO messages (id, session_id, seq, role, content_json, input_tokens, output_tokens, cost_micros, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                session_id,
                next_seq,
                role,
                content_json,
                input_tokens as i64,
                output_tokens as i64,
                cost_micros,
                now.to_rfc3339(),
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(SessionMessage {
            id,
            session_id: session_id.to_string(),
            role: role.to_string(),
            content_json: content_json.to_string(),
            input_tokens,
            output_tokens,
            cost_micros,
            created_at: now,
        })
    }

    pub fn load_messages(&self, session_id: &str) -> Result<Vec<SessionMessage>, String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let mut stmt = conn
            .prepare(
                "SELECT id, session_id, role, content_json, input_tokens, output_tokens, cost_micros, created_at
                 FROM messages
                 WHERE session_id = ?1
                 ORDER BY seq ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![session_id], |r| {
                let dt_s: String = r.get(7)?;
                Ok(SessionMessage {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    role: r.get(2)?,
                    content_json: r.get(3)?,
                    input_tokens: r.get::<_, i64>(4)?.max(0) as u64,
                    output_tokens: r.get::<_, i64>(5)?.max(0) as u64,
                    cost_micros: r.get(6)?,
                    created_at: parse_dt(&dt_s),
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn clear_messages(&self, session_id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        conn.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            params![session_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Replaces only messages older than the newest `keep_recent` rows with a summary row,
    /// preserving original IDs, timestamps, token counts, and costs of kept messages.
    pub fn compact_before(
        &self,
        session_id: &str,
        keep_recent: usize,
        summary_content_json: &str,
    ) -> Result<usize, String> {
        let mut conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let seqs: Vec<i64> = {
            let mut stmt = tx
                .prepare("SELECT seq FROM messages WHERE session_id = ?1 ORDER BY seq ASC")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![session_id], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        };
        if seqs.len() <= keep_recent {
            return Ok(0);
        }
        let split_idx = seqs.len() - keep_recent;
        let threshold_seq = if keep_recent == 0 {
            seqs.last().copied().unwrap_or(0) + 1
        } else {
            seqs[split_idx]
        };
        let deleted = tx
            .execute(
                "DELETE FROM messages WHERE session_id = ?1 AND seq < ?2",
                params![session_id, threshold_seq],
            )
            .map_err(|e| e.to_string())?;
        let summary_seq = threshold_seq - 1;
        let id = Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        tx.execute(
            "INSERT INTO messages (id, session_id, seq, role, content_json, input_tokens, output_tokens, cost_micros, created_at)
             VALUES (?1, ?2, ?3, 'user', ?4, 0, 0, 0, ?5)",
            params![id, session_id, summary_seq, summary_content_json, now],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(deleted)
    }

    pub fn replace_messages_for_compaction(
        &self,
        session_id: &str,
        messages: &[(String, String)],
    ) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            params![session_id],
        )
        .map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        for (idx, (role, content_json)) in messages.iter().enumerate() {
            let id = Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO messages (id, session_id, seq, role, content_json, input_tokens, output_tokens, cost_micros, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, 0, 0, ?6)",
                params![id, session_id, (idx + 1) as i64, role, content_json, now],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn save_checkpoint(
        &self,
        session_id: &str,
        tree_oid: &str,
        label: &str,
    ) -> Result<CheckpointInfo, String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let cp = CheckpointInfo {
            id: Uuid::new_v4().to_string(),
            session_id: session_id.to_string(),
            tree_oid: tree_oid.to_string(),
            label: label.to_string(),
            created_at: Utc::now(),
        };
        conn.execute(
            "INSERT INTO checkpoints (id, session_id, tree_oid, label, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                cp.id,
                cp.session_id,
                cp.tree_oid,
                cp.label,
                cp.created_at.to_rfc3339()
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(cp)
    }

    pub fn list_checkpoints(&self, session_id: &str) -> Result<Vec<CheckpointInfo>, String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let mut stmt = conn
            .prepare(
                "SELECT id, session_id, tree_oid, label, created_at
                 FROM checkpoints
                 WHERE session_id = ?1
                 ORDER BY created_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![session_id], |r| {
                let dt_s: String = r.get(4)?;
                Ok(CheckpointInfo {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    tree_oid: r.get(2)?,
                    label: r.get(3)?,
                    created_at: parse_dt(&dt_s),
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn get_checkpoint(
        &self,
        session_id: &str,
        checkpoint_id: &str,
    ) -> Result<Option<CheckpointInfo>, String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        conn.query_row(
            "SELECT id, session_id, tree_oid, label, created_at
             FROM checkpoints
             WHERE session_id = ?1 AND id = ?2",
            params![session_id, checkpoint_id],
            |r| {
                let dt_s: String = r.get(4)?;
                Ok(CheckpointInfo {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    tree_oid: r.get(2)?,
                    label: r.get(3)?,
                    created_at: parse_dt(&dt_s),
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn save_todos(&self, session_id: &str, todos: &[TodoItem]) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let json = serde_json::to_string(todos).map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO todos (session_id, json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET json = excluded.json, updated_at = excluded.updated_at",
            params![session_id, json, Utc::now().to_rfc3339()],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_todos(&self, session_id: &str) -> Result<Vec<TodoItem>, String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT json FROM todos WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        match raw {
            Some(j) => serde_json::from_str(&j).map_err(|e| e.to_string()),
            None => Ok(Vec::new()),
        }
    }

    pub fn rename_session(&self, session_id: &str, title: &str) -> Result<bool, String> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err("Session title cannot be empty".into());
        }
        let truncated: String = trimmed.chars().take(120).collect();
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let changed = conn
            .execute(
                "UPDATE sessions SET title = ?1, updated_at = ?2 WHERE id = ?3",
                params![truncated, Utc::now().to_rfc3339(), session_id],
            )
            .map_err(|e| e.to_string())?;
        Ok(changed > 0)
    }

    pub fn delete_session(&self, session_id: &str) -> Result<bool, String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let changed = conn
            .execute("DELETE FROM sessions WHERE id = ?1", params![session_id])
            .map_err(|e| e.to_string())?;
        Ok(changed > 0)
    }

    pub fn delete_message(&self, message_id: &str) -> Result<bool, String> {
        let conn = self.conn.lock().map_err(|_| "sqlite mutex poisoned")?;
        let changed = conn
            .execute("DELETE FROM messages WHERE id = ?1", params![message_id])
            .map_err(|e| e.to_string())?;
        Ok(changed > 0)
    }
}

fn usd_to_micros(usd: f64) -> i64 {
    if !usd.is_finite() || usd <= 0.0 {
        return 0;
    }
    (usd * 1_000_000.0).round() as i64
}

fn status_to_str(s: SessionStatus) -> &'static str {
    match s {
        SessionStatus::Idle => "idle",
        SessionStatus::Running => "running",
        SessionStatus::WaitingApproval => "waiting_approval",
        SessionStatus::Completed => "completed",
        SessionStatus::Failed => "failed",
        SessionStatus::Canceled => "canceled",
    }
}

fn str_to_status(s: &str) -> SessionStatus {
    match s {
        "running" => SessionStatus::Running,
        "waiting_approval" => SessionStatus::WaitingApproval,
        "completed" => SessionStatus::Completed,
        "failed" => SessionStatus::Failed,
        "canceled" => SessionStatus::Canceled,
        _ => SessionStatus::Idle,
    }
}

fn str_to_agent(s: &str) -> AgentKind {
    match s {
        "claude_code" => AgentKind::ClaudeCode,
        "codex_cli" => AgentKind::CodexCli,
        "open_code" => AgentKind::OpenCode,
        "pty" => AgentKind::Pty,
        _ => AgentKind::Native,
    }
}

fn str_to_mode(s: &str) -> AgentMode {
    match s {
        "plan" => AgentMode::Plan,
        "review" => AgentMode::Review,
        _ => AgentMode::Build,
    }
}

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_roundtrip_sessions_messages_checkpoints_and_todos() {
        let store = SessionStore::open_in_memory().unwrap();
        let now = Utc::now();
        let s = SessionSummary {
            id: "s-1".into(),
            title: "Test".into(),
            agent: AgentKind::Native,
            mode: AgentMode::Build,
            model: Some("claude-sonnet-5.5".into()),
            workspace: "/tmp/ws".into(),
            worktree_slug: None,
            status: SessionStatus::Idle,
            created_at: now,
            updated_at: now,
            input_tokens: 100,
            output_tokens: 50,
            cached_tokens: 20,
            estimated_cost_usd: 0.0123,
        };
        store.upsert_session(&s).unwrap();
        let listed = store.list_sessions().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].agent, AgentKind::Native);
        assert_eq!(listed[0].mode, AgentMode::Build);

        store
            .append_message("s-1", "user", r#"[{"type":"text","text":"hi"}]"#, 10, 0, 0)
            .unwrap();
        store
            .append_message(
                "s-1",
                "assistant",
                r#"[{"type":"text","text":"hello"}]"#,
                10,
                5,
                1500,
            )
            .unwrap();
        let msgs = store.load_messages("s-1").unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[1].cost_micros, 1500);

        store
            .replace_messages_for_compaction(
                "s-1",
                &[(
                    "user".into(),
                    r#"[{"type":"text","text":"summary"}]"#.into(),
                )],
            )
            .unwrap();
        assert_eq!(store.load_messages("s-1").unwrap().len(), 1);

        let cp = store
            .save_checkpoint(
                "s-1",
                "0123456789abcdef0123456789abcdef01234567",
                "before edit",
            )
            .unwrap();
        assert_eq!(store.list_checkpoints("s-1").unwrap().len(), 1);
        assert!(store.get_checkpoint("s-1", &cp.id).unwrap().is_some());

        let todos = vec![TodoItem {
            id: "1".into(),
            content: "Write tests".into(),
            status: "in_progress".into(),
        }];
        store.save_todos("s-1", &todos).unwrap();
        assert_eq!(store.load_todos("s-1").unwrap(), todos);

        assert!(store.rename_session("s-1", "  Renamed session  ").unwrap());
        assert_eq!(store.list_sessions().unwrap()[0].title, "Renamed session");
        assert!(store.rename_session("s-1", "   ").is_err());
        assert!(!store.rename_session("missing", "Valid").unwrap());

        assert!(store.delete_session("s-1").unwrap());
        assert!(!store.delete_session("s-1").unwrap());
        assert!(store.list_sessions().unwrap().is_empty());
        assert!(store.load_messages("s-1").unwrap().is_empty());
        assert!(store.list_checkpoints("s-1").unwrap().is_empty());
        assert!(store.load_todos("s-1").unwrap().is_empty());
    }
}
