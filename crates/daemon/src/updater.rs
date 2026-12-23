//! Self-updater for `tokion-code` CLI using GitHub Releases with SHA-256 verification.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use reqwest::redirect::Policy;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const REPO: &str = "traglodit22/tokion-code";
const ALLOWED_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
const MAX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;
const MAX_SHA_BYTES: usize = 4096;

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub html_url: String,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseResponse {
    tag_name: String,
    html_url: String,
    assets: Vec<ReleaseAsset>,
}

pub fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let clean = s
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()
        .unwrap_or("");
    let mut parts = clean.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_semver(latest), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

pub fn current_target_triple() -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("windows", "x86_64") => Ok("x86_64-pc-windows-msvc"),
        (os, arch) => Err(format!("Unsupported platform for self-update: {os}/{arch}")),
    }
}

pub fn validate_github_asset_url(url: &str) -> Result<reqwest::Url, String> {
    let parsed = reqwest::Url::parse(url).map_err(|e| format!("Invalid download URL: {e}"))?;
    if parsed.scheme() != "https" {
        return Err(format!("Refusing non-HTTPS update URL: {url}"));
    }
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    if !ALLOWED_HOSTS.contains(&host.as_str()) {
        return Err(format!("Refusing untrusted update host: {host}"));
    }
    Ok(parsed)
}

pub fn parse_sha256_file(contents: &str) -> Option<String> {
    let token = contents.split_whitespace().next()?;
    let lower = token.to_ascii_lowercase();
    if lower.len() == 64 && lower.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(lower)
    } else {
        None
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn build_http_client() -> Result<reqwest::Client, String> {
    let redirect_policy = Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects while downloading update");
        }
        if let Err(msg) = validate_github_asset_url(attempt.url().as_str()) {
            return attempt.error(msg);
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .user_agent(concat!("tokion-code/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(60))
        .redirect(redirect_policy)
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))
}

pub fn validate_version_tag(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'))
    {
        return Err(format!("Invalid version format: {raw}"));
    }
    let (maj, min, pat) = parse_semver(trimmed)
        .ok_or_else(|| format!("Version must be semver (e.g. 0.3.0 or v0.3.0): {raw}"))?;
    Ok(format!("v{maj}.{min}.{pat}"))
}

pub async fn check_latest_release(
    http: &reqwest::Client,
    version_override: Option<&str>,
) -> Result<ReleaseInfo, String> {
    let expected_tag = match version_override {
        Some(v) if !v.trim().is_empty() => Some(validate_version_tag(v)?),
        _ => None,
    };
    let url = match &expected_tag {
        Some(tag) => format!("https://api.github.com/repos/{REPO}/releases/tags/{tag}"),
        None => format!("https://api.github.com/repos/{REPO}/releases/latest"),
    };
    let resp = http
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header(
            "User-Agent",
            concat!("tokion-code/", env!("CARGO_PKG_VERSION")),
        )
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("Failed to reach GitHub Releases: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub Releases returned HTTP {}", resp.status()));
    }
    let data: GithubReleaseResponse = resp
        .json()
        .await
        .map_err(|e| format!("Invalid GitHub Release response: {e}"))?;
    if let Some(tag) = expected_tag {
        if data.tag_name != tag {
            return Err(format!(
                "Release tag mismatch: expected {tag}, got {}",
                data.tag_name
            ));
        }
    }
    Ok(ReleaseInfo {
        tag_name: data.tag_name,
        html_url: data.html_url,
        assets: data.assets,
    })
}

