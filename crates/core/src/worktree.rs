//! Safe Git worktree manager (zero shell interpolation, strict containment, bounded diff).

use std::path::{Path, PathBuf};
use std::process::Stdio;

use thiserror::Error;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokion_code_protocol::WorktreeInfo;

const WORKTREES_DIR: &str = ".tokion-worktrees";
const MAX_DIFF_BYTES: usize = 512 * 1024;

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("invalid worktree slug '{0}' (allowed: a-zA-Z0-9._-)")]
    InvalidSlug(String),
    #[error("invalid git ref '{0}'")]
    InvalidRef(String),
    #[error("path is outside allowed workspace")]
    PathForbidden,
    #[error("worktree has uncommitted changes; pass force=true to discard")]
    DirtyWorktree,
    #[error("not a git repository: {0}")]
    NotGitRepo(String),
    #[error("git command failed: {0}")]
    GitFailed(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub fn validate_slug(slug: &str) -> Result<(), WorktreeError> {
    if slug.is_empty()
        || slug.len() > 64
        || slug == "."
        || slug == ".."
        || slug.contains("..")
        || slug.starts_with('-')
        || !slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(WorktreeError::InvalidSlug(slug.to_string()));
    }
    Ok(())
}

fn validate_ref(r: &str) -> Result<(), WorktreeError> {
    if r.is_empty()
        || r.len() > 128
        || r.starts_with('-')
        || r.contains("..")
        || !r
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
    {
        return Err(WorktreeError::InvalidRef(r.to_string()));
    }
    Ok(())
}

fn path_within_roots(path: &Path, allowed_roots: &[PathBuf]) -> bool {
    if allowed_roots.is_empty() {
        return false;
    }
    let Ok(canon) = std::fs::canonicalize(path) else {
        return false;
    };
    allowed_roots.iter().any(|root| {
        std::fs::canonicalize(root)
            .map(|r| canon.starts_with(r))
            .unwrap_or(false)
    })
}

async fn run_git(cwd: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(WorktreeError::GitFailed(stderr));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

async fn run_git_bounded_stdout(
    cwd: &Path,
    args: &[&str],
    max_bytes: usize,
) -> Result<String, WorktreeError> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| WorktreeError::GitFailed("stdout unavailable".into()))?;
    let mut limited = stdout.take((max_bytes + 1) as u64);
    let mut buf = Vec::new();
    match tokio::time::timeout(
        std::time::Duration::from_secs(15),
        limited.read_to_end(&mut buf),
    )
    .await
    {
        Ok(res) => {
            res?;
        }
        Err(_) => {
            let _ = child.kill().await;
            return Err(WorktreeError::GitFailed("git diff timed out".into()));
        }
    }
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
        let _ = child.kill().await;
    }
    let status = child.wait().await?;
    if !truncated && !status.success() {
        return Err(WorktreeError::GitFailed(format!(
            "git exited with {status}"
        )));
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        text.push_str("\n... [diff truncated at 512 KiB]\n");
    }
    Ok(text)
}

pub async fn ensure_git_repo(
    repo_root: &Path,
    allowed_roots: &[PathBuf],
) -> Result<PathBuf, WorktreeError> {
    let canon = std::fs::canonicalize(repo_root)
        .map_err(|_| WorktreeError::NotGitRepo(repo_root.display().to_string()))?;
    let top_raw = run_git(&canon, &["rev-parse", "--show-toplevel"]).await?;
    let top = std::fs::canonicalize(top_raw.trim())
        .map_err(|_| WorktreeError::NotGitRepo(top_raw.trim().to_string()))?;
    if !path_within_roots(&top, allowed_roots) {
        return Err(WorktreeError::PathForbidden);
    }
    Ok(top)
}

pub async fn create_worktree(
    repo_root: &Path,
    allowed_roots: &[PathBuf],
    slug: &str,
    base_ref: Option<&str>,
) -> Result<WorktreeInfo, WorktreeError> {
    validate_slug(slug)?;
    let top = ensure_git_repo(repo_root, allowed_roots).await?;
    let wt_base = top.join(WORKTREES_DIR);
    std::fs::create_dir_all(&wt_base)?;
    let canon_base = std::fs::canonicalize(&wt_base)?;
    if !canon_base.starts_with(&top) || !path_within_roots(&canon_base, allowed_roots) {
        return Err(WorktreeError::PathForbidden);
    }
    let target = canon_base.join(slug);
    if target.parent() != Some(canon_base.as_path()) {
        return Err(WorktreeError::PathForbidden);
    }

    let branch = format!("tokion/{slug}");
    let target_str = target.to_string_lossy().to_string();
    if let Some(base) = base_ref.filter(|s| !s.trim().is_empty()) {
        validate_ref(base)?;
        run_git(&top, &["worktree", "add", "-b", &branch, &target_str, base]).await?;
    } else {
        run_git(&top, &["worktree", "add", "-b", &branch, &target_str]).await?;
    }

    let head = run_git(&target, &["rev-parse", "HEAD"])
        .await
        .unwrap_or_default()
        .trim()
        .to_string();
    Ok(WorktreeInfo {
        slug: slug.to_string(),
        path: target_str,
        branch,
        head,
    })
}

