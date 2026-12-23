//! Tokion Code CLI & 24/7 agent meta-harness daemon.

mod adapters;
mod approval;
mod config;
mod http_server;
mod mcp_server;
mod relay_client;
mod scheduler;
mod service;
mod session;
mod telegram_bridge;
mod updater;
mod worktree;

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use qrcode::render::unicode;
use qrcode::QrCode;
use tokion_code_core::{detect_lsp_servers, run_oneshot, ProviderConfig};
use tokion_code_protocol::{AgentMode, ApprovalPolicy};
use tokion_code_tui::{run_tui, TuiConfig};
use tracing_subscriber::EnvFilter;

use crate::adapters::check_binary_available;
use crate::config::{default_config_path, DaemonConfig, ProviderPreset};
use crate::http_server::build_router;
use crate::relay_client::spawn_relay_loop;
use crate::session::AppContext;

#[derive(Parser)]
#[command(
    name = "tokion-code",
    version,
    about = "Open-source Rust meta-harness for AI coding agents (Claude Code, Codex CLI, OpenCode, PTY)"
)]
struct Cli {
    /// Custom path to config.toml
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Clone, ValueEnum)]
enum ProviderArg {
    Apirf,
    Tokion,
    Custom,
}

#[derive(Subcommand)]
enum Commands {
    /// Launch the interactive OpenCode-grade terminal UI (default when no subcommand is given)
    Tui {
        #[arg(long)]
        workspace: Option<PathBuf>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long, default_value = "build")]
        mode: String,
        #[arg(long)]
        policy: Option<String>,
    },
    /// Configure API provider (apirf | tokion | custom BYOK) and validate key (or use --web for 1-click browser login)
    Login {
        #[arg(long, value_enum, default_value = "apirf")]
        provider: ProviderArg,
        #[arg(long, env = "TOKION_API_KEY")]
        api_key: Option<String>,
        #[arg(long)]
        web: bool,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        openai_base_url: Option<String>,
        #[arg(long)]
        anthropic_base_url: Option<String>,
    },
    /// Run the 24/7 daemon with embedded Web/PWA UI and optional E2E relay
    Serve {
        #[arg(long, default_value = "127.0.0.1:7337")]
        listen: SocketAddr,
        #[arg(long)]
        workspace: Option<PathBuf>,
        #[arg(long)]
        relay: Option<String>,
        #[arg(long)]
        no_relay: bool,
        /// Opt-in summary notifications, inline approvals, and /code voice tasks via @tokionaibot (session-scoped)
        #[arg(long)]
        telegram_notify: bool,
        /// Explicitly disable Telegram bridge even if enabled in config.toml
        #[arg(long)]
        no_telegram_notify: bool,
        #[arg(long)]
        policy: Option<String>,
    },
    /// Generate a 5-minute one-time E2E pairing URI and terminal QR code via running daemon
    Pair {
        #[arg(long, default_value = "http://127.0.0.1:7337")]
        daemon_url: String,
    },
    /// Run a single prompt headlessly with the built-in native agent (streams to stdout)
    Run {
        prompt: String,
        #[arg(long)]
        workspace: Option<PathBuf>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long, default_value = "build")]
        mode: String,
        #[arg(long)]
        policy: Option<String>,
    },
    /// Check installed agents, git, LSP servers, MCP config, and provider health
    Doctor,
    /// Check for updates or self-update the `tokion-code` binary from GitHub Releases
    Update {
        /// Only check if a newer version is available without installing
        #[arg(long)]
        check: bool,
        /// Install a specific release tag/version (e.g. v0.3.0)
        #[arg(long)]
        version: Option<String>,
    },
    /// Manage paired remote devices
    Devices {
        #[arg(long, default_value = "http://127.0.0.1:7337")]
        daemon_url: String,
        #[command(subcommand)]
        action: DevicesAction,
    },
    /// Print or install a 24/7 user service (systemd on Linux, launchd on macOS)
    InstallService {
        #[arg(long)]
        workspace: Option<PathBuf>,
        #[arg(long)]
        write: bool,
    },
    /// Run the official Tokion MCP stdio server (balance, security audits, marketplace inquiries)
    McpServe {
        /// Optional origin override (https://apirf.ru or https://tokion.io)
        #[arg(long, env = "TOKION_ORIGIN")]
        origin: Option<String>,
    },
}

