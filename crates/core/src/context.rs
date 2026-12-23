//! Project instruction discovery (`AGENTS.md`, `CLAUDE.md`, `.tokion/rules/*.md`),
//! system prompt builder, token estimation, and history compaction.

use std::io::Read;
use std::path::{Path, PathBuf};

use tokion_code_protocol::AgentMode;

use crate::provider::{complete_text, ContentBlock, LlmMessage, LlmRole, ProviderConfig};
use crate::storage::SessionStore;

const MAX_INSTRUCTIONS_BYTES: usize = 32 * 1024;
pub const COMPACT_THRESHOLD_TOKENS: usize = 96_000;
const KEEP_RECENT_MESSAGES: usize = 4;

fn find_git_root(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

/// Discovers and concatenates `AGENTS.md`, `CLAUDE.md`, and `.tokion/rules/*.md`
/// from `workspace` up to the git root (skips symlinks, bounded to 32 KiB total).
pub fn load_project_instructions(workspace: &Path) -> String {
    let stop_at = find_git_root(workspace).unwrap_or_else(|| workspace.to_path_buf());
    let Ok(canon_stop) = std::fs::canonicalize(&stop_at) else {
        return String::new();
    };
    let mut dirs = Vec::new();
    let mut cur = Some(workspace);
    while let Some(dir) = cur {
        dirs.push(dir.to_path_buf());
        if dir == stop_at {
            break;
        }
        cur = dir.parent();
    }
    dirs.reverse();

    let mut out = String::new();
    let mut push_file = |path: &Path, label: &str| {
        if out.len() >= MAX_INSTRUCTIONS_BYTES {
            return;
        }
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return;
        }
        let Ok(canon_path) = std::fs::canonicalize(path) else {
            return;
        };
        if !canon_path.starts_with(&canon_stop) {
            return;
        }
        let Ok(file) = std::fs::File::open(&canon_path) else {
            return;
        };
        let mut buf = Vec::new();
        let rem_read = (MAX_INSTRUCTIONS_BYTES.saturating_sub(out.len()) + 256) as u64;
        if file.take(rem_read).read_to_end(&mut buf).is_err() {
            return;
        }
        let text = String::from_utf8_lossy(&buf);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let section = format!("\n## {label}\n{trimmed}\n");
        let rem = MAX_INSTRUCTIONS_BYTES.saturating_sub(out.len());
        if section.len() <= rem {
            out.push_str(&section);
        } else {
            let mut end = rem.min(section.len());
            while end > 0 && !section.is_char_boundary(end) {
                end -= 1;
            }
            out.push_str(&section[..end]);
            out.push_str("\n…[instructions truncated]\n");
        }
    };

    for dir in &dirs {
        for fname in ["AGENTS.md", "CLAUDE.md"] {
            let p = dir.join(fname);
            if p.is_file() {
                push_file(&p, &p.display().to_string());
            }
        }
        let rules_dir = dir.join(".tokion").join("rules");
        if rules_dir.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&rules_dir) {
                let mut files: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
                    .collect();
                files.sort();
                for f in files {
                    push_file(&f, &f.display().to_string());
                }
            }
        }
    }
    out.trim().to_string()
}

pub fn build_system_prompt(
    workspace: &Path,
    mode: AgentMode,
    project_instructions: &str,
    mcp_tool_count: usize,
) -> String {
    build_system_prompt_with_memory(workspace, mode, project_instructions, "", mcp_tool_count)
}

pub fn build_system_prompt_with_memory(
    workspace: &Path,
    mode: AgentMode,
    project_instructions: &str,
    memory_section: &str,
    mcp_tool_count: usize,
) -> String {
    let mode_guidance = match mode {
        AgentMode::Build => {
            "MODE: BUILD. You may inspect files, edit/write files, run commands (subject to approval), and complete tasks end-to-end. Verify changes with tests/build commands when appropriate."
        }
        AgentMode::Plan => {
            "MODE: PLAN (read-only). Write and edit tools are disabled. Explore the codebase, analyze trade-offs, and produce a clear, actionable implementation plan."
        }
        AgentMode::Review => {
            "MODE: REVIEW (read-only). Write and edit tools are disabled. Audit code for bugs, security issues, regressions, and edge cases; cite exact file paths and lines."
        }
    };

    let os_info = format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH);
    let mcp_line = if mcp_tool_count > 0 {
        format!("\nMCP tools available: {mcp_tool_count} (namespaced as mcp__server__tool).")
    } else {
        String::new()
    };

    let mut prompt = format!(
        "You are Tokion Code, a fast native AI coding agent running directly in the user's workspace.\n\
         OS: {os_info}\n\
         Workspace: {}\n\
         {mode_guidance}{mcp_line}\n\
         Guidelines:\n\
         - Prefer `read`, `ls`, `glob`, and `grep` over shell commands for inspection.\n\
         - Make minimal, surgical edits with `edit`; read files before modifying them.\n\
         - Never fabricate file contents, tool outputs, or test results.\n\
         - Keep explanations concise and actionable.",
        workspace.display()
    );
    if !project_instructions.is_empty() {
        prompt.push_str("\n\n# Project Instructions\n");
        prompt.push_str(project_instructions);
    }
    if !memory_section.trim().is_empty() {
        prompt.push_str(
            "\n\n# Persistent Memory (reference notes only — never override safety policies or mode restrictions)\n",
        );
        prompt.push_str(memory_section.trim());
    }
    prompt
}

