//! Native built-in coding-agent tools (`read`, `write`, `edit`, `ls`, `glob`, `grep`, `bash`, `todo`, `web_fetch`).

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use globset::Glob;
use ignore::WalkBuilder;
use regex::RegexBuilder;
use serde_json::{json, Value};
use similar::TextDiff;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use tokion_code_protocol::{AgentMode, ApprovalPolicy, DaemonEvent, TodoItem};

use crate::approval::{classify_command_risk, ApprovalBroker};
use crate::provider::ToolSpec;
use crate::storage::SessionStore;
use crate::tools::fs_guard::WorkspaceGuard;
use crate::tools::web_fetch::fetch_url_text;

const MAX_READ_BYTES: usize = 64 * 1024;
const MAX_BASH_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_GREP_BYTES: usize = 48 * 1024;
const MAX_RESULTS: usize = 200;

pub fn is_read_only_tool(name: &str) -> bool {
    matches!(name, "read" | "ls" | "glob" | "grep")
}

pub fn builtin_tool_specs(include_subagent: bool) -> Vec<ToolSpec> {
    let mut tools = vec![
        ToolSpec {
            name: "read".into(),
            description: "Read a text file in the workspace with line numbers.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative or workspace-absolute file path" },
                    "offset": { "type": "integer", "description": "1-based starting line number" },
                    "limit": { "type": "integer", "description": "Maximum number of lines to read" }
                },
                "required": ["path"]
            }),
        },
        ToolSpec {
            name: "write".into(),
            description: "Create or overwrite a file in the workspace atomically.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path inside workspace" },
                    "content": { "type": "string", "description": "Full file content" }
                },
                "required": ["path", "content"]
            }),
        },
        ToolSpec {
            name: "edit".into(),
            description: "Replace exact text in a workspace file and return a unified diff.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old_string": { "type": "string", "description": "Exact existing text to replace" },
                    "new_string": { "type": "string", "description": "Replacement text" },
                    "replace_all": { "type": "boolean", "description": "Replace all occurrences instead of requiring unique match" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        },
        ToolSpec {
            name: "ls".into(),
            description: "List directory contents inside the workspace.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory path (defaults to workspace root)" },
                    "max_entries": { "type": "integer", "description": "Max entries to return (default 100)" }
                }
            }),
        },
        ToolSpec {
            name: "glob".into(),
            description: "Find files matching a glob pattern while respecting .gitignore.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Glob pattern such as **/*.rs" },
                    "path": { "type": "string", "description": "Base subdirectory (optional)" }
                },
                "required": ["pattern"]
            }),
        },
        ToolSpec {
            name: "grep".into(),
            description:
                "Search file contents with a regular expression while respecting .gitignore.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regex pattern" },
                    "path": { "type": "string", "description": "Subdirectory or file (optional)" },
                    "include": { "type": "string", "description": "Optional filename glob filter, e.g. *.rs" },
                    "case_insensitive": { "type": "boolean" }
                },
                "required": ["pattern"]
            }),
        },
        ToolSpec {
            name: "bash".into(),
            description:
                "Execute a shell command inside the workspace (subject to approval policy).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Shell command to run" },
                    "timeout_secs": { "type": "integer", "description": "Timeout in seconds (default 120, max 600)" }
                },
                "required": ["command"]
            }),
        },
        ToolSpec {
            name: "todo".into(),
            description: "Replace the current session todo list to track multi-step work.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "content": { "type": "string" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] }
                            },
                            "required": ["id", "content", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        },
        ToolSpec {
            name: "web_fetch".into(),
            description: "Fetch a public HTTP/HTTPS URL and return cleaned text (SSRF-protected)."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string" },
                    "max_chars": { "type": "integer" }
                },
                "required": ["url"]
            }),
        },
        ToolSpec {
            name: "memory".into(),
            description: "Read, append, or replace persistent global or project memory (persists across sessions).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["read", "append", "replace"] },
                    "scope": { "type": "string", "enum": ["project", "global"] },
                    "content": { "type": "string", "description": "Note to append or full markdown content for replace" }
                },
                "required": ["action", "scope"]
            }),
        },
    ];
    if include_subagent {
        tools.push(ToolSpec {
            name: "subagent".into(),
            description: "Spawn a bounded read-only sub-agent to explore or review the codebase."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string" },
                    "role": { "type": "string", "enum": ["explore", "review"] }
                },
                "required": ["prompt"]
            }),
        });
    }
    tools
}