#[derive(Subcommand)]
enum DevicesAction {
    List,
    Revoke {
        client_id: String,
        /// Edit config.toml directly only when daemon is stopped
        #[arg(long)]
        offline: bool,
    },
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let cfg_path = match cli.config.ok_or(()).or_else(|_| default_config_path()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Error resolving config path: {e}");
            std::process::exit(1);
        }
    };

    let cmd = cli.command.unwrap_or(Commands::Tui {
        workspace: None,
        model: None,
        mode: "build".to_string(),
        policy: None,
    });
    if let Err(e) = run(cmd, cfg_path).await {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}

fn resolve_api_key(cfg_key: &str) -> String {
    let trimmed = cfg_key.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    // Never forward unrelated OPENAI_API_KEY / ANTHROPIC_AUTH_TOKEN to apirf.ru/tokion.io.
    std::env::var("TOKION_API_KEY")
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn parse_mode_str(mode: &str) -> Result<AgentMode, String> {
    match mode.trim().to_ascii_lowercase().as_str() {
        "build" => Ok(AgentMode::Build),
        "plan" => Ok(AgentMode::Plan),
        "review" => Ok(AgentMode::Review),
        other => Err(format!(
            "invalid --mode '{other}'; expected one of: build, plan, review"
        )),
    }
}

fn parse_policy_opt(
    policy: Option<&str>,
    fallback: ApprovalPolicy,
) -> Result<ApprovalPolicy, String> {
    match policy {
        None => Ok(fallback),
        Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "always_ask" | "always-ask" => Ok(ApprovalPolicy::AlwaysAsk),
            "auto_approve" | "auto-approve" => Ok(ApprovalPolicy::AutoApprove),
            "safe" => Ok(ApprovalPolicy::Safe),
            other => Err(format!(
                "invalid --policy '{other}'; expected one of: safe, always_ask, auto_approve"
            )),
        },
    }
}

