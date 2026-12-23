//! Persistent daemon configuration stored with restricted permissions (`chmod 600` on Unix).

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokion_code_protocol::{ApprovalPolicy, CronJobSummary, DeviceKeypair, McpServerConfig};
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("could not determine config directory")]
    NoConfigDir,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML parse error: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("TOML serialize error: {0}")]
    Serialize(#[from] toml::ser::Error),
}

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

    pub fn default_relay_url(&self) -> &'static str {
        match self {
            ProviderPreset::Apirf => "wss://apirf.ru/relay/ws",
            ProviderPreset::Tokion
            | ProviderPreset::Ollama
            | ProviderPreset::LmStudio
            | ProviderPreset::Custom => "wss://tokion.io/relay/ws",
        }
    }

    pub fn origin(&self) -> &'static str {
        match self {
            ProviderPreset::Apirf => "https://apirf.ru",
            ProviderPreset::Tokion
            | ProviderPreset::Ollama
            | ProviderPreset::LmStudio
            | ProviderPreset::Custom => "https://tokion.io",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairedDevice {
    pub client_id: String,
    pub name: String,
    pub public_key_b64: String,
    pub paired_at: DateTime<Utc>,
    #[serde(default)]
    pub last_seen_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonConfig {
    pub daemon_id: String,
    pub daemon_name: String,
    pub daemon_secret_key_b64: String,
    pub local_auth_token: String,
    #[serde(default)]
    pub provider: ProviderPreset,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub custom_openai_base_url: String,
    #[serde(default)]
    pub custom_anthropic_base_url: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub relay_url: String,
    #[serde(default)]
    pub telegram_notify: bool,
    #[serde(default)]
    pub approval_policy: ApprovalPolicy,
    #[serde(default)]
    pub allowed_roots: Vec<PathBuf>,
    #[serde(default)]
    pub paired_devices: Vec<PairedDevice>,
    #[serde(default)]
    pub cron_jobs: Vec<CronJobSummary>,
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,
    #[serde(default = "default_true")]
    pub lsp_enabled: bool,
    #[serde(default)]
    pub thinking_budget: Option<u32>,
    /// Preserves desktop UI settings (`ui_theme`, `ui_language`, `recent_workspaces`, etc.).
    #[serde(flatten)]
    pub extra: toml::Table,
}

fn default_true() -> bool {
    true
}

pub fn default_db_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name("sessions.db")
}

impl DaemonConfig {
    pub fn generate_default() -> Self {
        let kp = DeviceKeypair::generate();
        let mut token = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut token);
        let host = hostname();
        Self {
            daemon_id: Uuid::new_v4().to_string(),
            daemon_name: host,
            daemon_secret_key_b64: kp.secret_b64(),
            local_auth_token: hex::encode(token),
            provider: ProviderPreset::Apirf,
            api_key: String::new(),
            custom_openai_base_url: String::new(),
            custom_anthropic_base_url: String::new(),
            default_model: "claude-sonnet-5.5".to_string(),
            relay_url: ProviderPreset::Apirf.default_relay_url().to_string(),
            telegram_notify: false,
            approval_policy: ApprovalPolicy::Safe,
            allowed_roots: Vec::new(),
            paired_devices: Vec::new(),
            cron_jobs: Vec::new(),
            mcp_servers: Vec::new(),
            lsp_enabled: true,
            thinking_budget: None,
            extra: toml::Table::new(),
        }
    }

    pub fn keypair(&self) -> Result<DeviceKeypair, tokion_code_protocol::CryptoError> {
        DeviceKeypair::from_secret_b64(&self.daemon_secret_key_b64)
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

    pub fn effective_relay_url(&self) -> &str {
        if self.relay_url.trim().is_empty() {
            self.provider.default_relay_url()
        } else {
            self.relay_url.trim()
        }
    }

    pub fn is_path_allowed(&self, path: &Path) -> bool {
        if self.allowed_roots.is_empty() {
            return false;
        }
        let Ok(canon) = fs::canonicalize(path) else {
            return false;
        };
        self.allowed_roots.iter().any(|root| {
            fs::canonicalize(root)
                .map(|r| canon.starts_with(r))
                .unwrap_or(false)
        })
    }

    pub fn load_or_create(path: &Path) -> Result<Self, ConfigError> {
        if path.exists() {
            let raw = fs::read_to_string(path)?;
            let cfg: Self = toml::from_str(&raw)?;
            Ok(cfg)
        } else {
            let cfg = Self::generate_default();
            cfg.save(path)?;
            Ok(cfg)
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            set_dir_private(parent);
        }
        if path.exists() {
            let bak = path.with_extension("toml.bak");
            let _ = fs::copy(path, bak);
        }
        let serialized = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, serialized.as_bytes())?;
        set_file_private(&tmp);
        fs::rename(&tmp, path)?;
        set_file_private(path);
        Ok(())
    }
}

pub fn default_config_path() -> Result<PathBuf, ConfigError> {
    #[cfg(unix)]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.trim().is_empty() {
                return Ok(PathBuf::from(xdg).join("tokion-code").join("config.toml"));
            }
        }
        let home = std::env::var("HOME").map_err(|_| ConfigError::NoConfigDir)?;
        Ok(PathBuf::from(home)
            .join(".config")
            .join("tokion-code")
            .join("config.toml"))
    }
    #[cfg(windows)]
    {
        let base = std::env::var("APPDATA")
            .or_else(|_| std::env::var("USERPROFILE"))
            .map_err(|_| ConfigError::NoConfigDir)?;
        Ok(PathBuf::from(base).join("tokion-code").join("config.toml"))
    }
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "tokion-code-node".to_string())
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