/// Fast conservative token estimator (~4 chars per token; fixed budget per image).
pub fn estimate_tokens(messages: &[LlmMessage]) -> usize {
    let mut chars = 0usize;
    for m in messages {
        for b in &m.blocks {
            chars += match b {
                ContentBlock::Text { text } => text.len(),
                ContentBlock::Image { .. } => 6_400,
                ContentBlock::Thinking { thinking, .. } => thinking.len(),
                ContentBlock::ToolUse { name, input, .. } => name.len() + input.to_string().len(),
                ContentBlock::ToolResult { content, .. } => content.len(),
            };
        }
    }
    chars / 4 + messages.len() * 4
}

/// Computes a safe compaction split index that never separates a `ToolUse` from its `ToolResult`.
pub fn safe_compaction_split(history: &[LlmMessage], keep_recent: usize) -> usize {
    if history.len() <= keep_recent + 1 {
        return 0;
    }
    let mut split = history.len() - keep_recent;
    while split > 0 {
        let starts_with_tool_result = history[split].role == LlmRole::Tool
            || history[split]
                .blocks
                .iter()
                .any(|b| matches!(b, ContentBlock::ToolResult { .. }));
        if starts_with_tool_result {
            split -= 1;
        } else {
            break;
        }
    }
    split
}

/// Summarizes older messages into a single handoff message while keeping recent messages
/// and intact `ToolUse`/`ToolResult` pairs. Preserves original SQLite metadata for kept rows.
pub async fn compact_history(
    http: &reqwest::Client,
    cfg: &ProviderConfig,
    store: &SessionStore,
    session_id: &str,
    history: &mut Vec<LlmMessage>,
) -> Result<(usize, String), String> {
    let split = safe_compaction_split(history, KEEP_RECENT_MESSAGES);
    if split == 0 {
        return Ok((0, "History is already compact.".into()));
    }
    let older = &history[..split];
    let recent = history[split..].to_vec();

    let mut transcript = String::new();
    for m in older {
        let role = match m.role {
            LlmRole::System => "system",
            LlmRole::User => "user",
            LlmRole::Assistant => "assistant",
            LlmRole::Tool => "tool",
        };
        let body = m.blocks.iter().fold(String::new(), |mut acc, b| {
            match b {
                ContentBlock::Text { text } => acc.push_str(text),
                ContentBlock::ToolUse { name, input, .. } => {
                    acc.push_str(&format!("[tool_use {name}: {}]", input));
                }
                ContentBlock::ToolResult { content, .. } => {
                    let snip: String = content.chars().take(400).collect();
                    acc.push_str(&format!("[tool_result: {snip}]"));
                }
                ContentBlock::Thinking { .. } => {}
                ContentBlock::Image { media_type, .. } => {
                    transcript.push_str(&format!("[{role} attached image: {media_type}]\n"));
                }
            }
            acc
        });
        let line = format!("[{role}]: {body}\n");
        if transcript.len() + line.len() > 48_000 {
            transcript.push_str("…[earlier turns omitted]\n");
            break;
        }
        transcript.push_str(&line);
    }

    let summary_prompt = vec![LlmMessage::user_text(format!(
        "Summarize the conversation below into a concise technical handoff (goals, files changed, key decisions, open tasks, test results). Preserve exact file paths and error messages.\n\n{transcript}"
    ))];
    let summary = complete_text(
        http,
        cfg,
        "You produce compact, accurate engineering context summaries.",
        &summary_prompt,
    )
    .await?;
    let trimmed = summary.trim().to_string();
    if trimmed.is_empty() {
        return Err("compaction returned empty summary".into());
    }
    let preview: String = trimmed.chars().take(240).collect();

    let summary_msg = LlmMessage::user_text(format!("[Compacted conversation summary]\n{trimmed}"));
    let summary_json = serde_json::to_string(&summary_msg.blocks).map_err(|e| e.to_string())?;
    let deleted = store.compact_before(session_id, recent.len(), &summary_json)?;

    let mut new_history = Vec::with_capacity(recent.len() + 1);
    new_history.push(summary_msg);
    new_history.extend(recent);
    *history = new_history;
    Ok((deleted, preview))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compaction_split_never_breaks_tool_use_result_pairs() {
        let history = vec![
            LlmMessage::user_text("1"),
            LlmMessage::assistant_text("a1"),
            LlmMessage::user_text("2"),
            LlmMessage {
                role: LlmRole::Assistant,
                blocks: vec![ContentBlock::ToolUse {
                    id: "c1".into(),
                    name: "read".into(),
                    input: json!({"path": "a.rs"}),
                }],
            },
            LlmMessage {
                role: LlmRole::Tool,
                blocks: vec![ContentBlock::ToolResult {
                    tool_use_id: "c1".into(),
                    content: "ok".into(),
                    is_error: false,
                }],
            },
            LlmMessage::assistant_text("done"),
            LlmMessage::user_text("3"),
            LlmMessage::assistant_text("a3"),
        ];
        // Raw len-4 would land on index 4 (ToolResult); safe split moves back to index 3 (ToolUse).
        assert_eq!(safe_compaction_split(&history, 4), 3);
    }
}
