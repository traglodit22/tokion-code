//! Lightweight MCP (Model Context Protocol) client supporting `stdio` and `http` JSON-RPC 2.0 servers.
//! Failing MCP servers log warnings and never block agent startup.

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokion_code_protocol::McpServerConfig;
use tracing::warn;

use crate::provider::ToolSpec;

const MCP_RPC_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MCP_MSG_BYTES: usize = 4 * 1024 * 1024;

struct StdioConn {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

enum ServerTransport {
    Stdio(Arc<Mutex<StdioConn>>),
    Http {
        url: String,
        headers: HashMap<String, String>,
        http: reqwest::Client,
    },
}

struct RegisteredTool {
    server_name: String,
    remote_name: String,
    spec: ToolSpec,
}

pub struct McpManager {
    servers: HashMap<String, ServerTransport>,
    tools: HashMap<String, RegisteredTool>,
}

impl Default for McpManager {
    fn default() -> Self {
        Self::new()
    }
}

impl McpManager {
    pub fn new() -> Self {
        Self {
            servers: HashMap::new(),
            tools: HashMap::new(),
        }
    }

    pub fn load_workspace_configs(
        configured: &[McpServerConfig],
        workspace: &Path,
    ) -> Vec<McpServerConfig> {
        let mut all = configured.to_vec();
        let ws_file = workspace.join(".tokion").join("mcp.json");
        if let Ok(raw) = std::fs::read_to_string(&ws_file) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                if let Some(arr) = val.as_array() {
                    for item in arr {
                        if let Ok(cfg) = serde_json::from_value::<McpServerConfig>(item.clone()) {
                            all.push(cfg);
                        }
                    }
                } else if let Some(map) = val.get("mcpServers").and_then(|v| v.as_object()) {
                    for (name, v) in map {
                        let command = v
                            .get("command")
                            .and_then(|x| x.as_str())
                            .map(String::from);
                        let url = v.get("url").and_then(|x| x.as_str()).map(String::from);
                        let args: Vec<String> = v
                            .get("args")
                            .and_then(|x| x.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|e| e.as_str().map(String::from))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let env: HashMap<String, String> = v
                            .get("env")
                            .and_then(|x| serde_json::from_value(x.clone()).ok())
                            .unwrap_or_default();
                        let headers: HashMap<String, String> = v
                            .get("headers")
                            .and_then(|x| serde_json::from_value(x.clone()).ok())
                            .unwrap_or_default();
                        let transport = if url.is_some() { "http" } else { "stdio" }.to_string();
                        all.push(McpServerConfig {
                            name: name.clone(),
                            transport,
                            command,
                            args,
                            env,
                            url,
                            headers,
                            enabled: true,
                        });
                    }
                }
            }
        }
        all
    }

    pub async fn connect_all(configs: &[McpServerConfig], workspace: &Path) -> Self {
        let mut mgr = Self::new();
        for cfg in configs {
            if !cfg.enabled {
                continue;
            }
            if let Err(e) = mgr.connect_one(cfg, workspace).await {
                warn!(server = %cfg.name, error = %e, "MCP server failed to initialize (skipping)");
            }
        }
        mgr
    }

    async fn connect_one(&mut self, cfg: &McpServerConfig, workspace: &Path) -> Result<(), String> {
        let transport = match cfg.transport.to_ascii_lowercase().as_str() {
            "stdio" => {
                let cmd_bin = cfg
                    .command
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "stdio MCP server missing command".to_string())?;
                let mut cmd = Command::new(cmd_bin);
                cmd.args(&cfg.args)
                    .current_dir(workspace)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                for (k, v) in &cfg.env {
                    cmd.env(k, v);
                }
                let mut child = cmd.spawn().map_err(|e| format!("spawn failed: {e}"))?;
                let stdin = child.stdin.take().ok_or("missing stdin")?;
                let stdout = BufReader::new(child.stdout.take().ok_or("missing stdout")?);
                let conn = Arc::new(Mutex::new(StdioConn {
                    _child: child,
                    stdin,
                    stdout,
                    next_id: 1,
                }));
                let init_params = json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "tokion-code", "version": env!("CARGO_PKG_VERSION") }
                });
                let _ = stdio_rpc(&conn, "initialize", init_params).await?;
                stdio_notify(&conn, "notifications/initialized", json!({})).await?;
                ServerTransport::Stdio(conn)
            }
            "http" => {
                let raw_url = cfg
                    .url
                    .as_deref()
                    .ok_or_else(|| "http MCP server missing URL".to_string())?;
                let parsed = reqwest::Url::parse(raw_url)
                    .map_err(|e| format!("invalid MCP HTTP URL: {e}"))?;
                let scheme = parsed.scheme();
                let host_lc = parsed.host_str().unwrap_or("").to_ascii_lowercase();
                let is_local_http = scheme == "http"
                    && matches!(host_lc.as_str(), "127.0.0.1" | "localhost" | "[::1]" | "::1");
                if scheme != "https" && !is_local_http {
                    return Err("http MCP server requires https:// or localhost URL".to_string());
                }
                let http = reqwest::Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(MCP_RPC_TIMEOUT)
                    .build()
                    .map_err(|e| e.to_string())?;
                ServerTransport::Http {
                    url: parsed.to_string(),
                    headers: cfg.headers.clone(),
                    http,
                }
            }
            other => return Err(format!("unsupported MCP transport: {other}")),
        };

        let tools_res = call_transport(&transport, "tools/list", json!({})).await?;
        let srv_sanitized = sanitize_ident(&cfg.name);
        if let Some(arr) = tools_res.get("tools").and_then(|v| v.as_array()) {
            for t in arr {
                let Some(remote_name) = t.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                let full_name = format!("mcp__{srv_sanitized}__{}", sanitize_ident(remote_name));
                let description = t
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("MCP tool")
                    .to_string();
                let input_schema = t
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object" }));
                self.tools.insert(
                    full_name.clone(),
                    RegisteredTool {
                        server_name: cfg.name.clone(),
                        remote_name: remote_name.to_string(),
                        spec: ToolSpec {
                            name: full_name,
                            description,
                            input_schema,
                        },
                    },
                );
            }
        }
        self.servers.insert(cfg.name.clone(), transport);
        Ok(())
    }

    pub fn tool_specs(&self) -> Vec<ToolSpec> {
        self.tools.values().map(|t| t.spec.clone()).collect()
    }

    pub fn is_mcp_tool(&self, name: &str) -> bool {
        self.tools.contains_key(name)
    }

    pub async fn call_tool(&self, namespaced_name: &str, args: &Value) -> Result<String, String> {
        let reg = self
            .tools
            .get(namespaced_name)
            .ok_or_else(|| format!("unknown MCP tool: {namespaced_name}"))?;
        let transport = self
            .servers
            .get(&reg.server_name)
            .ok_or_else(|| format!("MCP server '{}' disconnected", reg.server_name))?;
        let res = call_transport(
            transport,
            "tools/call",
            json!({
                "name": reg.remote_name,
                "arguments": args,
            }),
        )
        .await?;
        let mut out = String::new();
        if let Some(arr) = res.get("content").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(txt) = item.get("text").and_then(|v| v.as_str()) {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(txt);
                }
            }
        }
        if out.is_empty() {
            out = serde_json::to_string_pretty(&res).unwrap_or_default();
        }
        let is_err = res
            .get("isError")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if is_err {
            Err(out)
        } else {
            Ok(out)
        }
    }
}