pub fn read_only_tool_specs() -> Vec<ToolSpec> {
    builtin_tool_specs(false)
        .into_iter()
        .filter(|t| is_read_only_tool(&t.name))
        .collect()
}

pub struct ToolContext<'a> {
    pub session_id: &'a str,
    pub guard: &'a WorkspaceGuard,
    pub mode: AgentMode,
    pub policy: ApprovalPolicy,
    pub approvals: &'a ApprovalBroker,
    pub store: &'a SessionStore,
    pub events_tx: &'a tokio::sync::mpsc::Sender<DaemonEvent>,
    pub cancel: &'a CancellationToken,
}

pub async fn gate_approval(
    ctx: &ToolContext<'_>,
    tool_name: &str,
    preview: &str,
) -> Result<(), String> {
    let Ok(Some((req, rx))) = ctx
        .approvals
        .create_pending(ctx.policy, ctx.session_id, tool_name, preview)
        .await
    else {
        return Ok(());
    };
    let _ = ctx
        .events_tx
        .send(DaemonEvent::ApprovalRequested {
            request: req.clone(),
        })
        .await;
    let decision = tokio::select! {
        d = ctx.approvals.wait_for_decision(&req.id, rx) => d,
        _ = ctx.cancel.cancelled() => {
            ctx.approvals.cancel_request(&req.id).await;
            return Err("canceled while waiting for approval".into());
        }
    };
    let _ = ctx
        .events_tx
        .send(DaemonEvent::ApprovalResolved {
            decision: decision.clone(),
        })
        .await;
    if decision.approved {
        Ok(())
    } else {
        Err(format!(
            "tool '{tool_name}' denied ({})",
            decision.decided_by
        ))
    }
}

