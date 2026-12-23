//! Shared configuration compatible with `tokion-code` CLI (`~/.config/tokion-code/config.toml`).
//! Preserves unknown daemon fields via `extra` and redacts all secrets from UI DTOs.

use std::fs;
use std::path::{Path, PathBuf};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use tokion_code_core::provider::ProviderConfig;
use tokion_code_protocol::{ApprovalPolicy, DeviceKeypair, McpServerConfig};
use uuid::Uuid;

const MAX_RECENT_WORKSPACES: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderPreset {
    #[default]
    Apirf,
    Tokion,
    Ollama,
    LmStudio,
    Custom,
}

impl ProviderPreset {
    pub fn default_openai_base(&self) -> &'static str {
        match self {
            ProviderPreset::Apirf => "https://apirf.ru/v1",
            ProviderPreset::Tokion => "https://tokion.io/v1",
            ProviderPreset::Ollama => "http://127.0.0.1:11434/v1",
            ProviderPreset::LmStudio => "http://127.0.0.1:1234/v1",
            ProviderPreset::Custom => "",
        }
    }

    pub fn default_anthropic_base(&self) -> &'static str {
        match self {
            ProviderPreset::Apirf => "https://apirf.ru/api",
            ProviderPreset::Tokion => "https://tokion.io/api",
            ProviderPreset::Ollama | ProviderPreset::LmStudio | ProviderPreset::Custom => "",
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, ProviderPreset::Ollama | ProviderPreset::LmStudio)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesktopConfig {
    pub daemon_id: String,
    pub daemon_name: String,
    #[serde(default)]
    pub provider: ProviderPreset,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub custom_openai_base_url: String,
    #[serde(default)]
    pub custom_anthropic_base_url: String,
    #[serde(default = "default_model")]
    pub default_model: String,
    #[serde(default)]
    pub approval_policy: ApprovalPolicy,
    #[serde(default = "default_true")]
    pub lsp_enabled: bool,
    #[serde(default)]
    pub thinking_budget: Option<u32>,
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,
    #[serde(default)]
    pub last_workspace: String,
    #[serde(default)]
    pub recent_workspaces: Vec<String>,
    #[serde(default = "default_language")]
    pub ui_language: String,
    #[serde(default = "default_theme")]
    pub ui_theme: String,
    #[serde(default = "default_font_size")]
    pub ui_font_size: u8,
    #[serde(default = "default_density")]
    pub ui_density: String,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub sound_notifications: bool,
    /// Preserves CLI daemon fields (`local_auth_token`, `paired_devices`, `cron_jobs`, etc.).
    #[serde(flatten)]
    pub extra: toml::Table,
}

fn default_model() -> String {
    "claude-sonnet-5.5".to_string()
}

fn default_true() -> bool {
    true
}

fn default_language() -> String {
    "en".to_string()
}

fn default_theme() -> String {
    "obsidian".to_string()
}

fn default_font_size() -> u8 {
    14
}

fn default_density() -> String {
    "comfortable".to_string()
}

fn normalize_language(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ru" => "ru".to_string(),
        _ => "en".to_string(),
    }
}

fn normalize_theme(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "midnight" => "midnight".to_string(),
        "light" => "light".to_string(),
        _ => "obsidian".to_string(),
    }
}