fn sanitize_ident(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        "item".into()
    } else {
        out
    }
}

async fn stdio_notify(conn: &Arc<Mutex<StdioConn>>, method: &str, params: Value) -> Result<(), String> {
    let mut g = conn.lock().await;
    let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
    let mut line = serde_json::to_string(&msg).map_err(|e| e.to_string())?;
    line.push('\n');
    g.stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    g.stdin.flush().await.map_err(|e| e.to_string())
}

async fn stdio_rpc(
    conn: &Arc<Mutex<StdioConn>>,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    tokio::time::timeout(MCP_RPC_TIMEOUT, async {
        let mut g = conn.lock().await;
        let id = g.next_id;
        g.next_id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut line = serde_json::to_string(&msg).map_err(|e| e.to_string())?;
        line.push('\n');
        g.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        g.stdin.flush().await.map_err(|e| e.to_string())?;

        let mut resp_bytes = Vec::new();
        loop {
            resp_bytes.clear();
            let mut reader = (&mut g.stdout).take((MAX_MCP_MSG_BYTES + 1) as u64);
            let n = reader
                .read_until(b'\n', &mut resp_bytes)
                .await
                .map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("MCP stdio server closed stdout".into());
            }
            if resp_bytes.len() > MAX_MCP_MSG_BYTES {
                return Err("MCP stdio message exceeded 4 MiB limit".into());
            }
            let Ok(resp_line) = std::str::from_utf8(&resp_bytes) else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<Value>(resp_line.trim()) else {
                continue;
            };
            if val.get("id").and_then(|v| v.as_u64()) == Some(id) {
                if let Some(err) = val.get("error") {
                    return Err(format!("MCP error: {err}"));
                }
                return Ok(val.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    })
    .await
    .map_err(|_| format!("MCP RPC '{method}' timed out"))?
}

async fn call_transport(
    transport: &ServerTransport,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    match transport {
        ServerTransport::Stdio(conn) => stdio_rpc(conn, method, params).await,
        ServerTransport::Http { url, headers, http } => {
            let mut req = http.post(url).json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": params,
            }));
            for (k, v) in headers {
                req = req.header(k, v);
            }
            let resp = req.send().await.map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("MCP HTTP {}", resp.status()));
            }
            if let Some(cl) = resp.content_length() {
                if cl as usize > MAX_MCP_MSG_BYTES {
                    return Err("MCP HTTP response exceeded 4 MiB limit".into());
                }
            }
            let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
            if bytes.len() > MAX_MCP_MSG_BYTES {
                return Err("MCP HTTP response exceeded 4 MiB limit".into());
            }
            let val: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            if let Some(err) = val.get("error") {
                return Err(format!("MCP error: {err}"));
            }
            Ok(val.get("result").cloned().unwrap_or(Value::Null))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stdio_mcp_mock_initialize_list_and_call() {
        let script = r#"
import sys, json
for line in sys.stdin:
    msg = json.loads(line)
    mid = msg.get("id")
    m = msg.get("method")
    if mid is None:
        continue
    if m == "initialize":
        res = {"protocolVersion": "2024-11-05", "capabilities": {}}
    elif m == "tools/list":
        res = {"tools": [{"name": "echo", "description": "Echo text", "inputSchema": {"type": "object"}}]}
    elif m == "tools/call":
        res = {"content": [{"type": "text", "text": "echo:" + str(msg["params"]["arguments"].get("msg", ""))}]}
    else:
        res = {}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}) + "\n")
    sys.stdout.flush()
"#;
        let tmp = tempfile::tempdir().unwrap();
        let cfg = McpServerConfig {
            name: "mock-py".into(),
            transport: "stdio".into(),
            command: Some("python3".into()),
            args: vec!["-c".into(), script.into()],
            env: HashMap::new(),
            url: None,
            headers: HashMap::new(),
            enabled: true,
        };
        let mgr = McpManager::connect_all(&[cfg], tmp.path()).await;
        let specs = mgr.tool_specs();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, "mcp__mock_py__echo");
        let out = mgr
            .call_tool("mcp__mock_py__echo", &json!({"msg": "tokion"}))
            .await
            .unwrap();
        assert_eq!(out, "echo:tokion");
    }
}