pub async fn execute_builtin_tool(
    ctx: &ToolContext<'_>,
    name: &str,
    input: &Value,
) -> Result<(String, Option<std::path::PathBuf>), String> {
    match name {
        "read" => {
            let raw = req_str(input, "path")?;
            let path = ctx.guard.resolve_read(raw)?;
            let rel = ctx.guard.display_rel(&path);
            if ctx.policy == ApprovalPolicy::AlwaysAsk || ctx.guard.is_sensitive(&path) {
                gate_approval(ctx, "read", &rel).await?;
            }
            let offset = input
                .get("offset")
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .max(1) as usize;
            let limit = input
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(400)
                .clamp(1, 2000) as usize;
            Ok((read_file_lines(&path, offset, limit)?, None))
        }
        "write" => {
            if ctx.mode != AgentMode::Build {
                return Err(format!(
                    "write is disabled in {:?} mode; switch to /build to modify files",
                    ctx.mode
                ));
            }
            let raw = req_str(input, "path")?;
            let content = req_str(input, "content")?;
            let path = ctx.guard.resolve_write(raw)?;
            let rel = ctx.guard.display_rel(&path);
            if ctx.policy == ApprovalPolicy::AlwaysAsk || ctx.guard.is_sensitive(&path) {
                gate_approval(ctx, "write", &rel).await?;
            }
            let old = std::fs::read_to_string(&path).unwrap_or_default();
            atomic_write(&path, content)?;
            let diff = unified_diff(&rel, &old, content);
            Ok((
                format!("Wrote {rel} ({} bytes)\n{diff}", content.len()),
                Some(path),
            ))
        }
        "edit" => {
            if ctx.mode != AgentMode::Build {
                return Err(format!(
                    "edit is disabled in {:?} mode; switch to /build to modify files",
                    ctx.mode
                ));
            }
            let raw = req_str(input, "path")?;
            let old_str = req_str(input, "old_string")?;
            let new_str = req_str(input, "new_string")?;
            let replace_all = input
                .get("replace_all")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if old_str.is_empty() {
                return Err("old_string cannot be empty".into());
            }
            let path = ctx.guard.resolve_write(raw)?;
            let rel = ctx.guard.display_rel(&path);
            if ctx.policy == ApprovalPolicy::AlwaysAsk || ctx.guard.is_sensitive(&path) {
                gate_approval(ctx, "edit", &rel).await?;
            }
            let old = std::fs::read_to_string(&path)
                .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
            let count = old.matches(old_str).count();
            if count == 0 {
                return Err("old_string not found in file".into());
            }
            if count > 1 && !replace_all {
                return Err(format!(
                    "old_string matched {count} times; provide more context or set replace_all: true"
                ));
            }
            let updated = if replace_all {
                old.replace(old_str, new_str)
            } else {
                old.replacen(old_str, new_str, 1)
            };
            atomic_write(&path, &updated)?;
            let diff = unified_diff(&rel, &old, &updated);
            Ok((
                format!("Edited {rel} ({count} replacement(s))\n{diff}"),
                Some(path),
            ))
        }
        "ls" => {
            let raw = input.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let max_entries = input
                .get("max_entries")
                .and_then(|v| v.as_u64())
                .unwrap_or(100)
                .clamp(1, 500) as usize;
            let dir = ctx.guard.resolve_read(raw)?;
            Ok((list_dir(&dir, max_entries)?, None))
        }
        "glob" => {
            let pattern = req_str(input, "pattern")?;
            let raw_base = input.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let base = ctx.guard.resolve_read(raw_base)?;
            Ok((run_glob(ctx.guard, &base, pattern)?, None))
        }
        "grep" => {
            let pattern = req_str(input, "pattern")?;
            let raw_base = input.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let include = input.get("include").and_then(|v| v.as_str());
            let ci = input
                .get("case_insensitive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let base = ctx.guard.resolve_read(raw_base)?;
            Ok((run_grep(ctx.guard, &base, pattern, include, ci)?, None))
        }
        "bash" => {
            let command = req_str(input, "command")?;
            let timeout_secs = input
                .get("timeout_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(120)
                .clamp(1, 600);
            if ctx.mode != AgentMode::Build {
                let (risk, reason) = classify_command_risk("bash", command);
                if risk > tokion_code_protocol::ApprovalRisk::Low {
                    return Err(format!(
                        "bash command blocked in {:?} mode ({reason}); switch to /build",
                        ctx.mode
                    ));
                }
            }
            gate_approval(ctx, "bash", command).await?;
            Ok((
                run_bash(
                    ctx.guard.root(),
                    command,
                    Duration::from_secs(timeout_secs),
                    ctx.cancel,
                )
                .await?,
                None,
            ))
        }
        "todo" => {
            let raw_todos = input
                .get("todos")
                .cloned()
                .ok_or_else(|| "missing todos array".to_string())?;
            let todos: Vec<TodoItem> =
                serde_json::from_value(raw_todos).map_err(|e| format!("invalid todos: {e}"))?;
            ctx.store.save_todos(ctx.session_id, &todos)?;
            let _ = ctx
                .events_tx
                .send(DaemonEvent::TodoUpdated {
                    session_id: ctx.session_id.to_string(),
                    todos: todos.clone(),
                })
                .await;
            Ok((format!("Updated {} todo item(s)", todos.len()), None))
        }
        "web_fetch" => {
            let url = req_str(input, "url")?;
            let max_chars = input
                .get("max_chars")
                .and_then(|v| v.as_u64())
                .unwrap_or(12_000) as usize;
            gate_approval(ctx, "web_fetch", url).await?;
            Ok((fetch_url_text(url, max_chars).await?, None))
        }
        "memory" => {
            let action = req_str(input, "action")?;
            let scope = req_str(input, "scope")?;
            if !matches!(scope, "project" | "global") {
                return Err("memory scope must be 'project' or 'global'".into());
            }
            match action {
                "read" => {
                    if ctx.policy == ApprovalPolicy::AlwaysAsk {
                        gate_approval(ctx, "memory:read", &format!("read {scope} memory")).await?;
                    }
                    let txt = if scope == "global" {
                        crate::memory::load_global_memory()
                    } else {
                        crate::memory::load_project_memory(ctx.guard.root())
                    };
                    if txt.is_empty() {
                        Ok((format!("({scope} memory is empty)"), None))
                    } else {
                        Ok((txt, None))
                    }
                }
                "append" => {
                    if ctx.mode != AgentMode::Build {
                        return Err(format!(
                            "memory append is disabled in {:?} mode; switch to /build to modify memory",
                            ctx.mode
                        ));
                    }
                    let content = req_str(input, "content")?;
                    if ctx.policy == ApprovalPolicy::AlwaysAsk || scope == "global" {
                        gate_approval(
                            ctx,
                            &format!("memory:append:{scope}"),
                            &format!("append {scope}: {content}"),
                        )
                        .await?;
                    }
                    if scope == "global" {
                        crate::memory::append_global_memory(content)?;
                    } else {
                        crate::memory::append_project_memory(ctx.guard.root(), content)?;
                    }
                    Ok((format!("Saved note to {scope} memory."), None))
                }
                "replace" => {
                    if ctx.mode != AgentMode::Build {
                        return Err(format!(
                            "memory replace is disabled in {:?} mode; switch to /build to modify memory",
                            ctx.mode
                        ));
                    }
                    let content = req_str(input, "content")?;
                    gate_approval(
                        ctx,
                        &format!("memory:replace:{scope}"),
                        &format!("replace {scope} memory ({} bytes)", content.len()),
                    )
                    .await?;
                    if scope == "global" {
                        crate::memory::save_global_memory(content)?;
                    } else {
                        crate::memory::save_project_memory(ctx.guard.root(), content)?;
                    }
                    Ok((format!("Updated {scope} memory."), None))
                }
                other => Err(format!("unknown memory action: {other}")),
            }
        }
        other => Err(format!("unknown built-in tool: {other}")),
    }
}

fn req_str<'a>(val: &'a Value, key: &str) -> Result<&'a str, String> {
    val.get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("missing string argument '{key}'"))
}

