//! Non-destructive git tree checkpoints using a temporary `GIT_INDEX_FILE`.
//! Never mutates the user's real `.git/index` or branch HEAD.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use tokio::process::Command;
use tokio::sync::Mutex;
use uuid::Uuid;

static CHECKPOINT_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn checkpoint_lock() -> &'static Mutex<()> {
    CHECKPOINT_LOCK.get_or_init(|| Mutex::new(()))
}

struct TempIndexGuard(PathBuf);

impl Drop for TempIndexGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn temp_index_path() -> TempIndexGuard {
    TempIndexGuard(std::env::temp_dir().join(format!("tokion_idx_{}", Uuid::new_v4().simple())))
}

async fn seed_temp_index(workspace: &Path, dest: &Path) {
    if let Ok(out) = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(["rev-parse", "--git-path", "index"])
        .output()
        .await
    {
        if out.status.success() {
            let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !raw.is_empty() {
                let p = Path::new(&raw);
                let src = if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    workspace.join(p)
                };
                if src.is_file() {
                    let _ = std::fs::copy(&src, dest);
                }
            }
        }
    }
}

async fn is_git_repo(workspace: &Path) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Captures the current workspace state as a git tree OID without touching `.git/index`.
/// Returns `Ok(None)` when `workspace` is not inside a git repository.
pub async fn create_checkpoint(workspace: &Path) -> Result<Option<String>, String> {
    let _guard = checkpoint_lock().lock().await;
    if !is_git_repo(workspace).await {
        return Ok(None);
    }
    let idx = temp_index_path();
    seed_temp_index(workspace, &idx.0).await;

    let add = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .env("GIT_INDEX_FILE", &idx.0)
        .args(["add", "-A"])
        .output()
        .await
        .map_err(|e| format!("git add failed: {e}"))?;
    if !add.status.success() {
        return Err(format!(
            "git add failed: {}",
            String::from_utf8_lossy(&add.stderr).trim()
        ));
    }

    let wt = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .env("GIT_INDEX_FILE", &idx.0)
        .args(["write-tree"])
        .output()
        .await
        .map_err(|e| format!("git write-tree failed: {e}"))?;
    if !wt.status.success() {
        return Err(format!(
            "git write-tree failed: {}",
            String::from_utf8_lossy(&wt.stderr).trim()
        ));
    }
    let oid = String::from_utf8_lossy(&wt.stdout).trim().to_string();
    validate_tree_oid(&oid)?;
    Ok(Some(oid))
}

/// Restores workspace files to `tree_oid` using a temporary `GIT_INDEX_FILE`.
/// Does not touch the user's real `.git/index`.
pub async fn restore_checkpoint(workspace: &Path, tree_oid: &str) -> Result<(), String> {
    let _guard = checkpoint_lock().lock().await;
    validate_tree_oid(tree_oid)?;
    if !is_git_repo(workspace).await {
        return Err("workspace is not a git repository".into());
    }
    let idx = temp_index_path();

    let rt = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .env("GIT_INDEX_FILE", &idx.0)
        .args(["read-tree", tree_oid])
        .output()
        .await
        .map_err(|e| format!("git read-tree failed: {e}"))?;
    if !rt.status.success() {
        return Err(format!(
            "git read-tree failed: {}",
            String::from_utf8_lossy(&rt.stderr).trim()
        ));
    }

    let co = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .env("GIT_INDEX_FILE", &idx.0)
        .args(["checkout-index", "-a", "-f"])
        .output()
        .await
        .map_err(|e| format!("git checkout-index failed: {e}"))?;
    if !co.status.success() {
        return Err(format!(
            "git checkout-index failed: {}",
            String::from_utf8_lossy(&co.stderr).trim()
        ));
    }
    Ok(())
}

pub fn validate_tree_oid(oid: &str) -> Result<(), String> {
    let valid = (40..=64).contains(&oid.len()) && oid.bytes().all(|b| b.is_ascii_hexdigit());
    if valid {
        Ok(())
    } else {
        Err("invalid git tree oid".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn checkpoint_create_and_restore_preserves_git_index() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path();
        assert!(Command::new("git")
            .arg("-C")
            .arg(ws)
            .args(["init", "-q"])
            .status()
            .await
            .unwrap()
            .success());
        let file = ws.join("hello.txt");
        std::fs::write(&file, "v1\n").unwrap();
        assert!(Command::new("git")
            .arg("-C")
            .arg(ws)
            .args(["add", "hello.txt"])
            .status()
            .await
            .unwrap()
            .success());
        let orig_index = std::fs::read(ws.join(".git/index")).unwrap();

        let oid = create_checkpoint(ws).await.unwrap().expect("git oid");
        assert!(validate_tree_oid(&oid).is_ok());

        std::fs::write(&file, "v2-broken\n").unwrap();
        restore_checkpoint(ws, &oid).await.unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "v1\n");
        let after_index = std::fs::read(ws.join(".git/index")).unwrap();
        assert_eq!(orig_index, after_index, ".git/index must not be modified");
    }
}