async fn download_bounded(
    http: &reqwest::Client,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let parsed = validate_github_asset_url(url)?;
    let mut resp = http
        .get(parsed)
        .send()
        .await
        .map_err(|e| format!("Download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Asset download returned HTTP {}", resp.status()));
    }
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            return Err(format!("Asset exceeds size limit ({len} bytes)"));
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Download stream error: {e}"))?
    {
        if buf.len() + chunk.len() > max_bytes {
            return Err("Downloaded asset exceeded maximum allowed size".into());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

#[cfg(unix)]
fn extract_binary(archive_bytes: &[u8], expected_bin: &str) -> Result<Vec<u8>, String> {
    let decoder = flate2::read::GzDecoder::new(std::io::Cursor::new(archive_bytes));
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|e| format!("Invalid tar archive: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("Corrupt tar entry: {e}"))?;
        let path = entry.path().map_err(|e| format!("Invalid tar path: {e}"))?;
        if path.file_name().and_then(|s| s.to_str()) == Some(expected_bin)
            && entry.header().entry_type().is_file()
        {
            let mut out = Vec::new();
            entry
                .by_ref()
                .take((MAX_ARCHIVE_BYTES + 1) as u64)
                .read_to_end(&mut out)
                .map_err(|e| format!("Failed reading binary from archive: {e}"))?;
            if out.is_empty() {
                return Err("Extracted binary is empty".into());
            }
            if out.len() > MAX_ARCHIVE_BYTES {
                return Err("Extracted binary exceeds maximum allowed size".into());
            }
            return Ok(out);
        }
    }
    Err(format!("Binary '{expected_bin}' not found inside archive"))
}

#[cfg(windows)]
fn extract_binary(archive_bytes: &[u8], expected_bin: &str) -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive_bytes))
        .map_err(|e| format!("Invalid zip archive: {e}"))?;
    for i in 0..zip.len() {
        let mut file = zip
            .by_index(i)
            .map_err(|e| format!("Corrupt zip entry: {e}"))?;
        let name = Path::new(file.name()).file_name().and_then(|s| s.to_str());
        if name == Some(expected_bin) && file.is_file() {
            let mut out = Vec::new();
            file.take((MAX_ARCHIVE_BYTES + 1) as u64)
                .read_to_end(&mut out)
                .map_err(|e| format!("Failed reading binary from zip: {e}"))?;
            if out.is_empty() {
                return Err("Extracted binary is empty".into());
            }
            if out.len() > MAX_ARCHIVE_BYTES {
                return Err("Extracted binary exceeds maximum allowed size".into());
            }
            return Ok(out);
        }
    }
    Err(format!("Binary '{expected_bin}' not found inside zip"))
}

fn replace_executable(current_exe: &Path, bin_bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let parent = current_exe
        .parent()
        .ok_or_else(|| "Cannot determine executable parent directory".to_string())?;
    let temp_name = format!(
        ".{}.update-{}.tmp",
        current_exe
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("tokion-code"),
        uuid::Uuid::new_v4()
    );
    let temp_path = parent.join(temp_name);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|e| {
            format!(
                "Failed creating update temp file at {}: {e}",
                temp_path.display()
            )
        })?;
    if let Err(e) = file.write_all(bin_bytes).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("Failed writing update temp file: {e}"));
    }
    drop(file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o755)) {
            let _ = fs::remove_file(&temp_path);
            return Err(format!("Failed setting executable permissions: {e}"));
        }
        if let Err(e) = fs::rename(&temp_path, current_exe) {
            let _ = fs::remove_file(&temp_path);
            return Err(format!(
                "Failed replacing {} ({e}). Try running with write permissions or reinstall via install.sh.",
                current_exe.display()
            ));
        }
    }

    #[cfg(windows)]
    {
        let backup_path: std::path::PathBuf = parent.join(format!(
            "{}.old",
            current_exe
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("tokion-code.exe")
        ));
        let _ = fs::remove_file(&backup_path);
        fs::rename(current_exe, &backup_path).map_err(|e| {
            let _ = fs::remove_file(&temp_path);
            format!("Failed moving current executable aside: {e}")
        })?;
        if let Err(e) = fs::rename(&temp_path, current_exe) {
            let _ = fs::rename(&backup_path, current_exe);
            let _ = fs::remove_file(&temp_path);
            return Err(format!("Failed installing new executable: {e}"));
        }
    }

    Ok(())
}