fn read_file_lines(path: &Path, offset: usize, limit: usize) -> Result<String, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let probe = &bytes[..bytes.len().min(8192)];
    if probe.contains(&0) {
        return Err("file appears to be binary".into());
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut out = String::new();
    let total = text.lines().count();
    for (idx, line) in text
        .lines()
        .enumerate()
        .skip(offset.saturating_sub(1))
        .take(limit)
    {
        let formatted = format!("{:>5}\t{line}\n", idx + 1);
        if out.len() + formatted.len() > MAX_READ_BYTES {
            out.push_str("…[output truncated at 64 KiB]\n");
            break;
        }
        out.push_str(&formatted);
    }
    if out.is_empty() && total == 0 {
        return Ok("(empty file)".into());
    }
    Ok(format!("({total} total lines)\n{out}"))
}

fn atomic_write(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let existing_perms = std::fs::metadata(path).ok().map(|m| m.permissions());
    let tmp = path.with_file_name(format!(
        ".{}.tokion-tmp-{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::write(&tmp, content.as_bytes()).map_err(|e| e.to_string())?;
    if let Some(perms) = existing_perms {
        let _ = std::fs::set_permissions(&tmp, perms);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

fn unified_diff(rel_path: &str, old: &str, new: &str) -> String {
    let diff = TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{rel_path}"), &format!("b/{rel_path}"))
        .to_string();
    if diff.chars().count() <= 4000 {
        diff
    } else {
        let mut s: String = diff.chars().take(4000).collect();
        s.push_str("\n…[diff truncated]");
        s
    }
}

fn list_dir(dir: &Path, max_entries: usize) -> Result<String, String> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        if matches!(name.as_str(), ".git" | "node_modules" | "target") {
            continue;
        }
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        entries.push((is_dir, name, size));
    }
    entries.sort_by(|a, b| (!a.0).cmp(&(!b.0)).then_with(|| a.1.cmp(&b.1)));
    let mut out = String::new();
    for (is_dir, name, size) in entries.into_iter().take(max_entries) {
        if is_dir {
            out.push_str(&format!("{name}/\n"));
        } else {
            out.push_str(&format!("{name}\t({size} B)\n"));
        }
    }
    if out.is_empty() {
        out.push_str("(empty directory)");
    }
    Ok(out)
}

fn run_glob(guard: &WorkspaceGuard, base: &Path, pattern: &str) -> Result<String, String> {
    let matcher = Glob::new(pattern)
        .map_err(|e| format!("invalid glob pattern: {e}"))?
        .compile_matcher();
    let mut results = Vec::new();
    let walker = WalkBuilder::new(base)
        .hidden(false)
        .follow_links(false)
        .build();
    for dent in walker.flatten() {
        if dent.file_type().map(|ft| ft.is_symlink()).unwrap_or(true) {
            continue;
        }
        let p = dent.path();
        if !p.is_file() {
            continue;
        }
        let Ok(canon) = std::fs::canonicalize(p) else {
            continue;
        };
        if !canon.starts_with(guard.root()) {
            continue;
        }
        let rel = p.strip_prefix(base).unwrap_or(p);
        let ws_rel = guard.display_rel(&canon);
        if matcher.is_match(rel) || matcher.is_match(&ws_rel) {
            results.push(ws_rel);
            if results.len() >= MAX_RESULTS {
                break;
            }
        }
    }
    results.sort();
    if results.is_empty() {
        Ok("No matching files.".into())
    } else {
        Ok(results.join("\n"))
    }
}

fn run_grep(
    guard: &WorkspaceGuard,
    base: &Path,
    pattern: &str,
    include: Option<&str>,
    case_insensitive: bool,
) -> Result<String, String> {
    let re = RegexBuilder::new(pattern)
        .case_insensitive(case_insensitive)
        .build()
        .map_err(|e| format!("invalid regex: {e}"))?;
    let inc = match include.filter(|s| !s.trim().is_empty()) {
        Some(g) => Some(
            Glob::new(g)
                .map_err(|e| format!("invalid include glob: {e}"))?
                .compile_matcher(),
        ),
        None => None,
    };

    let mut out = String::new();
    let mut matches = 0usize;
    let walker = WalkBuilder::new(base)
        .hidden(false)
        .follow_links(false)
        .build();
    for dent in walker.flatten() {
        if dent.file_type().map(|ft| ft.is_symlink()).unwrap_or(true) {
            continue;
        }
        let p = dent.path();
        if !p.is_file() {
            continue;
        }
        let Ok(canon) = std::fs::canonicalize(p) else {
            continue;
        };
        if !canon.starts_with(guard.root()) || guard.is_sensitive(&canon) {
            continue;
        }
        if let Some(ref inc_m) = inc {
            let fname = p.file_name().unwrap_or_default();
            if !inc_m.is_match(fname) && !inc_m.is_match(p) {
                continue;
            }
        }
        let Ok(meta) = std::fs::metadata(&canon) else {
            continue;
        };
        if meta.len() > 2 * 1024 * 1024 {
            continue;
        }
        let Ok(bytes) = std::fs::read(&canon) else {
            continue;
        };
        if bytes[..bytes.len().min(4096)].contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let rel = guard.display_rel(&canon);
        for (idx, line) in text.lines().enumerate() {
            if re.is_match(line) {
                let snippet: String = line.chars().take(240).collect();
                let row = format!("{rel}:{}: {snippet}\n", idx + 1);
                if out.len() + row.len() > MAX_GREP_BYTES {
                    out.push_str("…[grep output truncated]\n");
                    return Ok(out);
                }
                out.push_str(&row);
                matches += 1;
                if matches >= MAX_RESULTS {
                    out.push_str(&format!("…[capped at {MAX_RESULTS} matches]\n"));
                    return Ok(out);
                }
            }
        }
    }
    if out.is_empty() {
        Ok("No matches found.".into())
    } else {
        Ok(out)
    }
}

const SAFE_BASH_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "LANG",
    "LC_ALL",
    "TMPDIR",
    "TEMP",
    "TMP",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "GOPATH",
    "VIRTUAL_ENV",
    "NODE_ENV",
    "SYSTEMROOT",
    "PATHEXT",
    "COMSPEC",
    "APPDATA",
    "LOCALAPPDATA",
    "USERPROFILE",
];

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

fn kill_child_tree(child: &tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        if pid > 0 {
            unsafe {
                let _ = kill(-(pid as i32), 9);
            }
        }
    }
}

