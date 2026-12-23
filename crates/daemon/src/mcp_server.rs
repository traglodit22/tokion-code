//! Official Tokion MCP stdio server (`tokion-code mcp-serve`).
//!
//! Exposes Tokion / APIrf ecosystem tools to any MCP-compatible AI agent over newline-delimited
//! JSON-RPC 2.0 on stdin/stdout (logs go strictly to stderr):
//! - `tokion_account_balance` — query live account balance (requires matching API key)
//! - `tokion_security_audit` — free quick scan or paid deep website security audit
//! - `tokion_marketplace_inquiry` — submit a VPS / security audit / White Label lead

use std::io::{self, BufRead, Write};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::redirect::Policy;
use serde_json::{json, Value};

const MAX_RPC_LINE_BYTES: usize = 1024 * 1024;
const MAX_HTTP_RESPONSE_BYTES: usize = 128 * 1024;
const ALLOWED_ORIGINS: &[&str] = &["https://apirf.ru", "https://tokion.io"];

pub fn validate_tokion_origin(raw: &str) -> Result<&'static str, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    match trimmed {
        "https://apirf.ru" => Ok("https://apirf.ru"),
        "https://tokion.io" => Ok("https://tokion.io"),
        _ => Err(format!(
            "Unsupported TOKION_ORIGIN '{raw}'. Allowed: {}",
            ALLOWED_ORIGINS.join(", ")
        )),
    }
}

/// Read a single LF-delimited line without allocating beyond `max_bytes`.
/// Returns `Ok(None)` on EOF, `Ok(Some(bytes))` on valid line, `Err(())` when exceeded (draining to LF).
pub fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<Result<Vec<u8>, ()>>> {
    let mut buf = Vec::new();
    let mut exceeded = false;
    loop {
        let avail = reader.fill_buf()?;
        if avail.is_empty() {
            if buf.is_empty() && !exceeded {
                return Ok(None);
            }
            return Ok(Some(if exceeded { Err(()) } else { Ok(buf) }));
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            if !exceeded {
                if buf.len() + pos > max_bytes {
                    exceeded = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(&avail[..pos]);
                }
            }
            reader.consume(pos + 1);
            return Ok(Some(if exceeded { Err(()) } else { Ok(buf) }));
        } else {
            let chunk_len = avail.len();
            if !exceeded {
                if buf.len() + chunk_len > max_bytes {
                    exceeded = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(avail);
                }
            }
            reader.consume(chunk_len);
        }
    }
}

async fn read_bounded_http_text(resp: reqwest::Response) -> Result<String, String> {
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::with_capacity(8192);
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("Failed reading HTTP body: {e}"))?;
        let rem = MAX_HTTP_RESPONSE_BYTES.saturating_sub(buf.len());
        if rem == 0 {
            break;
        }
        buf.extend_from_slice(&bytes[..bytes.len().min(rem)]);
        if buf.len() >= MAX_HTTP_RESPONSE_BYTES {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buf).to_string())
}

pub fn tools_list_payload() -> Value {
    json!({
        "tools": [
            {
                "name": "tokion_account_balance",
                "description": "Check live APIrf/Tokion account balance (RUB/USD) using the configured API key.",
                "inputSchema": {
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }
            },
            {
                "name": "tokion_security_audit",
                "description": "Run a non-intrusive website security audit (free quick scan or paid deep audit with remediation snippets for Caddy/Nginx).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "url": {
                            "type": "string",
                            "description": "Public domain or http(s) URL to scan (e.g. https://example.com)"
                        },
                        "deep": {
                            "type": "boolean",
                            "description": "If true, runs the paid deep audit (49 RUB, requires API key with balance)."
                        },
                        "lang": {
                            "type": "string",
                            "enum": ["ru", "en"],
                            "description": "Language for check descriptions."
                        }
                    },
                    "required": ["url"],
                    "additionalProperties": false
                }
            },
            {
                "name": "tokion_marketplace_inquiry",
                "description": "Submit a client or supplier inquiry to the Tokion/APIrf Service Marketplace (VPS, security_audit, whitelabel, other).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "role": { "type": "string", "enum": ["client", "provider"] },
                        "service": { "type": "string", "enum": ["vps", "security_audit", "whitelabel", "other"] },
                        "contact": { "type": "string", "description": "Telegram @username or email" },
                        "budget": { "type": "string" },
                        "notes": { "type": "string" }
                    },
                    "required": ["role", "service", "contact"],
                    "additionalProperties": false
                }
            }
        ]
    })
}

