//! Persistent global + project agent memory and custom slash command discovery.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MAX_MEMORY_BYTES: usize = 32 * 1024;
const MAX_COMMAND_BYTES: usize = 16 * 1024;
const MAX_COMMANDS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomSlashCommand {
    pub name: String,
    pub description: String,
    pub template: String,
    pub scope: String,
}

fn config_root_dir() -> Result<PathBuf, String> {
    #[cfg(unix)]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.trim().is_empty() {
                return Ok(PathBuf::from(xdg).join("tokion-code"));
            }
        }
        let home = std::env::var("HOME").map_err(|_| "HOME not set".to_string())?;
        Ok(PathBuf::from(home).join(".config").join("tokion-code"))
    }
    #[cfg(windows)]
    {
        let base = std::env::var("APPDATA")
            .or_else(|_| std::env::var("USERPROFILE"))
            .map_err(|_| "APPDATA not set".to_string())?;
        Ok(PathBuf::from(base).join("tokion-code"))
    }
}

pub fn global_memory_path() -> Result<PathBuf, String> {
    Ok(config_root_dir()?.join("memory.md"))
}

pub fn global_commands_dir() -> Result<PathBuf, String> {
    Ok(config_root_dir()?.join("commands"))
}

fn read_regular_file_bounded(path: &Path, max_bytes: usize) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > max_bytes {
        buf.truncate(max_bytes);
        while !buf.is_empty() && std::str::from_utf8(&buf).is_err() {
            buf.pop();
        }
    }
    Some(String::from_utf8_lossy(&buf).trim().to_string())
}

fn ensure_non_symlink_dir(dir: &Path) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() {
            return Err(format!("Refusing symlink directory: {}", dir.display()));
        }
        if !meta.is_dir() {
            return Err(format!("Expected directory at {}", dir.display()));
        }
        return Ok(());
    }
    fs::create_dir_all(dir).map_err(|e| format!("Failed creating {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn atomic_write_private(path: &Path, content: &str, max_bytes: usize) -> Result<(), String> {
    if content.len() > max_bytes {
        return Err(format!(
            "Memory exceeds maximum size ({} > {} bytes)",
            content.len(),
            max_bytes
        ));
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(format!("Refusing symlink file: {}", path.display()));
        }
    }
    let parent = path
        .parent()
        .ok_or_else(|| "Invalid memory path".to_string())?;
    ensure_non_symlink_dir(parent)?;
    let tmp = parent.join(format!(".memory.tmp-{}", Uuid::new_v4().simple()));
    let mut open_opts = fs::OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }
    let mut f = open_opts.open(&tmp).map_err(|e| e.to_string())?;
    if let Err(e) = f.write_all(content.as_bytes()).and_then(|()| f.sync_all()) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    drop(f);
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

static MEMORY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn load_global_memory() -> String {
    let Ok(path) = global_memory_path() else {
        return String::new();
    };
    read_regular_file_bounded(&path, MAX_MEMORY_BYTES).unwrap_or_default()
}

pub fn save_global_memory(content: &str) -> Result<(), String> {
    let path = global_memory_path()?;
    atomic_write_private(&path, content, MAX_MEMORY_BYTES)
}