pub async fn list_worktrees(
    repo_root: &Path,
    allowed_roots: &[PathBuf],
) -> Result<Vec<WorktreeInfo>, WorktreeError> {
    let top = ensure_git_repo(repo_root, allowed_roots).await?;
    let raw = run_git(&top, &["worktree", "list", "--porcelain"]).await?;
    let wt_base = top.join(WORKTREES_DIR);
    let mut out = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut cur_head = String::new();
    let mut cur_branch = String::new();

    let flush = |p: Option<String>, head: String, branch: String, list: &mut Vec<WorktreeInfo>| {
        let Some(path) = p else { return };
        let path_obj = Path::new(&path);
        let slug = path_obj
            .strip_prefix(&wt_base)
            .ok()
            .and_then(|rel| rel.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                path_obj
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("main")
                    .to_string()
            });
        list.push(WorktreeInfo {
            slug,
            path,
            branch,
            head,
        });
    };

    for line in raw.lines() {
        if line.is_empty() {
            flush(
                cur_path.take(),
                std::mem::take(&mut cur_head),
                std::mem::take(&mut cur_branch),
                &mut out,
            );
        } else if let Some(rest) = line.strip_prefix("worktree ") {
            cur_path = Some(rest.to_string());
        } else if let Some(rest) = line.strip_prefix("HEAD ") {
            cur_head = rest.to_string();
        } else if let Some(rest) = line.strip_prefix("branch ") {
            cur_branch = rest.strip_prefix("refs/heads/").unwrap_or(rest).to_string();
        }
    }
    flush(cur_path, cur_head, cur_branch, &mut out);
    Ok(out)
}

pub async fn worktree_diff(path: &Path) -> Result<(String, String), WorktreeError> {
    let status = run_git(path, &["status", "--porcelain"]).await?;
    let diff = run_git_bounded_stdout(path, &["diff", "--no-color"], MAX_DIFF_BYTES).await?;
    Ok((status, diff))
}

pub async fn remove_worktree(
    repo_root: &Path,
    allowed_roots: &[PathBuf],
    slug: &str,
    force: bool,
) -> Result<(), WorktreeError> {
    validate_slug(slug)?;
    let top = ensure_git_repo(repo_root, allowed_roots).await?;
    let wt_base =
        std::fs::canonicalize(top.join(WORKTREES_DIR)).map_err(|_| WorktreeError::PathForbidden)?;
    if !wt_base.starts_with(&top) || !path_within_roots(&wt_base, allowed_roots) {
        return Err(WorktreeError::PathForbidden);
    }
    let target_raw = wt_base.join(slug);
    let meta = std::fs::symlink_metadata(&target_raw).map_err(|_| WorktreeError::PathForbidden)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(WorktreeError::PathForbidden);
    }
    let target = std::fs::canonicalize(&target_raw).map_err(|_| WorktreeError::PathForbidden)?;
    if target != target_raw
        || target.parent() != Some(wt_base.as_path())
        || !target.starts_with(&wt_base)
    {
        return Err(WorktreeError::PathForbidden);
    }
    if !force {
        let status = run_git(&target, &["status", "--porcelain"]).await?;
        if !status.trim().is_empty() {
            return Err(WorktreeError::DirtyWorktree);
        }
    }
    let target_str = target.to_string_lossy().to_string();
    if force {
        run_git(&top, &["worktree", "remove", "--force", &target_str]).await?;
    } else {
        run_git(&top, &["worktree", "remove", &target_str]).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsafe_slugs() {
        for bad in ["", "../evil", "a/b", "a..b", "-flag", ".", ".."] {
            assert!(validate_slug(bad).is_err(), "expected error for {bad:?}");
        }
        assert!(validate_slug("feat-1_ok.2").is_ok());
    }

    #[tokio::test]
    async fn creates_diffs_guards_dirty_and_removes_real_git_worktree() {
        let tmp =
            std::env::temp_dir().join(format!("tokion_wt_test_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let allowed = vec![tmp.clone()];
        let run = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .arg("-C")
                .arg(&tmp)
                .args(args)
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.email", "test@example.invalid"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(tmp.join("hello.txt"), "hello\n").unwrap();
        run(&["add", "hello.txt"]);
        run(&["commit", "-m", "init"]);

        // Outside allowed_roots must fail.
        assert!(matches!(
            create_worktree(&tmp, &[], "nope", None).await,
            Err(WorktreeError::PathForbidden)
        ));

        let wt = create_worktree(&tmp, &allowed, "task-1", None)
            .await
            .unwrap();
        assert_eq!(wt.slug, "task-1");
        assert_eq!(wt.branch, "tokion/task-1");
        assert!(Path::new(&wt.path).exists());

        std::fs::write(Path::new(&wt.path).join("hello.txt"), "hello world\n").unwrap();
        let (status, diff) = worktree_diff(Path::new(&wt.path)).await.unwrap();
        assert!(status.contains("hello.txt"));
        assert!(diff.contains("+hello world"));

        let list = list_worktrees(&tmp, &allowed).await.unwrap();
        assert!(list.iter().any(|w| w.slug == "task-1"));

        // Non-force removal must refuse dirty worktree.
        assert!(matches!(
            remove_worktree(&tmp, &allowed, "task-1", false).await,
            Err(WorktreeError::DirtyWorktree)
        ));
        assert!(Path::new(&wt.path).exists());

        // Force removal removes it cleanly.
        remove_worktree(&tmp, &allowed, "task-1", true)
            .await
            .unwrap();
        assert!(!Path::new(&wt.path).exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