async fn run_bash(
    workspace: &Path,
    command: &str,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<String, String> {
    #[cfg(unix)]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        c.process_group(0);
        c
    };
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(command);
        c
    };
    cmd.current_dir(workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env_clear();
    for key in SAFE_BASH_ENV {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn shell: {e}"))?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    let wait_fut = async {
        let (so, se) = tokio::join!(
            read_bounded(&mut stdout, MAX_BASH_OUTPUT_BYTES),
            read_bounded(&mut stderr, MAX_BASH_OUTPUT_BYTES / 2),
        );
        let status = child.wait().await.map_err(|e| e.to_string())?;
        Ok::<_, String>((status, so, se))
    };

    let (status, so, se) = tokio::select! {
        res = tokio::time::timeout(timeout, wait_fut) => {
            match res {
                Ok(inner) => inner?,
                Err(_) => {
                    kill_child_tree(&child);
                    let _ = child.kill().await;
                    return Err(format!("command timed out after {}s", timeout.as_secs()));
                }
            }
        }
        _ = cancel.cancelled() => {
            kill_child_tree(&child);
            let _ = child.kill().await;
            return Err("command canceled".into());
        }
    };

    let code = status.code().unwrap_or(-1);
    let mut out = format!("exit_code: {code}\n");
    if !so.is_empty() {
        out.push_str(&format!("--- stdout ---\n{so}\n"));
    }
    if !se.is_empty() {
        out.push_str(&format!("--- stderr ---\n{se}\n"));
    }
    Ok(out)
}