pub fn append_global_memory(note: &str) -> Result<(), String> {
    let trimmed = note.trim();
    if trimmed.is_empty() {
        return Err("Memory note cannot be empty".into());
    }
    let _guard = MEMORY_LOCK.lock().map_err(|_| "memory lock poisoned")?;
    let date = Utc::now().format("%Y-%m-%d");
    let path = global_memory_path()?;
    let existing = match fs::symlink_metadata(&path) {
        Ok(m) if m.file_type().is_symlink() => return Err("Refusing symlink memory file".into()),
        Ok(_) => fs::read_to_string(&path).map_err(|e| format!("Failed reading memory: {e}"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Failed accessing memory: {e}")),
    };
    let ex_trim = existing.trim();
    let updated = if ex_trim.is_empty() {
        format!("- [{date}] {trimmed}\n")
    } else {
        format!("{ex_trim}\n- [{date}] {trimmed}\n")
    };
    atomic_write_private(&path, &updated, MAX_MEMORY_BYTES)
}

pub fn load_project_memory(workspace: &Path) -> String {
    let Ok(canon_root) = fs::canonicalize(workspace) else {
        return String::new();
    };
    let tokion_dir = canon_root.join(".tokion");
    let Ok(dir_meta) = fs::symlink_metadata(&tokion_dir) else {
        return String::new();
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return String::new();
    }
    let path = tokion_dir.join("memory.md");
    read_regular_file_bounded(&path, MAX_MEMORY_BYTES).unwrap_or_default()
}

pub fn save_project_memory(workspace: &Path, content: &str) -> Result<(), String> {
    let canon_root = fs::canonicalize(workspace).map_err(|e| format!("Invalid workspace: {e}"))?;
    let tokion_dir = canon_root.join(".tokion");
    ensure_non_symlink_dir(&tokion_dir)?;
    let path = tokion_dir.join("memory.md");
    atomic_write_private(&path, content, MAX_MEMORY_BYTES)
}

pub fn append_project_memory(workspace: &Path, note: &str) -> Result<(), String> {
    let trimmed = note.trim();
    if trimmed.is_empty() {
        return Err("Memory note cannot be empty".into());
    }
    let _guard = MEMORY_LOCK.lock().map_err(|_| "memory lock poisoned")?;
    let canon_root = fs::canonicalize(workspace).map_err(|e| format!("Invalid workspace: {e}"))?;
    let tokion_dir = canon_root.join(".tokion");
    ensure_non_symlink_dir(&tokion_dir)?;
    let path = tokion_dir.join("memory.md");
    let existing = match fs::symlink_metadata(&path) {
        Ok(m) if m.file_type().is_symlink() => return Err("Refusing symlink memory file".into()),
        Ok(_) => fs::read_to_string(&path).map_err(|e| format!("Failed reading memory: {e}"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Failed accessing memory: {e}")),
    };
    let date = Utc::now().format("%Y-%m-%d");
    let ex_trim = existing.trim();
    let updated = if ex_trim.is_empty() {
        format!("- [{date}] {trimmed}\n")
    } else {
        format!("{ex_trim}\n- [{date}] {trimmed}\n")
    };
    atomic_write_private(&path, &updated, MAX_MEMORY_BYTES)
}

pub fn format_memory_for_prompt(global: &str, project: &str) -> String {
    let g = global.trim();
    let p = project.trim();
    if g.is_empty() && p.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    if !g.is_empty() {
        out.push_str("## Global Memory\n");
        out.push_str(g);
        out.push('\n');
    }
    if !p.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("## Project Memory\n");
        out.push_str(p);
        out.push('\n');
    }
    out.trim().to_string()
}

fn is_valid_command_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn extract_description_and_body(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    let first_line = trimmed
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("Custom command")
        .trim()
        .trim_start_matches('#')
        .trim();
    let desc: String = first_line.chars().take(100).collect();
    (desc, trimmed.to_string())
}

fn scan_commands_dir(dir: &Path, scope: &str, map: &mut BTreeMap<String, CustomSlashCommand>) {
    let Ok(dir_meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
        .collect();
    files.sort();
    for path in files {
        if map.len() >= MAX_COMMANDS {
            break;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !is_valid_command_name(stem) {
            continue;
        }
        let Some(raw) = read_regular_file_bounded(&path, MAX_COMMAND_BYTES) else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        let (description, template) = extract_description_and_body(&raw);
        map.insert(
            stem.to_ascii_lowercase(),
            CustomSlashCommand {
                name: stem.to_ascii_lowercase(),
                description,
                template,
                scope: scope.to_string(),
            },
        );
    }
}

/// Discovers custom slash commands from global config and workspace `.tokion/commands/*.md`.
/// Project commands override global commands with the same name.
pub fn discover_slash_commands(workspace: &Path) -> Vec<CustomSlashCommand> {
    let mut map = BTreeMap::new();
    if let Ok(global_dir) = global_commands_dir() {
        scan_commands_dir(&global_dir, "global", &mut map);
    }
    if let Ok(canon_ws) = fs::canonicalize(workspace) {
        let tokion_dir = canon_ws.join(".tokion");
        if let Ok(meta) = fs::symlink_metadata(&tokion_dir) {
            if !meta.file_type().is_symlink() && meta.is_dir() {
                scan_commands_dir(&tokion_dir.join("commands"), "project", &mut map);
            }
        }
    }
    map.into_values().collect()
}

pub fn expand_custom_command(cmd: &CustomSlashCommand, args: &str) -> String {
    let max_out = MAX_COMMAND_BYTES * 2;
    let trimmed_args = args.trim();
    if cmd.template.contains("$ARGUMENTS") {
        let count = cmd.template.matches("$ARGUMENTS").count();
        let projected = cmd
            .template
            .len()
            .saturating_add(count.saturating_mul(trimmed_args.len()));
        if projected > max_out {
            // Avoid explosive allocation from templates with many $ARGUMENTS placeholders.
            let mut safe = cmd.template.clone();
            safe.truncate(max_out.min(safe.len()));
            return safe;
        }
        cmd.template.replace("$ARGUMENTS", trimmed_args)
    } else if trimmed_args.is_empty() {
        cmd.template.clone()
    } else {
        let mut out = format!("{}\n\n{trimmed_args}", cmd.template);
        if out.len() > max_out {
            let mut end = max_out;
            while end > 0 && !out.is_char_boundary(end) {
                end -= 1;
            }
            out.truncate(end);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_memory_roundtrip_and_size_limit() {
        let ws = tempfile::tempdir().unwrap();
        assert_eq!(load_project_memory(ws.path()), "");
        append_project_memory(ws.path(), "Prefer Rust for backend").unwrap();
        let loaded = load_project_memory(ws.path());
        assert!(loaded.contains("Prefer Rust for backend"));
        let too_big = "x".repeat(MAX_MEMORY_BYTES + 1);
        assert!(save_project_memory(ws.path(), &too_big).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinked_tokion_dir() {
        let ws = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), ws.path().join(".tokion")).unwrap();
        assert!(save_project_memory(ws.path(), "nope").is_err());
        assert_eq!(load_project_memory(ws.path()), "");
    }

    #[test]
    fn discovers_and_expands_custom_commands() {
        let ws = tempfile::tempdir().unwrap();
        let cmd_dir = ws.path().join(".tokion/commands");
        fs::create_dir_all(&cmd_dir).unwrap();
        fs::write(
            cmd_dir.join("audit.md"),
            "# Security audit\nCheck $ARGUMENTS for vulnerabilities.",
        )
        .unwrap();
        fs::write(cmd_dir.join("bad name.md"), "ignored").unwrap();

        let cmds = discover_slash_commands(ws.path());
        let audit = cmds.iter().find(|c| c.name == "audit").unwrap();
        assert_eq!(audit.scope, "project");
        assert_eq!(audit.description, "Security audit");
        assert_eq!(
            expand_custom_command(audit, "src/auth.rs"),
            "# Security audit\nCheck src/auth.rs for vulnerabilities."
        );
    }
}
