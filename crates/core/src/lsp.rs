//! Lightweight optional LSP diagnostics helper.
//! Silently returns `None` if no matching language server binary is installed or if it times out.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

const LSP_TIMEOUT: Duration = Duration::from_millis(1500);

pub fn detect_lsp_servers() -> Vec<(&'static str, Option<PathBuf>)> {
    [
        "rust-analyzer",
        "typescript-language-server",
        "pyright-langserver",
        "gopls",
    ]
    .into_iter()
    .map(|bin| (bin, find_in_path(bin)))
    .collect()
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
        #[cfg(windows)]
        for ext in ["exe", "cmd", "bat"] {
            let c = dir.join(format!("{name}.{ext}"));
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

fn lsp_for_file(path: &Path) -> Option<(&'static str, &'static [&'static str], &'static str)> {
    match path.extension().and_then(|s| s.to_str())? {
        "rs" => Some(("rust-analyzer", &[], "rust")),
        "ts" | "tsx" => Some(("typescript-language-server", &["--stdio"], "typescript")),
        "js" | "jsx" => Some(("typescript-language-server", &["--stdio"], "javascript")),
        "py" => Some(("pyright-langserver", &["--stdio"], "python")),
        "go" => Some(("gopls", &[], "go")),
        _ => None,
    }
}

/// Runs a bounded best-effort LSP diagnostics check on `file_path`.
pub async fn check_file_diagnostics(
    workspace: &Path,
    file_path: &Path,
    enabled: bool,
) -> Option<String> {
    if !enabled {
        return None;
    }
    let (bin, args, lang_id) = lsp_for_file(file_path)?;
    let bin_path = find_in_path(bin)?;

    let res = tokio::time::timeout(
        LSP_TIMEOUT,
        run_lsp_check(&bin_path, args, workspace, file_path, lang_id),
    )
    .await
    .ok()??;
    if res.is_empty() {
        None
    } else {
        Some(res)
    }
}

async fn run_lsp_check(
    bin: &Path,
    args: &[&str],
    workspace: &Path,
    file_path: &Path,
    lang_id: &str,
) -> Option<String> {
    let text = tokio::fs::read_to_string(file_path).await.ok()?;
    let mut child = Command::new(bin)
        .args(args)
        .current_dir(workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let mut stdout = BufReader::new(child.stdout.take()?);

    let root_uri = format!("file://{}", workspace.display());
    let file_uri = format!("file://{}", file_path.display());

    send_lsp(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "rootUri": root_uri,
                "capabilities": {}
            }
        }),
    )
    .await?;
    // Wait for `initialize` response (id=1) before sending `initialized`.
    let mut initialized_ok = false;
    for _ in 0..8 {
        let msg = read_lsp(&mut stdout).await?;
        if msg.get("id").and_then(|v| v.as_u64()) == Some(1) {
            initialized_ok = msg.get("error").is_none();
            break;
        }
    }
    if !initialized_ok {
        let _ = child.kill().await;
        return None;
    }
    send_lsp(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
    )
    .await?;
    send_lsp(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": file_uri,
                    "languageId": lang_id,
                    "version": 1,
                    "text": text
                }
            }
        }),
    )
    .await?;

    let mut formatted = String::new();
    for _ in 0..24 {
        let msg = read_lsp(&mut stdout).await?;
        if msg.get("method").and_then(|v| v.as_str()) == Some("textDocument/publishDiagnostics") {
            let uri = msg
                .pointer("/params/uri")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if uri == file_uri {
                if let Some(diags) = msg
                    .pointer("/params/diagnostics")
                    .and_then(|v| v.as_array())
                {
                    for d in diags.iter().take(10) {
                        let sev = d.get("severity").and_then(|v| v.as_u64()).unwrap_or(1);
                        if sev > 2 {
                            continue;
                        }
                        let line = d
                            .pointer("/range/start/line")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0)
                            + 1;
                        let m = d.get("message").and_then(|v| v.as_str()).unwrap_or("");
                        let tag = if sev == 1 { "error" } else { "warning" };
                        formatted.push_str(&format!("[LSP {tag} line {line}]: {m}\n"));
                    }
                    break;
                }
            }
        }
    }
    let _ = send_lsp(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "shutdown", "params": null }),
    )
    .await;
    let _ = child.kill().await;
    Some(formatted)
}

async fn send_lsp(stdin: &mut tokio::process::ChildStdin, val: &Value) -> Option<()> {
    let body = serde_json::to_vec(val).ok()?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    stdin.write_all(header.as_bytes()).await.ok()?;
    stdin.write_all(&body).await.ok()?;
    stdin.flush().await.ok()
}

async fn read_lsp(stdout: &mut BufReader<tokio::process::ChildStdout>) -> Option<Value> {
    let mut content_len = 0usize;
    let mut line = Vec::new();
    for _ in 0..64 {
        line.clear();
        let mut limited = stdout.take(4096);
        let n = limited.read_until(b'\n', &mut line).await.ok()?;
        if n == 0 {
            return None;
        }
        let trimmed = std::str::from_utf8(&line).ok()?.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
            content_len = rest.trim().parse().ok()?;
        }
    }
    if content_len == 0 || content_len > 2 * 1024 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; content_len];
    stdout.read_exact(&mut buf).await.ok()?;
    serde_json::from_slice(&buf).ok()
}