fn normalize_density(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "compact" => "compact".to_string(),
        _ => "comfortable".to_string(),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct McpServerSummary {
    pub name: String,
    pub transport: String,
    pub enabled: bool,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url_host: Option<String>,
    pub has_env: bool,
    pub env_keys: Vec<String>,
    pub has_headers: bool,
    pub header_keys: Vec<String>,
    pub args_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertMcpServerInput {
    pub name: String,
    pub transport: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: std::collections::HashMap<String, String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub clear_secrets: bool,
}

const MAX_MCP_MAP_ENTRIES: usize = 64;
const MAX_MCP_VALUE_BYTES: usize = 4096;

fn validate_env_map(
    map: &std::collections::HashMap<String, String>,
) -> Result<std::collections::HashMap<String, String>, String> {
    if map.len() > MAX_MCP_MAP_ENTRIES {
        return Err("Too many MCP env entries (max 64)".into());
    }
    let mut out = std::collections::HashMap::with_capacity(map.len());
    for (k, v) in map {
        let key = k.trim();
        let valid_key = !key.is_empty() && key.len() <= 128 && {
            let mut bytes = key.bytes();
            bytes
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        };
        if !valid_key {
            return Err(format!("Invalid MCP env var name: '{key}'"));
        }
        if v.len() > MAX_MCP_VALUE_BYTES || v.contains('\0') || v.contains('\r') || v.contains('\n')
        {
            return Err(format!("Invalid value for MCP env var '{key}'"));
        }
        out.insert(key.to_string(), v.clone());
    }
    Ok(out)
}

fn validate_headers_map(
    map: &std::collections::HashMap<String, String>,
) -> Result<std::collections::HashMap<String, String>, String> {
    if map.len() > MAX_MCP_MAP_ENTRIES {
        return Err("Too many MCP header entries (max 64)".into());
    }
    let mut out = std::collections::HashMap::with_capacity(map.len());
    for (k, v) in map {
        let key = k.trim();
        if key.is_empty()
            || key.len() > 128
            || reqwest::header::HeaderName::from_bytes(key.as_bytes()).is_err()
        {
            return Err(format!("Invalid MCP header name: '{key}'"));
        }
        if v.len() > MAX_MCP_VALUE_BYTES
            || v.contains('\0')
            || v.contains('\r')
            || v.contains('\n')
            || reqwest::header::HeaderValue::from_str(v).is_err()
        {
            return Err(format!("Invalid value for MCP header '{key}'"));
        }
        out.insert(key.to_string(), v.clone());
    }
    Ok(out)
}

pub fn redact_mcp_args(args: &[String]) -> Vec<String> {
    let secret_flags = [
        "--token",
        "--api-key",
        "--apikey",
        "--key",
        "--secret",
        "--password",
        "--auth",
        "--authorization",
        "--header",
        "-h",
    ];
    let mut out = Vec::with_capacity(args.len());
    let mut mask_next = false;
    for arg in args {
        if mask_next {
            out.push("***".into());
            mask_next = false;
            continue;
        }
        let low = arg.to_ascii_lowercase();
        if secret_flags.contains(&low.as_str()) {
            out.push(arg.clone());
            mask_next = true;
            continue;
        }
        if let Some((flag, _val)) = arg.split_once('=') {
            let f_low = flag.to_ascii_lowercase();
            if secret_flags.contains(&f_low.as_str())
                || f_low.contains("token")
                || f_low.contains("secret")
                || f_low.contains("password")
                || f_low.contains("api-key")
                || f_low.contains("api_key")
            {
                out.push(format!("{flag}=***"));
                continue;
            }
        }
        if (low.starts_with("http://") || low.starts_with("https://")) && arg.contains('@') {
            if let Ok(mut parsed) = reqwest::Url::parse(arg) {
                if !parsed.username().is_empty() || parsed.password().is_some() {
                    let _ = parsed.set_username("***");
                    let _ = parsed.set_password(Some("***"));
                    out.push(parsed.to_string());
                    continue;
                }
            }
        }
        out.push(arg.clone());
    }
    out
}

pub fn validate_mcp_server_input(input: &UpsertMcpServerInput) -> Result<McpServerConfig, String> {
    let name = input.name.trim();
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("MCP server name must be 1..64 ASCII letters, digits, '-' or '_'".into());
    }
    let transport = input.transport.trim().to_ascii_lowercase();
    match transport.as_str() {
        "stdio" => {
            let cmd = input
                .command
                .as_deref()
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty() && !s.contains('\0') && !s.contains('\n') && !s.contains('\r')
                })
                .ok_or_else(|| "stdio MCP server requires a valid command".to_string())?;
            if input.args.len() > 64
                || input
                    .args
                    .iter()
                    .any(|a| a.len() > MAX_MCP_VALUE_BYTES || a.contains('\0'))
            {
                return Err("Invalid MCP server args".into());
            }
            let env = validate_env_map(&input.env)?;
            Ok(McpServerConfig {
                name: name.to_string(),
                transport,
                command: Some(cmd.to_string()),
                args: input
                    .args
                    .iter()
                    .filter(|a| !a.is_empty())
                    .cloned()
                    .collect(),
                env,
                url: None,
                headers: std::collections::HashMap::new(),
                enabled: input.enabled,
            })
        }
        "http" => {
            let raw_url = input
                .url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "http MCP server requires a URL".to_string())?;
            let parsed =
                reqwest::Url::parse(raw_url).map_err(|e| format!("Invalid MCP URL: {e}"))?;
            let host = parsed.host_str().unwrap_or("");
            let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]");
            if parsed.scheme() != "https" && !(parsed.scheme() == "http" && is_loopback) {
                return Err("HTTPS is required for non-local MCP servers".into());
            }
            let headers = validate_headers_map(&input.headers)?;
            Ok(McpServerConfig {
                name: name.to_string(),
                transport,
                command: None,
                args: Vec::new(),
                env: std::collections::HashMap::new(),
                url: Some(raw_url.to_string()),
                headers,
                enabled: input.enabled,
            })
        }
        _ => Err("MCP transport must be 'stdio' or 'http'".into()),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AppConfigPublic {
    pub provider: ProviderPreset,
    pub has_api_key: bool,
    pub custom_openai_base_url: String,
    pub custom_anthropic_base_url: String,
    pub default_model: String,
    pub approval_policy: ApprovalPolicy,
    pub lsp_enabled: bool,
    pub thinking_budget: Option<u32>,
    pub last_workspace: String,
    pub recent_workspaces: Vec<String>,
    pub ui_language: String,
    pub ui_theme: String,
    pub ui_font_size: u8,
    pub ui_density: String,
    pub auto_check_updates: bool,
    pub sound_notifications: bool,
    pub mcp_servers: Vec<McpServerSummary>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SaveConfigInput {
    pub provider: ProviderPreset,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
    #[serde(default)]
    pub custom_openai_base_url: Option<String>,
    #[serde(default)]
    pub custom_anthropic_base_url: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub approval_policy: Option<ApprovalPolicy>,
    #[serde(default)]
    pub lsp_enabled: Option<bool>,
    #[serde(default)]
    pub thinking_budget: Option<u32>,
    #[serde(default)]
    pub clear_thinking_budget: bool,
    #[serde(default)]
    pub last_workspace: Option<String>,
    #[serde(default)]
    pub ui_language: Option<String>,
    #[serde(default)]
    pub ui_theme: Option<String>,
    #[serde(default)]
    pub ui_font_size: Option<u8>,
    #[serde(default)]
    pub ui_density: Option<String>,
    #[serde(default)]
    pub auto_check_updates: Option<bool>,
    #[serde(default)]
    pub sound_notifications: Option<bool>,
}

impl DesktopConfig {
    pub fn generate_default() -> Self {
        let kp = DeviceKeypair::generate();
        let mut token = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut token);
        let mut extra = toml::Table::new();
        extra.insert(
            "local_auth_token".into(),
            toml::Value::String(hex::encode(token)),
        );
        extra.insert(
            "daemon_secret_key_b64".into(),
            toml::Value::String(kp.secret_b64()),
        );
        Self {
            daemon_id: Uuid::new_v4().to_string(),
            daemon_name: "tokion-desktop".to_string(),
            provider: ProviderPreset::Apirf,
            api_key: String::new(),
            custom_openai_base_url: String::new(),
            custom_anthropic_base_url: String::new(),
            default_model: default_model(),
            approval_policy: ApprovalPolicy::Safe,
            lsp_enabled: true,
            thinking_budget: None,
            mcp_servers: Vec::new(),
            last_workspace: String::new(),
            recent_workspaces: Vec::new(),
            ui_language: default_language(),
            ui_theme: default_theme(),
            ui_font_size: default_font_size(),
            ui_density: default_density(),
            auto_check_updates: true,
            sound_notifications: false,
            extra,
        }
    }

    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        if path.exists() {
            let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
            toml::from_str::<Self>(&raw).map_err(|e| e.to_string())
        } else {
            let cfg = Self::generate_default();
            cfg.save(path)?;
            Ok(cfg)
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            set_dir_private(parent);
        }
        let serialized = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("toml.desktop.tmp");
        fs::write(&tmp, serialized.as_bytes()).map_err(|e| e.to_string())?;
        set_file_private(&tmp);
        fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        set_file_private(path);
        Ok(())
    }

    pub fn openai_base_url(&self) -> &str {
        match self.provider {
            ProviderPreset::Custom => self.custom_openai_base_url.trim_end_matches('/'),
            _ => self.provider.default_openai_base(),
        }
    }

    pub fn anthropic_base_url(&self) -> &str {
        match self.provider {
            ProviderPreset::Custom => self.custom_anthropic_base_url.trim_end_matches('/'),
            _ => self.provider.default_anthropic_base(),
        }
    }

    pub fn provider_config(&self, model_override: Option<&str>) -> ProviderConfig {
        let model = model_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| {
                if self.default_model.trim().is_empty() {
                    default_model()
                } else {
                    self.default_model.trim().to_string()
                }
            });
        ProviderConfig {
            openai_base_url: self.openai_base_url().to_string(),
            anthropic_base_url: self.anthropic_base_url().to_string(),
            api_key: self.api_key.trim().to_string(),
            model,
            max_tokens: 8192,
            thinking_budget: self.thinking_budget,
        }
    }

    fn record_recent_workspace(&mut self, ws: &str) {
        let trimmed = ws.trim();
        if trimmed.is_empty() {
            return;
        }
        self.recent_workspaces.retain(|w| w != trimmed);
        self.recent_workspaces.insert(0, trimmed.to_string());
        self.recent_workspaces.truncate(MAX_RECENT_WORKSPACES);
    }

    /// Returns `true` when provider, base URLs, API key, approval policy, LSP, or thinking budget
    /// changed (caller should invalidate running agent handles so new settings apply immediately).
    /// UI-only preferences never interrupt active sessions.
    pub fn apply_update(&mut self, input: SaveConfigInput) -> bool {
        let prev_provider = self.provider.clone();
        let prev_oai = self.custom_openai_base_url.clone();
        let prev_ant = self.custom_anthropic_base_url.clone();
        let prev_key = self.api_key.clone();
        let prev_policy = self.approval_policy;
        let prev_lsp = self.lsp_enabled;
        let prev_thinking = self.thinking_budget;

        let new_oai = input
            .custom_openai_base_url
            .as_deref()
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| self.custom_openai_base_url.clone());
        let new_ant = input
            .custom_anthropic_base_url
            .as_deref()
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| self.custom_anthropic_base_url.clone());
        let provider_or_origin_changed = input.provider != prev_provider
            || (input.provider == ProviderPreset::Custom
                && (new_oai != prev_oai || new_ant != prev_ant));

        self.provider = input.provider;
        self.custom_openai_base_url = new_oai;
        self.custom_anthropic_base_url = new_ant;

        if input.clear_api_key {
            self.api_key.clear();
        } else if let Some(ref key) = input.api_key {
            let trimmed = key.trim();
            if !trimmed.is_empty() {
                self.api_key = trimmed.to_string();
            } else if provider_or_origin_changed {
                // Never carry a key across providers or custom origins without explicit input.
                self.api_key.clear();
            }
        } else if provider_or_origin_changed {
            self.api_key.clear();
        }

        if let Some(m) = input.default_model {
            let trimmed = m.trim();
            if !trimmed.is_empty() {
                self.default_model = trimmed.to_string();
            }
        }
        if let Some(p) = input.approval_policy {
            self.approval_policy = p;
        }
        if let Some(l) = input.lsp_enabled {
            self.lsp_enabled = l;
        }
        if input.clear_thinking_budget {
            self.thinking_budget = None;
        } else if input.thinking_budget.is_some() {
            self.thinking_budget = input.thinking_budget;
        }
        if let Some(ws) = input.last_workspace {
            let trimmed = ws.trim().to_string();
            if !trimmed.is_empty() {
                self.record_recent_workspace(&trimmed);
            }
            self.last_workspace = trimmed;
        }
        if let Some(lang) = input.ui_language {
            self.ui_language = normalize_language(&lang);
        }
        if let Some(theme) = input.ui_theme {
            self.ui_theme = normalize_theme(&theme);
        }
        if let Some(size) = input.ui_font_size {
            self.ui_font_size = size.clamp(12, 18);
        }
        if let Some(density) = input.ui_density {
            self.ui_density = normalize_density(&density);
        }
        if let Some(auto) = input.auto_check_updates {
            self.auto_check_updates = auto;
        }
        if let Some(sound) = input.sound_notifications {
            self.sound_notifications = sound;
        }

        provider_or_origin_changed
            || self.api_key != prev_key
            || self.approval_policy != prev_policy
            || self.lsp_enabled != prev_lsp
            || self.thinking_budget != prev_thinking
    }

    pub fn to_public(&self) -> AppConfigPublic {
        let mcp_servers = self
            .mcp_servers
            .iter()
            .map(|s| {
                let url_host = s
                    .url
                    .as_deref()
                    .and_then(|u| reqwest::Url::parse(u).ok())
                    .and_then(|p| p.host_str().map(String::from));
                let mut env_keys: Vec<String> = s.env.keys().cloned().collect();
                env_keys.sort();
                let mut header_keys: Vec<String> = s.headers.keys().cloned().collect();
                header_keys.sort();
                McpServerSummary {
                    name: s.name.clone(),
                    transport: s.transport.clone(),
                    enabled: s.enabled,
                    command: s.command.clone(),
                    args: redact_mcp_args(&s.args),
                    url_host,
                    has_env: !s.env.is_empty(),
                    env_keys,
                    has_headers: !s.headers.is_empty(),
                    header_keys,
                    args_count: s.args.len(),
                }
            })
            .collect();
        let mut recent = self.recent_workspaces.clone();
        if !self.last_workspace.trim().is_empty() && !recent.contains(&self.last_workspace) {
            recent.insert(0, self.last_workspace.clone());
            recent.truncate(MAX_RECENT_WORKSPACES);
        }
        AppConfigPublic {
            provider: self.provider.clone(),
            has_api_key: !self.api_key.trim().is_empty() || self.provider.is_local(),
            custom_openai_base_url: self.custom_openai_base_url.clone(),
            custom_anthropic_base_url: self.custom_anthropic_base_url.clone(),
            default_model: self.default_model.clone(),
            approval_policy: self.approval_policy,
            lsp_enabled: self.lsp_enabled,
            thinking_budget: self.thinking_budget,
            last_workspace: self.last_workspace.clone(),
            recent_workspaces: recent,
            ui_language: normalize_language(&self.ui_language),
            ui_theme: normalize_theme(&self.ui_theme),
            ui_font_size: self.ui_font_size.clamp(12, 18),
            ui_density: normalize_density(&self.ui_density),
            auto_check_updates: self.auto_check_updates,
            sound_notifications: self.sound_notifications,
            mcp_servers,
        }
    }
}

