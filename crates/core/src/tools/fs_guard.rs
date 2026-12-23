//! Strict workspace filesystem boundary enforcement and symlink escape prevention.

use std::path::{Component, Path, PathBuf};

use crate::approval::is_sensitive_path_str;

#[derive(Debug, Clone)]
pub struct WorkspaceGuard {
    root: PathBuf,
}

impl WorkspaceGuard {
    pub fn new(workspace: &Path) -> Result<Self, String> {
        let root = std::fs::canonicalize(workspace)
            .map_err(|e| format!("cannot canonicalize workspace {}: {e}", workspace.display()))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn is_sensitive(&self, path: &Path) -> bool {
        let rel = path.strip_prefix(&self.root).unwrap_or(path);
        is_sensitive_path_str(&rel.to_string_lossy())
    }

    fn normalize_candidate(&self, raw: &str) -> Result<PathBuf, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(self.root.clone());
        }
        if trimmed.contains('\0') {
            return Err("path contains null byte".into());
        }
        let p = Path::new(trimmed);
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.root.join(p)
        };
        // Reject explicit parent-dir escape components before canonicalization.
        for comp in p.components() {
            if matches!(comp, Component::ParentDir) && p.is_absolute() {
                return Err("parent traversal in absolute path is not allowed".into());
            }
        }
        Ok(joined)
    }

    pub fn resolve_read(&self, raw: &str) -> Result<PathBuf, String> {
        let candidate = self.normalize_candidate(raw)?;
        let canon = std::fs::canonicalize(&candidate)
            .map_err(|e| format!("path not accessible ({}): {e}", candidate.display()))?;
        if !canon.starts_with(&self.root) {
            return Err(format!(
                "path '{}' escapes workspace root",
                raw.trim()
            ));
        }
        Ok(canon)
    }

    pub fn resolve_write(&self, raw: &str) -> Result<PathBuf, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("path cannot be empty".into());
        }
        let candidate = self.normalize_candidate(trimmed)?;
        // Reject raw `..` relative escapes even when target doesn't exist yet.
        let mut depth_parts = Vec::new();
        for comp in candidate.components() {
            match comp {
                Component::ParentDir => {
                    if depth_parts.pop().is_none() {
                        return Err("path escapes workspace root".into());
                    }
                }
                Component::CurDir => {}
                other => depth_parts.push(other),
            }
        }
        let normalized: PathBuf = depth_parts.iter().collect();
        if !normalized.starts_with(&self.root) {
            return Err(format!("path '{trimmed}' escapes workspace root"));
        }

        // If target already exists, verify symlink target (if any) stays inside root.
        if let Ok(meta) = std::fs::symlink_metadata(&normalized) {
            if meta.file_type().is_symlink() {
                let canon = std::fs::canonicalize(&normalized)
                    .map_err(|e| format!("cannot resolve symlink: {e}"))?;
                if !canon.starts_with(&self.root) {
                    return Err("refusing to write through symlink outside workspace".into());
                }
                return Ok(canon);
            }
            let canon = std::fs::canonicalize(&normalized)
                .map_err(|e| format!("cannot canonicalize target: {e}"))?;
            if !canon.starts_with(&self.root) {
                return Err("target path escapes workspace root".into());
            }
            return Ok(canon);
        }

        // Walk up to the deepest existing ancestor and verify it resolves inside root.
        let mut ancestor = normalized.parent();
        while let Some(dir) = ancestor {
            if dir.exists() {
                let canon_dir = std::fs::canonicalize(dir)
                    .map_err(|e| format!("cannot canonicalize parent dir: {e}"))?;
                if !canon_dir.starts_with(&self.root) {
                    return Err("parent directory escapes workspace root".into());
                }
                let rel_suffix = normalized
                    .strip_prefix(dir)
                    .map_err(|_| "path prefix mismatch".to_string())?;
                return Ok(canon_dir.join(rel_suffix));
            }
            ancestor = dir.parent();
        }
        Err("could not resolve target parent directory".into())
    }

    pub fn display_rel(&self, abs: &Path) -> String {
        abs.strip_prefix(&self.root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| abs.to_string_lossy().to_string())
    }
}