pub async fn perform_self_update(
    check_only: bool,
    version_override: Option<String>,
) -> Result<(), String> {
    let current_ver = env!("CARGO_PKG_VERSION");
    let http = build_http_client()?;
    let release = check_latest_release(&http, version_override.as_deref()).await?;

    let update_needed = if version_override.is_some() {
        release.tag_name.trim_start_matches('v') != current_ver
    } else {
        is_newer(&release.tag_name, current_ver)
    };

    if !update_needed {
        println!(
            "tokion-code v{current_ver} is already up to date (latest: {}).",
            release.tag_name
        );
        return Ok(());
    }

    println!(
        "Update available: v{current_ver} -> {} ({})",
        release.tag_name, release.html_url
    );
    if check_only {
        println!("Run `tokion-code update` to install it.");
        return Ok(());
    }

    let target = current_target_triple()?;
    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    let bin_name = if cfg!(windows) {
        "tokion-code.exe"
    } else {
        "tokion-code"
    };
    let archive_name = format!("tokion-code-{target}.{ext}");
    let sha_name = format!("{archive_name}.sha256");

    let archive_asset = release
        .assets
        .iter()
        .find(|a| a.name == archive_name)
        .ok_or_else(|| {
            format!(
                "Release {} does not include {archive_name}",
                release.tag_name
            )
        })?;
    let sha_asset = release
        .assets
        .iter()
        .find(|a| a.name == sha_name)
        .ok_or_else(|| format!("Release {} does not include {sha_name}", release.tag_name))?;

    println!("Downloading {archive_name}...");
    let sha_bytes = download_bounded(&http, &sha_asset.browser_download_url, MAX_SHA_BYTES).await?;
    let sha_text = String::from_utf8_lossy(&sha_bytes);
    let expected_sha = parse_sha256_file(&sha_text)
        .ok_or_else(|| format!("Invalid SHA-256 checksum file: {sha_name}"))?;

    let archive_bytes = download_bounded(
        &http,
        &archive_asset.browser_download_url,
        MAX_ARCHIVE_BYTES,
    )
    .await?;
    let actual_sha = sha256_hex(&archive_bytes);
    if actual_sha != expected_sha {
        return Err(format!(
            "SHA-256 mismatch for {archive_name}: expected {expected_sha}, got {actual_sha}"
        ));
    }
    println!("Verified SHA-256 checksum.");

    let bin_bytes = extract_binary(&archive_bytes, bin_name)?;
    let exe_path =
        std::env::current_exe().map_err(|e| format!("Failed resolving current_exe: {e}"))?;
    let exe_canon = fs::canonicalize(&exe_path).unwrap_or(exe_path);
    replace_executable(&exe_canon, &bin_bytes)?;

    println!(
        "Successfully updated tokion-code to {} at {}",
        release.tag_name,
        exe_canon.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison() {
        assert_eq!(parse_semver("v0.3.0"), Some((0, 3, 0)));
        assert_eq!(parse_semver("1.2.3-rc.1"), Some((1, 2, 3)));
        assert_eq!(parse_semver("bad"), None);
        assert!(is_newer("v0.3.0", "0.2.1"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("v0.2.1", "0.2.1"));
        assert!(!is_newer("v0.2.0", "0.2.1"));
    }

    #[test]
    fn validates_github_https_urls_only() {
        assert!(validate_github_asset_url(
            "https://github.com/traglodit22/tokion-code/releases/download/v0.3.0/a.tar.gz"
        )
        .is_ok());
        assert!(
            validate_github_asset_url("https://objects.githubusercontent.com/some/asset").is_ok()
        );
        assert!(validate_github_asset_url(
            "http://github.com/traglodit22/tokion-code/releases/download/v0.3.0/a.tar.gz"
        )
        .is_err());
        assert!(validate_github_asset_url("https://evil.example.com/a.tar.gz").is_err());
    }

    #[test]
    fn parses_and_matches_sha256_checksums() {
        let data = b"tokion-code";
        let digest = sha256_hex(data);
        let line = format!("{digest}  tokion-code-x86_64-unknown-linux-gnu.tar.gz\n");
        assert_eq!(parse_sha256_file(&line).as_deref(), Some(digest.as_str()));
        assert_eq!(parse_sha256_file("not-a-hash  file"), None);
    }

    #[test]
    fn rejects_version_traversal_and_non_semver() {
        assert_eq!(validate_version_tag("0.3.0").unwrap(), "v0.3.0");
        assert_eq!(validate_version_tag("v1.2.3").unwrap(), "v1.2.3");
        assert!(validate_version_tag("../evil/repo/releases/tags/v1.0.0").is_err());
        assert!(validate_version_tag("v1.0.0/extra").is_err());
        assert!(validate_version_tag("latest").is_err());
    }
}