pub fn default_config_path() -> Result<PathBuf, String> {
    #[cfg(unix)]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.trim().is_empty() {
                return Ok(PathBuf::from(xdg).join("tokion-code").join("config.toml"));
            }
        }
        let home = std::env::var("HOME").map_err(|_| "HOME not set".to_string())?;
        Ok(PathBuf::from(home)
            .join(".config")
            .join("tokion-code")
            .join("config.toml"))
    }
    #[cfg(windows)]
    {
        let base = std::env::var("APPDATA")
            .or_else(|_| std::env::var("USERPROFILE"))
            .map_err(|_| "APPDATA not set".to_string())?;
        Ok(PathBuf::from(base).join("tokion-code").join("config.toml"))
    }
}

pub fn default_db_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name("sessions.db")
}

#[cfg(unix)]
fn set_file_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_file_private(_path: &Path) {}

#[cfg(unix)]
fn set_dir_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn set_dir_private(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_update(provider: ProviderPreset) -> SaveConfigInput {
        SaveConfigInput {
            provider,
            api_key: None,
            clear_api_key: false,
            custom_openai_base_url: None,
            custom_anthropic_base_url: None,
            default_model: None,
            approval_policy: None,
            lsp_enabled: None,
            thinking_budget: None,
            clear_thinking_budget: false,
            last_workspace: None,
            ui_language: None,
            ui_theme: None,
            ui_font_size: None,
            ui_density: None,
            auto_check_updates: None,
            sound_notifications: None,
        }
    }

    #[test]
    fn preserves_unknown_cli_fields_and_redacts_secrets_in_public_dto() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(
            &path,
            r#"
daemon_id = "d-1"
daemon_name = "host"
local_auth_token = "super-secret-token"
api_key = "sk-live-secret"
provider = "apirf"

[[paired_devices]]
client_id = "phone-1"
name = "iPhone"
"#,
        )
        .unwrap();

        let mut cfg = DesktopConfig::load_or_create(&path).unwrap();
        let pub_dto = cfg.to_public();
        assert!(pub_dto.has_api_key);
        let pub_json = serde_json::to_string(&pub_dto).unwrap();
        assert!(!pub_json.contains("sk-live-secret"));
        assert!(!pub_json.contains("super-secret-token"));

        let mut upd = empty_update(ProviderPreset::Tokion);
        upd.default_model = Some("gpt-6.2-astra".into());
        upd.last_workspace = Some("/tmp/ws".into());
        let invalidated = cfg.apply_update(upd);
        assert!(invalidated);
        assert!(cfg.api_key.is_empty());
        cfg.save(&path).unwrap();

        let reloaded = fs::read_to_string(&path).unwrap();
        assert!(reloaded.contains("super-secret-token"));
        assert!(reloaded.contains("phone-1"));
        assert!(!reloaded.contains("sk-live-secret"));
        assert!(reloaded.contains("gpt-6.2-astra"));

        let def = DesktopConfig::generate_default();
        assert!(def.extra.get("daemon_secret_key_b64").is_some());
        assert!(def.extra.get("local_auth_token").is_some());
    }

    #[test]
    fn ui_prefs_do_not_invalidate_handles_and_dedupes_recent_workspaces() {
        let mut cfg = DesktopConfig::generate_default();
        let mut upd = empty_update(ProviderPreset::Apirf);
        upd.ui_language = Some("ru".into());
        upd.ui_theme = Some("midnight".into());
        upd.ui_font_size = Some(22);
        upd.ui_density = Some("compact".into());
        upd.auto_check_updates = Some(false);
        upd.sound_notifications = Some(true);
        upd.last_workspace = Some("/tmp/alpha".into());
        assert!(!cfg.apply_update(upd));
        assert_eq!(cfg.ui_language, "ru");
        assert_eq!(cfg.ui_theme, "midnight");
        assert_eq!(cfg.ui_font_size, 18);
        assert_eq!(cfg.ui_density, "compact");
        assert!(!cfg.auto_check_updates);
        assert!(cfg.sound_notifications);

        for name in ["beta", "alpha", "gamma"] {
            let mut w = empty_update(ProviderPreset::Apirf);
            w.last_workspace = Some(format!("/tmp/{name}"));
            assert!(!cfg.apply_update(w));
        }
        assert_eq!(
            cfg.recent_workspaces,
            vec!["/tmp/gamma", "/tmp/alpha", "/tmp/beta"]
        );

        let mut t1 = empty_update(ProviderPreset::Apirf);
        t1.thinking_budget = Some(8192);
        assert!(cfg.apply_update(t1));
        assert_eq!(cfg.thinking_budget, Some(8192));

        let mut t2 = empty_update(ProviderPreset::Apirf);
        t2.clear_thinking_budget = true;
        assert!(cfg.apply_update(t2));
        assert_eq!(cfg.thinking_budget, None);
    }

    #[test]
    fn local_presets_do_not_require_api_key_and_mcp_validation_works() {
        let mut cfg = DesktopConfig::generate_default();
        assert!(!cfg.to_public().has_api_key);
        cfg.apply_update(empty_update(ProviderPreset::Ollama));
        assert!(cfg.to_public().has_api_key);
        assert_eq!(cfg.openai_base_url(), "http://127.0.0.1:11434/v1");

        let ok = validate_mcp_server_input(&UpsertMcpServerInput {
            name: "filesystem".into(),
            transport: "stdio".into(),
            command: Some("npx".into()),
            args: vec![
                "-y".into(),
                "@modelcontextprotocol/server-filesystem".into(),
                "--token=super-secret-arg".into(),
                "--api-key".into(),
                "another-secret".into(),
                "  keep-spaces  ".into(),
            ],
            env: std::collections::HashMap::from([("TOKEN".into(), "secret-val".into())]),
            url: None,
            headers: std::collections::HashMap::new(),
            enabled: true,
            clear_secrets: false,
        })
        .unwrap();
        assert!(ok.args.iter().any(|a| a == "  keep-spaces  "));
        cfg.mcp_servers.push(ok);
        let pub_json = serde_json::to_string(&cfg.to_public()).unwrap();
        assert!(pub_json.contains("TOKEN"));
        assert!(!pub_json.contains("secret-val"));
        assert!(!pub_json.contains("super-secret-arg"));
        assert!(!pub_json.contains("another-secret"));
        assert!(pub_json.contains("--token=***"));

        assert!(validate_mcp_server_input(&UpsertMcpServerInput {
            name: "bad".into(),
            transport: "http".into(),
            command: None,
            args: vec![],
            env: std::collections::HashMap::new(),
            url: Some("http://evil.example.com/mcp".into()),
            headers: std::collections::HashMap::new(),
            enabled: true,
            clear_secrets: false,
        })
        .is_err());

        // Reject invalid env var name and CRLF header values.
        assert!(validate_mcp_server_input(&UpsertMcpServerInput {
            name: "bad_env".into(),
            transport: "stdio".into(),
            command: Some("echo".into()),
            args: vec![],
            env: std::collections::HashMap::from([("1INVALID".into(), "ok".into())]),
            url: None,
            headers: std::collections::HashMap::new(),
            enabled: true,
            clear_secrets: false,
        })
        .is_err());

        assert!(validate_mcp_server_input(&UpsertMcpServerInput {
            name: "bad_hdr".into(),
            transport: "http".into(),
            command: None,
            args: vec![],
            env: std::collections::HashMap::new(),
            url: Some("https://mcp.example.com".into()),
            headers: std::collections::HashMap::from([(
                "Authorization".into(),
                "Bearer x\r\nEvil: 1".into()
            )]),
            enabled: true,
            clear_secrets: false,
        })
        .is_err());

        // Redact URL credentials in args.
        let redacted = redact_mcp_args(&[
            "https://user:pass@secret.example.com/mcp".into(),
            "-H".into(),
            "Authorization: Bearer tok".into(),
        ]);
        assert!(!redacted.join(" ").contains("pass"));
        assert!(!redacted.join(" ").contains("Bearer tok"));
    }
}