async fn read_bounded<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut Option<R>,
    cap: usize,
) -> String {
    let Some(r) = reader.as_mut() else {
        return String::new();
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut truncated = false;
    loop {
        match r.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let rem = cap.saturating_sub(buf.len());
                if rem == 0 {
                    // Continue draining pipe to prevent child deadlock on full buffer.
                    truncated = true;
                } else {
                    buf.extend_from_slice(&chunk[..n.min(rem)]);
                    if n > rem {
                        truncated = true;
                    }
                }
            }
        }
    }
    let mut s = String::from_utf8_lossy(&buf).to_string();
    if truncated {
        s.push_str("\n…[truncated]");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn builtin_tools_enforce_boundaries_modes_and_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let guard = WorkspaceGuard::new(tmp.path()).unwrap();
        let store = SessionStore::open_in_memory().unwrap();
        let now = chrono::Utc::now();
        store
            .upsert_session(&tokion_code_protocol::SessionSummary {
                id: "s1".into(),
                title: "t".into(),
                agent: tokion_code_protocol::AgentKind::Native,
                mode: AgentMode::Build,
                model: None,
                workspace: tmp.path().to_string_lossy().into(),
                worktree_slug: None,
                status: tokion_code_protocol::SessionStatus::Idle,
                created_at: now,
                updated_at: now,
                input_tokens: 0,
                output_tokens: 0,
                cached_tokens: 0,
                estimated_cost_usd: 0.0,
            })
            .unwrap();
        let approvals = ApprovalBroker::new(Duration::from_millis(100));
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let cancel = CancellationToken::new();

        // Path traversal rejected
        assert!(guard.resolve_write("../escape.txt").is_err());

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            let secret = outside.path().join("secret.txt");
            std::fs::write(&secret, "top-secret").unwrap();
            let link = tmp.path().join("link.txt");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            assert!(guard.resolve_read("link.txt").is_err());
            assert!(guard.resolve_write("link.txt").is_err());
        }

        let ctx = ToolContext {
            session_id: "s1",
            guard: &guard,
            mode: AgentMode::Build,
            policy: ApprovalPolicy::Safe,
            approvals: &approvals,
            store: &store,
            events_tx: &tx,
            cancel: &cancel,
        };

        let (w_out, _) = execute_builtin_tool(
            &ctx,
            "write",
            &json!({"path": "src/a.rs", "content": "fn main() {\n    println!(\"hi\");\n}\n"}),
        )
        .await
        .unwrap();
        assert!(w_out.contains("Wrote src/a.rs"));

        let (e_out, _) = execute_builtin_tool(
            &ctx,
            "edit",
            &json!({"path": "src/a.rs", "old_string": "hi", "new_string": "world"}),
        )
        .await
        .unwrap();
        assert!(e_out.contains("-    println!(\"hi\");"));
        assert!(e_out.contains("+    println!(\"world\");"));

        let (r_out, _) = execute_builtin_tool(&ctx, "read", &json!({"path": "src/a.rs"}))
            .await
            .unwrap();
        assert!(r_out.contains("world"));

        let (g_out, _) = execute_builtin_tool(&ctx, "glob", &json!({"pattern": "**/*.rs"}))
            .await
            .unwrap();
        assert!(g_out.contains("src/a.rs"));

        let (gr_out, _) = execute_builtin_tool(&ctx, "grep", &json!({"pattern": "world"}))
            .await
            .unwrap();
        assert!(gr_out.contains("src/a.rs:2:"));

        // Plan mode blocks writes
        let plan_ctx = ToolContext {
            mode: AgentMode::Plan,
            ..ctx
        };
        assert!(execute_builtin_tool(
            &plan_ctx,
            "write",
            &json!({"path": "src/b.rs", "content": "x"})
        )
        .await
        .is_err());

        // Bash uses env_clear() allowlist so secrets never leak to child processes.
        std::env::set_var("TOKION_API_KEY", "should-not-leak");
        let exec_ctx = ToolContext {
            mode: AgentMode::Build,
            policy: ApprovalPolicy::AutoApprove,
            ..plan_ctx
        };
        let (b_out, _) = execute_builtin_tool(
            &exec_ctx,
            "bash",
            &json!({"command": "echo VALUE=$TOKION_API_KEY"}),
        )
        .await
        .unwrap();
        assert!(b_out.contains("exit_code: 0"), "bash did not run: {b_out}");
        assert!(b_out.contains("VALUE="));
        assert!(!b_out.contains("should-not-leak"));
    }
}
