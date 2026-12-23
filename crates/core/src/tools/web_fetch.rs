//! SSRF-hardened `web_fetch` tool with DNS IP validation, pinned connections, and manual redirects.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use futures_util::StreamExt;
use regex::Regex;
use reqwest::redirect::Policy;
use reqwest::Url;

const MAX_REDIRECTS: usize = 5;
const MAX_BODY_BYTES: usize = 128 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

pub fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_global_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_global_ipv4(mapped);
            }
            is_global_ipv6(v6)
        }
    }
}

fn is_global_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    // Unspecified, loopback, private (10/8, 172.16/12, 192.168/16), link-local (169.254/16),
    // CGNAT (100.64/10), multicast, broadcast, documentation/benchmark ranges.
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || o[0] == 0
        || (o[0] == 100 && (64..=127).contains(&o[1]))
        || (o[0] == 192 && o[1] == 0 && (o[2] == 0 || o[2] == 2))
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || (o[0] == 198 && o[1] == 51 && o[2] == 100)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        || o[0] >= 240)
}

fn is_global_ipv6(ip: Ipv6Addr) -> bool {
    let segs = ip.segments();
    let is_ula = (segs[0] & 0xfe00) == 0xfc00;
    let is_ll = (segs[0] & 0xffc0) == 0xfe80;
    let is_doc = segs[0] == 0x2001 && segs[1] == 0x0db8;
    !(ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() || is_ula || is_ll || is_doc)
}

pub async fn resolve_and_validate_url(url: &Url) -> Result<(String, SocketAddr), String> {
    let scheme = url.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(format!(
            "unsupported URL scheme '{scheme}'; only http/https allowed"
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| "URL is missing host".to_string())?
        .trim_matches(|c| c == '[' || c == ']')
        .to_string();
    let host_lc = host.to_ascii_lowercase();
    if host_lc == "localhost"
        || host_lc.ends_with(".localhost")
        || host_lc.ends_with(".local")
        || host_lc.ends_with(".internal")
    {
        return Err("blocked local/internal hostname".into());
    }
    let port = url
        .port_or_known_default()
        .ok_or_else(|| "URL missing port".to_string())?;

    // Handle IP literals directly.
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !is_global_ip(ip) {
            return Err(format!("blocked non-global IP address: {ip}"));
        }
        return Ok((host, SocketAddr::new(ip, port)));
    }

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|e| format!("DNS resolution failed for {host}: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("DNS returned no addresses for {host}"));
    }
    for addr in &addrs {
        if !is_global_ip(addr.ip()) {
            return Err(format!(
                "blocked non-global resolved IP {} for {host}",
                addr.ip()
            ));
        }
    }
    Ok((host, addrs[0]))
}

pub async fn fetch_url_text(raw_url: &str, max_chars: usize) -> Result<String, String> {
    let mut current = Url::parse(raw_url.trim()).map_err(|e| format!("invalid URL: {e}"))?;
    let cap_chars = max_chars.clamp(500, 50_000);

    for _hop in 0..=MAX_REDIRECTS {
        let (host, pinned) = resolve_and_validate_url(&current).await?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(FETCH_TIMEOUT)
            .user_agent("TokionCode/0.2")
            .resolve(&host, pinned)
            .build()
            .map_err(|e| e.to_string())?;

        let resp = client
            .get(current.clone())
            .send()
            .await
            .map_err(|e| format!("HTTP fetch failed: {e}"))?;

        if resp.status().is_redirection() {
            let Some(loc) = resp.headers().get(reqwest::header::LOCATION) else {
                return Err("redirect missing Location header".into());
            };
            let loc_str = loc.to_str().map_err(|_| "invalid Location header")?;
            current = current
                .join(loc_str)
                .map_err(|e| format!("invalid redirect URL: {e}"))?;
            continue;
        }

        if !resp.status().is_success() {
            return Err(format!("HTTP {} for {}", resp.status(), current));
        }

        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        let mut stream = resp.bytes_stream();
        let mut body = Vec::new();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|e| format!("body read error: {e}"))?;
            let remaining = MAX_BODY_BYTES.saturating_sub(body.len());
            if remaining == 0 {
                break;
            }
            let take = chunk.len().min(remaining);
            body.extend_from_slice(&chunk[..take]);
            if body.len() >= MAX_BODY_BYTES {
                break;
            }
        }
        let raw_text = String::from_utf8_lossy(&body).to_string();
        let cleaned = if content_type.contains("html") || raw_text.contains("<html") {
            strip_html(&raw_text)
        } else {
            raw_text
        };
        if cleaned.chars().count() <= cap_chars {
            return Ok(cleaned);
        }
        let mut out: String = cleaned.chars().take(cap_chars).collect();
        out.push_str("\n…[truncated]");
        return Ok(out);
    }
    Err(format!("exceeded {MAX_REDIRECTS} redirects"))
}

pub fn strip_html(html: &str) -> String {
    let re_script = Regex::new(r"(?is)<script[^>]*>.*?</script>").unwrap();
    let re_style = Regex::new(r"(?is)<style[^>]*>.*?</style>").unwrap();
    let re_comment = Regex::new(r"(?is)<!--.*?-->").unwrap();
    let re_tag = Regex::new(r"(?is)<[^>]+>").unwrap();
    let re_ws = Regex::new(r"[ \t]{2,}").unwrap();
    let re_nl = Regex::new(r"\n{3,}").unwrap();

    let s = re_script.replace_all(html, " ");
    let s = re_style.replace_all(&s, " ");
    let s = re_comment.replace_all(&s, " ");
    let s = re_tag.replace_all(&s, "\n");
    let s = s
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    let s = re_ws.replace_all(&s, " ");
    let s = re_nl.replace_all(&s, "\n\n");
    s.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_non_global_ips_for_ssrf_protection() {
        assert!(!is_global_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_global_ip("10.0.0.1".parse().unwrap()));
        assert!(!is_global_ip("172.16.5.1".parse().unwrap()));
        assert!(!is_global_ip("192.168.1.1".parse().unwrap()));
        assert!(!is_global_ip("169.254.169.254".parse().unwrap()));
        assert!(!is_global_ip("100.64.0.1".parse().unwrap()));
        assert!(!is_global_ip("::1".parse().unwrap()));
        assert!(!is_global_ip("fc00::1".parse().unwrap()));
        assert!(!is_global_ip("fe80::1".parse().unwrap()));
        assert!(!is_global_ip("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!is_global_ip("::ffff:169.254.169.254".parse().unwrap()));
        assert!(is_global_ip("1.1.1.1".parse().unwrap()));
        assert!(is_global_ip("8.8.8.8".parse().unwrap()));
    }

    #[tokio::test]
    async fn rejects_loopback_and_file_urls() {
        for bad in [
            "http://127.0.0.1:8080/secret",
            "http://localhost/admin",
            "http://169.254.169.254/latest/meta-data/",
            "file:///etc/passwd",
        ] {
            let res = fetch_url_text(bad, 2000).await;
            assert!(res.is_err(), "expected error for {bad}");
        }
    }

    #[test]
    fn strips_html_scripts_and_styles() {
        let html = "<html><head><style>body{color:red}</style></head><body><script>alert(1)</script><h1>Hello</h1><p>World &amp; Rust</p></body></html>";
        let out = strip_html(html);
        assert!(out.contains("Hello"));
        assert!(out.contains("World & Rust"));
        assert!(!out.contains("alert(1)"));
        assert!(!out.contains("color:red"));
    }
}