async fn run(cmd: Commands, cfg_path: PathBuf) -> Result<(), String> {
    match cmd {
        Commands::Tui {
            workspace,
            model,
            mode,
            policy,
        } => {
            let cfg = DaemonConfig::load_or_create(&cfg_path).map_err(|e| e.to_string())?;
            let ws = workspace
                .or_else(|| std::env::current_dir().ok())
                .ok_or_else(|| "could not determine workspace directory".to_string())?;
            let initial_mode = parse_mode_str(&mode)?;
            let approval_policy = parse_policy_opt(policy.as_deref(), cfg.approval_policy)?;
            let model_name = model.unwrap_or_else(|| {
                if cfg.default_model.trim().is_empty() {
                    "claude-sonnet-5.5".into()
                } else {
                    cfg.default_model.clone()
                }
            });
            let provider = ProviderConfig {
                openai_base_url: cfg.openai_base_url().to_string(),
                anthropic_base_url: cfg.anthropic_base_url().to_string(),
                api_key: resolve_api_key(&cfg.api_key),
                model: model_name,
                max_tokens: 8192,
                thinking_budget: cfg.thinking_budget,
            };
            let db_path = config::default_db_path(&cfg_path);
            run_tui(TuiConfig {
                workspace: ws,
                provider,
                initial_mode,
                approval_policy,
                mcp_servers: cfg.mcp_servers,
                lsp_enabled: cfg.lsp_enabled,
                db_path,
            })
            .await
        }
        Commands::Login {
            provider,
            api_key,
            web,
            model,
            openai_base_url,
            anthropic_base_url,
        } => {
            let mut cfg = DaemonConfig::load_or_create(&cfg_path).map_err(|e| e.to_string())?;
            let preset = match provider {
                ProviderArg::Apirf => ProviderPreset::Apirf,
                ProviderArg::Tokion => ProviderPreset::Tokion,
                ProviderArg::Custom => ProviderPreset::Custom,
            };
            let key = if web {
                if preset == ProviderPreset::Custom {
                    return Err(
                        "--web login is available for --provider apirf or --provider tokion".into(),
                    );
                }
                let origin = preset.origin();
                let http = reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(std::time::Duration::from_secs(12))
                    .build()
                    .map_err(|e| e.to_string())?;
                let start_val: serde_json::Value = http
                    .post(format!("{origin}/api/v1/code/device/start"))
                    .send()
                    .await
                    .map_err(|e| format!("Failed starting device login: {e}"))?
                    .error_for_status()
                    .map_err(|e| format!("Device login error: {e}"))?
                    .json()
                    .await
                    .map_err(|e| e.to_string())?;
                let device_code = start_val
                    .get("device_code")
                    .and_then(|v| v.as_str())
                    .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or("Invalid device_code from server")?
                    .to_string();
                let user_code = start_val
                    .get("user_code")
                    .and_then(|v| v.as_str())
                    .filter(|s| {
                        (4..=12).contains(&s.len())
                            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
                    .ok_or("Invalid user_code from server")?;
                let verify_url = start_val
                    .get("verification_url")
                    .and_then(|v| v.as_str())
                    .filter(|s| {
                        s.starts_with(&format!("{origin}/code/connect?"))
                            && !s.bytes().any(|b| b < 0x20 || b == 0x7f)
                    })
                    .ok_or("Invalid verification_url origin from server")?;
                let interval = start_val
                    .get("interval_sec")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(3)
                    .clamp(2, 15);
                let expires_in = start_val
                    .get("expires_in")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(600)
                    .min(900);
                println!("Open in browser: {verify_url}");
                println!("Confirm code:    {user_code}");
                let deadline =
                    std::time::Instant::now() + std::time::Duration::from_secs(expires_in);
                let mut approved_key = None;
                while std::time::Instant::now() < deadline {
                    tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
                    if std::time::Instant::now() >= deadline {
                        break;
                    }
                    let Ok(resp) = http
                        .post(format!("{origin}/api/v1/code/device/poll"))
                        .json(&serde_json::json!({ "device_code": device_code }))
                        .send()
                        .await
                    else {
                        continue;
                    };
                    if !resp.status().is_success() {
                        if matches!(resp.status().as_u16(), 400 | 401 | 403 | 404 | 410) {
                            return Err(format!("Device login failed (HTTP {})", resp.status()));
                        }
                        continue;
                    }
                    let Ok(v) = resp.json::<serde_json::Value>().await else {
                        continue;
                    };
                    if std::time::Instant::now() >= deadline {
                        break;
                    }
                    match v.get("status").and_then(|s| s.as_str()).unwrap_or("") {
                        "approved" => {
                            if let Some(k) = v
                                .get("api_key")
                                .and_then(|s| s.as_str())
                                .filter(|s| !s.is_empty())
                            {
                                approved_key = Some(k.to_string());
                                break;
                            }
                        }
                        "expired" => {
                            return Err(
                                "Device login code expired. Run `tokion-code login --web` again."
                                    .into(),
                            )
                        }
                        _ => {}
                    }
                }
                approved_key.ok_or("Device login timed out")?
            } else {
                let k = api_key.as_deref().map(str::trim).unwrap_or("").to_string();
                if k.is_empty() {
                    return Err(
                        "Provide --api-key YOUR_KEY or use --web for 1-click browser login".into(),
                    );
                }
                k
            };
            if preset != ProviderPreset::Custom && !web {
                let url = format!("{}/api/v1/account", preset.origin());
                let resp = reqwest::Client::new()
                    .get(&url)
                    .bearer_auth(&key)
                    .send()
                    .await
                    .map_err(|e| format!("failed to validate key: {e}"))?;
                if !resp.status().is_success() {
                    return Err(format!("API key rejected with HTTP {}", resp.status()));
                }
                if let Ok(v) = resp.json::<serde_json::Value>().await {
                    let u = v.get("user").unwrap_or(&v);
                    if let Some(rub) = u.get("balance_rub").and_then(|x| x.as_f64()) {
                        println!("Key verified. Balance: {rub:.2} RUB");
                    } else if let Some(usd) = u.get("balance_usd").and_then(|x| x.as_f64()) {
                        println!("Key verified. Balance: ${usd:.4}");
                    } else {
                        println!("Key verified.");
                    }
                }
            }
            cfg.relay_url = preset.default_relay_url().to_string();
            cfg.provider = preset;
            cfg.api_key = key;
            if let Some(m) = model {
                cfg.default_model = m;
            }
            if let Some(u) = openai_base_url {
                cfg.custom_openai_base_url = u;
            }
            if let Some(u) = anthropic_base_url {
                cfg.custom_anthropic_base_url = u;
            }
            cfg.save(&cfg_path).map_err(|e| e.to_string())?;
            println!("Saved config (chmod 600) to {}", cfg_path.display());
            Ok(())
        }
        Commands::Serve {
            listen,
            workspace,
            relay,
            no_relay,
            telegram_notify,
            no_telegram_notify,
            policy,
        } => {
            let mut cfg = DaemonConfig::load_or_create(&cfg_path).map_err(|e| e.to_string())?;
            let explicit_ws = workspace
                .as_ref()
                .map(|ws| std::fs::canonicalize(ws).unwrap_or_else(|_| ws.clone()));
            let ws_display = if let Some(ref canon_ws) = explicit_ws {
                if !cfg.allowed_roots.iter().any(|r| r == canon_ws) {
                    cfg.allowed_roots.push(canon_ws.clone());
                }
                canon_ws.display().to_string()
            } else if !cfg.allowed_roots.is_empty() {
                cfg.allowed_roots
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                return Err(
                    "No allowed workspace configured. Pass --workspace <dir> explicitly.".into(),
                );
            };
            if let Some(r) = relay {
                cfg.relay_url = r;
            }
            if let Some(p) = policy {
                cfg.approval_policy = match p.trim().to_ascii_lowercase().as_str() {
                    "always_ask" | "always-ask" => ApprovalPolicy::AlwaysAsk,
                    "auto_approve" | "auto-approve" => ApprovalPolicy::AutoApprove,
                    _ => ApprovalPolicy::Safe,
                };
            }
            let enable_tg =
                telegram_bridge::should_enable_bridge(&cfg, telegram_notify, no_telegram_notify);
            cfg.save(&cfg_path).map_err(|e| e.to_string())?;
            let cfg_display = cfg_path.display().to_string();
            let relay_url = cfg.effective_relay_url().to_string();
            let ctx = AppContext::new(cfg, cfg_path);

            if !no_relay {
                spawn_relay_loop(ctx.clone(), relay_url.clone());
            }
            if enable_tg {
                telegram_bridge::spawn_telegram_bridge(ctx.clone(), explicit_ws);
            }

            let app = build_router(ctx);
            let listener = tokio::net::TcpListener::bind(listen)
                .await
                .map_err(|e| format!("failed to bind {listen}: {e}"))?;
            println!("Tokion Code daemon running at http://{listen}");
            println!("Workspace allowed root: {ws_display}");
            println!("Local auth token stored in {cfg_display} (chmod 600)");
            if no_relay {
                println!("E2E relay: disabled (--no-relay)");
            } else {
                println!("E2E relay: {relay_url}");
            }
            axum::serve(listener, app)
                .await
                .map_err(|e| format!("server error: {e}"))
        }
        Commands::Pair { daemon_url } => {
            let cfg = DaemonConfig::load_or_create(&cfg_path).map_err(|e| e.to_string())?;
            let url = format!("{}/api/pair", daemon_url.trim_end_matches('/'));
            let resp = reqwest::Client::new()
                .post(&url)
                .bearer_auth(&cfg.local_auth_token)
                .send()
                .await
                .map_err(|e| {
                    format!("Could not reach running daemon at {url} ({e}). Start `tokion-code serve` first.")
                })?;
            if !resp.status().is_success() {
                return Err(format!("daemon returned HTTP {}", resp.status()));
            }
            let data: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
            let uri_str = data
                .get("uri")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "daemon response missing uri".to_string())?;
            println!("\nScan with a Tokion Code client (valid 5 min):\n");
            if let Ok(code) = QrCode::new(uri_str.as_bytes()) {
                let art = code
                    .render::<unicode::Dense1x2>()
                    .dark_color(unicode::Dense1x2::Light)
                    .light_color(unicode::Dense1x2::Dark)
                    .build();
                println!("{art}");
            }
            println!("\nURI: {uri_str}");
            Ok(())
        }
        Commands::Run {
            prompt,
            workspace,
            model,
            mode,
            policy,
        } => {
            let cfg = DaemonConfig::load_or_create(&cfg_path).map_err(|e| e.to_string())?;
            let ws = workspace
                .or_else(|| std::env::current_dir().ok())
                .ok_or_else(|| "could not determine workspace directory".to_string())?;
            let eff_mode = parse_mode_str(&mode)?;
            let eff_policy = parse_policy_opt(policy.as_deref(), cfg.approval_policy)?;
            let model_name = model.unwrap_or_else(|| {
                if cfg.default_model.trim().is_empty() {
                    "claude-sonnet-5.5".into()
                } else {
                    cfg.default_model.clone()
                }
            });
            let provider = ProviderConfig {
                openai_base_url: cfg.openai_base_url().to_string(),
                anthropic_base_url: cfg.anthropic_base_url().to_string(),
                api_key: resolve_api_key(&cfg.api_key),
                model: model_name,
                max_tokens: 8192,
                thinking_budget: cfg.thinking_budget,
            };
            run_oneshot(
                ws,
                provider,
                eff_mode,
                eff_policy,
                cfg.mcp_servers,
                cfg.lsp_enabled,
                prompt,
            )
            .await
        }
        Commands::Doctor => {
            let cfg = DaemonConfig::load_or_create(&cfg_path).ok();
            println!("Tokion Code v{} doctor:", env!("CARGO_PKG_VERSION"));
            println!("  [OK] native     built-in OpenCode-grade Rust agent engine");
            if let Some(ref c) = cfg {
                let db_path = config::default_db_path(&cfg_path);
                let db_ok = tokion_code_core::SessionStore::open(&db_path).is_ok();
                println!(
                    "  [{}] sqlite     {} ({})",
                    if db_ok { "OK" } else { "!!" },
                    db_path.display(),
                    if db_ok { "ready" } else { "error" }
                );
                println!(
                    "  [OK] config     {} ({:?})",
                    cfg_path.display(),
                    c.provider
                );
                println!(
                    "  [{}] api_key    {}",
                    if c.api_key.is_empty() { "--" } else { "OK" },
                    if c.api_key.is_empty() {
                        "not set (run `tokion-code login`)"
                    } else {
                        "configured"
                    }
                );
                println!(
                    "  [OK] model      {}",
                    if c.default_model.is_empty() {
                        "claude-sonnet-5.5"
                    } else {
                        &c.default_model
                    }
                );
                println!(
                    "  [OK] mcp        {} server(s) configured",
                    c.mcp_servers.len()
                );
                println!("  [OK] devices    {} paired", c.paired_devices.len());
            } else {
                println!(
                    "  [--] config     missing or unreadable at {}",
                    cfg_path.display()
                );
            }
            println!("  LSP diagnostics:");
            for (bin, found) in detect_lsp_servers() {
                match found {
                    Some(p) => println!("    [OK] {bin:<28} {}", p.display()),
                    None => println!("    [--] {bin:<28} not found (optional)"),
                }
            }
            println!("  Optional external agents:");
            for bin in ["git", "claude", "codex", "opencode", "aider"] {
                match check_binary_available(bin) {
                    Some(p) => println!("    [OK] {bin:<10} {}", p.display()),
                    None => println!("    [--] {bin:<10} not found in PATH"),
                }
            }
            let http = reqwest::Client::new();
            match updater::check_latest_release(&http, None).await {
                Ok(rel) => {
                    let cur = env!("CARGO_PKG_VERSION");
                    if updater::is_newer(&rel.tag_name, cur) {
                        println!(
                            "  [UP] update     v{cur} -> {} available (run `tokion-code update`)",
                            rel.tag_name
                        );
                    } else {
                        println!("  [OK] version    v{cur} (up to date)");
                    }
                }
                Err(_) => {
                    println!(
                        "  [--] version    v{} (update check skipped/offline)",
                        env!("CARGO_PKG_VERSION")
                    );
                }
            }
            Ok(())
        }
        Commands::Update { check, version } => updater::perform_self_update(check, version).await,
        Commands::Devices { daemon_url, action } => {
            let cfg = DaemonConfig::load_or_create(&cfg_path).map_err(|e| e.to_string())?;
            let base = daemon_url.trim_end_matches('/');
            match action {
                DevicesAction::List => {
                    if cfg.paired_devices.is_empty() {
                        println!("No paired devices.");
                    } else {
                        for d in &cfg.paired_devices {
                            println!("{}  {}  paired={}", d.client_id, d.name, d.paired_at);
                        }
                    }
                    Ok(())
                }
                DevicesAction::Revoke { client_id, offline } => {
                    if offline {
                        let ctx = AppContext::new(cfg, cfg_path);
                        if ctx.revoke_device(&client_id).await? {
                            println!("Revoked device {client_id} in config.toml (offline mode)");
                        } else {
                            println!("Device {client_id} not found");
                        }
                        return Ok(());
                    }
                    let url = format!("{base}/api/devices/{client_id}");
                    let resp = reqwest::Client::new()
                        .delete(&url)
                        .bearer_auth(&cfg.local_auth_token)
                        .send()
                        .await
                        .map_err(|e| {
                            format!("Could not reach running daemon at {url} ({e}). Stop the daemon or pass --offline.")
                        })?;
                    if !resp.status().is_success() {
                        return Err(format!("daemon returned HTTP {}", resp.status()));
                    }
                    let body: serde_json::Value = resp.json().await.unwrap_or_default();
                    if body.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                        println!("Revoked device {client_id} on running daemon");
                    } else {
                        println!("Device {client_id} not found");
                    }
                    Ok(())
                }
            }
        }
        Commands::InstallService { workspace, write } => {
            let bin = std::env::current_exe().map_err(|e| e.to_string())?;
            let ws_ref = workspace.as_deref();
            #[cfg(target_os = "macos")]
            {
                let content = service::render_launchd_plist(&bin, &cfg_path, ws_ref);
                if write {
                    let home = std::env::var("HOME").map_err(|e| e.to_string())?;
                    let target =
                        PathBuf::from(home).join("Library/LaunchAgents/io.tokion.code.plist");
                    if let Some(p) = target.parent() {
                        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
                    }
                    std::fs::write(&target, content).map_err(|e| e.to_string())?;
                    println!(
                        "Wrote {}. Load with: launchctl load {}",
                        target.display(),
                        target.display()
                    );
                } else {
                    println!("{content}");
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let content = service::render_systemd_unit(&bin, &cfg_path, ws_ref);
                if write {
                    let home = std::env::var("HOME").map_err(|e| e.to_string())?;
                    let target =
                        PathBuf::from(home).join(".config/systemd/user/tokion-code.service");
                    if let Some(p) = target.parent() {
                        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
                    }
                    std::fs::write(&target, content).map_err(|e| e.to_string())?;
                    println!(
                        "Wrote {}. Enable with: systemctl --user enable --now tokion-code",
                        target.display()
                    );
                } else {
                    println!("{content}");
                }
            }
            Ok(())
        }
        Commands::McpServe { origin } => {
            let cfg = DaemonConfig::load_or_create(&cfg_path).map_err(|e| e.to_string())?;
            let default_origin = if cfg.provider == ProviderPreset::Tokion {
                "https://tokion.io"
            } else {
                "https://apirf.ru"
            };
            let target_origin =
                mcp_server::validate_tokion_origin(origin.as_deref().unwrap_or(default_origin))?;
            // Explicit TOKION_API_KEY env wins; only reuse config.api_key if provider matches origin!
            let env_key = std::env::var("TOKION_API_KEY")
                .unwrap_or_default()
                .trim()
                .to_string();
            let matching_cfg_key = match (cfg.provider, target_origin) {
                (ProviderPreset::Apirf, "https://apirf.ru")
                | (ProviderPreset::Tokion, "https://tokion.io") => cfg.api_key.trim().to_string(),
                _ => String::new(),
            };
            let key = if !env_key.is_empty() {
                env_key
            } else {
                matching_cfg_key
            };
            mcp_server::run_mcp_stdio(target_origin, key).await
        }
    }
}