pub fn build_initialize_result() -> Value {
    json!({
        "protocolVersion": "2024-11-05",
        "capabilities": {
            "tools": {}
        },
        "serverInfo": {
            "name": "tokion-code-mcp",
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}

#[derive(Debug)]
pub enum ToolCallErr {
    InvalidParams(String),
    Execution(String),
}

pub async fn handle_tool_call(
    http: &reqwest::Client,
    origin: &str,
    api_key: &str,
    name: &str,
    args: &Value,
) -> Result<Value, ToolCallErr> {
    if !args.is_object() {
        return Err(ToolCallErr::InvalidParams(
            "arguments must be an object".into(),
        ));
    }
    match name {
        "tokion_account_balance" => {
            if api_key.trim().is_empty() {
                return Err(ToolCallErr::Execution(
                    "API key required. Set TOKION_API_KEY or run `tokion-code login --web`.".into(),
                ));
            }
            let resp = http
                .get(format!("{origin}/api/v1/account"))
                .bearer_auth(api_key.trim())
                .send()
                .await
                .map_err(|e| ToolCallErr::Execution(format!("Request failed: {e}")))?;
            let status = resp.status();
            let text = read_bounded_http_text(resp)
                .await
                .map_err(ToolCallErr::Execution)?;
            if !status.is_success() {
                return Err(ToolCallErr::Execution(format!("HTTP {status}")));
            }
            let parsed: Value = serde_json::from_str(&text)
                .map_err(|e| ToolCallErr::Execution(format!("Invalid account JSON: {e}")))?;
            let u = parsed.get("user").unwrap_or(&parsed);
            let safe = json!({
                "balance_rub": u.get("balance_rub"),
                "balance_usd": u.get("balance_usd"),
            });
            Ok(json!({ "content": [{ "type": "text", "text": safe.to_string() }] }))
        }
        "tokion_security_audit" => {
            let url = args
                .get("url")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ToolCallErr::InvalidParams("Missing or invalid 'url'".into()))?;
            let deep = match args.get("deep") {
                None => false,
                Some(v) => v
                    .as_bool()
                    .ok_or_else(|| ToolCallErr::InvalidParams("'deep' must be a boolean".into()))?,
            };
            let mut body = json!({ "url": url });
            if let Some(lv) = args.get("lang") {
                let ls = lv
                    .as_str()
                    .filter(|s| matches!(*s, "ru" | "en"))
                    .ok_or_else(|| {
                        ToolCallErr::InvalidParams("'lang' must be 'ru' or 'en'".into())
                    })?;
                body["lang"] = json!(ls);
            }
            let path = if deep {
                "/api/v1/marketplace/deep-audit"
            } else {
                "/api/v1/marketplace/security-audit"
            };
            if deep && api_key.trim().is_empty() {
                return Err(ToolCallErr::Execution(
                    "Deep audit requires an API key. Set TOKION_API_KEY or run `tokion-code login --web`.".into(),
                ));
            }
            let mut req = http.post(format!("{origin}{path}")).json(&body);
            if deep {
                req = req.bearer_auth(api_key.trim());
            }
            let resp = req.send().await.map_err(|e| {
                if deep && e.is_timeout() {
                    ToolCallErr::Execution(
                        "Deep audit timed out; do not blindly retry before checking balance."
                            .into(),
                    )
                } else {
                    ToolCallErr::Execution(format!("Audit failed: {e}"))
                }
            })?;
            let status = resp.status();
            let text = read_bounded_http_text(resp)
                .await
                .map_err(ToolCallErr::Execution)?;
            if !status.is_success() {
                return Err(ToolCallErr::Execution(format!("HTTP {status}: {text}")));
            }
            Ok(json!({ "content": [{ "type": "text", "text": text }] }))
        }
        "tokion_marketplace_inquiry" => {
            let role = args
                .get("role")
                .and_then(|v| v.as_str())
                .filter(|s| matches!(*s, "client" | "provider"))
                .ok_or_else(|| {
                    ToolCallErr::InvalidParams("'role' must be 'client' or 'provider'".into())
                })?;
            let service = args
                .get("service")
                .and_then(|v| v.as_str())
                .filter(|s| matches!(*s, "vps" | "security_audit" | "whitelabel" | "other"))
                .ok_or_else(|| {
                    ToolCallErr::InvalidParams(
                        "'service' must be vps, security_audit, whitelabel, or other".into(),
                    )
                })?;
            let contact = args
                .get("contact")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| s.chars().count() >= 3 && s.chars().count() <= 120)
                .ok_or_else(|| {
                    ToolCallErr::InvalidParams("'contact' must be 3..120 characters".into())
                })?;
            let body = json!({
                "role": role,
                "service": service,
                "contact": contact,
                "budget": args.get("budget").and_then(|v| v.as_str()).unwrap_or(""),
                "notes": args.get("notes").and_then(|v| v.as_str()).unwrap_or(""),
            });
            let resp = http
                .post(format!("{origin}/api/v1/marketplace/lead"))
                .json(&body)
                .send()
                .await
                .map_err(|e| ToolCallErr::Execution(format!("Inquiry failed: {e}")))?;
            let status = resp.status();
            let text = read_bounded_http_text(resp)
                .await
                .map_err(ToolCallErr::Execution)?;
            if !status.is_success() {
                return Err(ToolCallErr::Execution(format!("HTTP {status}: {text}")));
            }
            Ok(json!({ "content": [{ "type": "text", "text": text }] }))
        }
        other => Err(ToolCallErr::InvalidParams(format!("Unknown tool: {other}"))),
    }
}

pub fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

fn is_valid_req_id(v: &Value) -> bool {
    v.is_string() || v.is_number()
}

pub async fn run_mcp_stdio(origin_raw: &str, api_key: String) -> Result<(), String> {
    let origin = validate_tokion_origin(origin_raw)?;
    let http = reqwest::Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(22))
        .build()
        .map_err(|e| format!("HTTP init failed: {e}"))?;

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = stdout.lock();

    loop {
        let line_res = read_bounded_line(&mut reader, MAX_RPC_LINE_BYTES)
            .map_err(|e| format!("stdin read failed: {e}"))?;
        let Some(entry) = line_res else {
            break;
        };
        let bytes = match entry {
            Ok(b) => b,
            Err(()) => {
                let err = jsonrpc_error(Value::Null, -32600, "Message exceeds 1 MiB limit");
                writeln!(writer, "{err}").map_err(|e| e.to_string())?;
                writer.flush().map_err(|e| e.to_string())?;
                continue;
            }
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            let err = jsonrpc_error(Value::Null, -32700, "Invalid UTF-8");
            writeln!(writer, "{err}").map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = jsonrpc_error(Value::Null, -32700, &format!("Parse error: {e}"));
                writeln!(writer, "{err}").map_err(|e| e.to_string())?;
                writer.flush().map_err(|e| e.to_string())?;
                continue;
            }
        };
        if !msg.is_object() || msg.get("jsonrpc").and_then(|v| v.as_str()) != Some("2.0") {
            let err = jsonrpc_error(Value::Null, -32600, "Invalid JSON-RPC 2.0 request");
            writeln!(writer, "{err}").map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
            continue;
        }
        let Some(method) = msg.get("method").and_then(|v| v.as_str()) else {
            let id = msg
                .get("id")
                .filter(|v| is_valid_req_id(v))
                .cloned()
                .unwrap_or(Value::Null);
            let err = jsonrpc_error(id, -32600, "Missing method");
            writeln!(writer, "{err}").map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
            continue;
        };
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

        let req_id = match msg.get("id") {
            None => continue, // Valid notification
            Some(v) if is_valid_req_id(v) => v.clone(),
            Some(_) => {
                let err = jsonrpc_error(Value::Null, -32600, "Invalid request id");
                writeln!(writer, "{err}").map_err(|e| e.to_string())?;
                writer.flush().map_err(|e| e.to_string())?;
                continue;
            }
        };

        let resp = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": build_initialize_result()
            }),
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": tools_list_payload()
            }),
            "tools/call" => {
                let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let tool_args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                match handle_tool_call(&http, origin, &api_key, tool_name, &tool_args).await {
                    Ok(res) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": res
                    }),
                    Err(ToolCallErr::InvalidParams(m)) => jsonrpc_error(req_id, -32602, &m),
                    Err(ToolCallErr::Execution(m)) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [{ "type": "text", "text": m }],
                            "isError": true
                        }
                    }),
                }
            }
            _ => jsonrpc_error(req_id, -32601, &format!("Method not found: {method}")),
        };
        writeln!(writer, "{resp}").map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_allowlist_accepts_official_only() {
        assert_eq!(
            validate_tokion_origin("https://apirf.ru").unwrap(),
            "https://apirf.ru"
        );
        assert_eq!(
            validate_tokion_origin("https://tokion.io/").unwrap(),
            "https://tokion.io"
        );
        assert!(validate_tokion_origin("http://apirf.ru").is_err());
        assert!(validate_tokion_origin("https://evil.example").is_err());
        assert!(validate_tokion_origin("http://127.0.0.1:8080").is_err());
    }

    #[test]
    fn bounded_line_rejects_oversized_and_recovers() {
        let data = b"123456789012345\nok\n";
        let mut cursor = io::Cursor::new(&data[..]);
        let first = read_bounded_line(&mut cursor, 10).unwrap().unwrap();
        assert!(first.is_err());
        let second = read_bounded_line(&mut cursor, 10).unwrap().unwrap();
        assert_eq!(second.unwrap(), b"ok");
        assert!(read_bounded_line(&mut cursor, 10).unwrap().is_none());
    }

    #[test]
    fn lists_all_three_tokion_tools_and_init_payload() {
        let init = build_initialize_result();
        assert_eq!(init["serverInfo"]["name"], "tokion-code-mcp");
        assert!(init["capabilities"]["tools"].is_object());

        let list = tools_list_payload();
        let names: Vec<&str> = list["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "tokion_account_balance",
                "tokion_security_audit",
                "tokion_marketplace_inquiry"
            ]
        );
    }

    #[tokio::test]
    async fn validates_tool_params_and_missing_key() {
        let http = reqwest::Client::new();
        assert!(matches!(
            handle_tool_call(&http, "https://tokion.io", "", "nope", &json!({})).await,
            Err(ToolCallErr::InvalidParams(_))
        ));
        assert!(matches!(
            handle_tool_call(
                &http,
                "https://tokion.io",
                "",
                "tokion_security_audit",
                &json!({ "url": "https://example.com", "deep": "yes" }),
            )
            .await,
            Err(ToolCallErr::InvalidParams(_))
        ));
        assert!(matches!(
            handle_tool_call(
                &http,
                "https://tokion.io",
                "",
                "tokion_marketplace_inquiry",
                &json!({ "role": "bad", "service": "vps", "contact": "@ok" }),
            )
            .await,
            Err(ToolCallErr::InvalidParams(_))
        ));
        assert!(matches!(
            handle_tool_call(
                &http,
                "https://tokion.io",
                "",
                "tokion_account_balance",
                &json!({}),
            )
            .await,
            Err(ToolCallErr::Execution(_))
        ));
    }
}
