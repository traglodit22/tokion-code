//! Unified streaming LLM provider client supporting OpenAI Chat Completions and Anthropic Messages.

pub mod anthropic;
pub mod openai;
pub mod types;

use std::time::Duration;

use tokio::sync::mpsc;
use tokion_code_protocol::ModelInfo;

pub use types::{
    choose_protocol, validate_image_attachment, ContentBlock, ImageAttachment, LlmMessage,
    LlmProtocol, LlmRole, ProviderConfig, StreamEvent, ToolSpec, MAX_IMAGES_PER_PROMPT,
    MAX_IMAGE_BASE64_BYTES,
};

pub const MAX_SSE_BUFFER_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_RETRY_ATTEMPTS: usize = 3;

pub fn is_retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 429 | 502 | 503 | 504)
}

pub fn retry_backoff(attempt: usize) -> Duration {
    Duration::from_millis(350 * (1u64 << attempt.min(4)))
}

pub fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https")
        && matches!(
            parsed.host_str().unwrap_or(""),
            "127.0.0.1" | "localhost" | "::1" | "[::1]"
        )
}

/// Shared HTTP client for loopback providers: disables redirects and proxies
/// so a local endpoint cannot bounce prompts or credentials to external hosts.
pub fn loopback_http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(180))
            .build()
            .expect("failed to build loopback HTTP client")
    })
}

/// Streams one assistant turn into `tx` using the protocol selected by `choose_protocol`.
pub async fn stream_completion(
    http: &reqwest::Client,
    cfg: &ProviderConfig,
    system_prompt: &str,
    messages: &[LlmMessage],
    tools: &[ToolSpec],
    tx: mpsc::Sender<StreamEvent>,
) -> Result<(), String> {
    let proto = choose_protocol(cfg);
    let is_local_openai = proto == LlmProtocol::OpenAi && is_loopback_url(&cfg.openai_base_url);
    if cfg.api_key.trim().is_empty() && !is_local_openai {
        return Err("API key is not configured. Run `tokion-code login` first.".into());
    }
    let client = if is_local_openai {
        loopback_http_client()
    } else {
        http
    };
    match proto {
        LlmProtocol::Anthropic => {
            anthropic::stream_messages(client, cfg, system_prompt, messages, tools, tx).await
        }
        LlmProtocol::OpenAi => {
            openai::stream_chat(client, cfg, system_prompt, messages, tools, tx).await
        }
    }
}

/// Collects a single non-interactive text completion (used for context compaction).
pub async fn complete_text(
    http: &reqwest::Client,
    cfg: &ProviderConfig,
    system_prompt: &str,
    messages: &[LlmMessage],
) -> Result<String, String> {
    let (tx, mut rx) = mpsc::channel(64);
    let collector = tokio::spawn(async move {
        let mut out = String::new();
        while let Some(ev) = rx.recv().await {
            if let StreamEvent::TextDelta(t) = ev {
                out.push_str(&t);
            }
        }
        out
    });
    stream_completion(http, cfg, system_prompt, messages, &[], tx).await?;
    collector.await.map_err(|e| e.to_string())
}

/// Fetches available models from `{openai_base_url}/models`, falling back to built-in presets if offline.
pub async fn fetch_models(http: &reqwest::Client, cfg: &ProviderConfig) -> Vec<ModelInfo> {
    let base = cfg.openai_base_url.trim_end_matches('/');
    let key = cfg.api_key.trim();
    if !base.is_empty() && (!key.is_empty() || is_loopback_url(base)) {
        let url = format!("{base}/models");
        let client = if is_loopback_url(base) {
            loopback_http_client()
        } else {
            http
        };
        let mut req = client.get(&url).timeout(Duration::from_secs(8));
        if !key.is_empty() {
            req = req.bearer_auth(key);
        }
        if let Ok(resp) = req.send().await {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    if let Some(arr) = val.get("data").and_then(|v| v.as_array()) {
                        let mut out = Vec::new();
                        for item in arr {
                            let Some(id) = item.get("id").and_then(|v| v.as_str()) else {
                                continue;
                            };
                            let id_lc = id.to_ascii_lowercase();
                            let provider = item
                                .get("owned_by")
                                .and_then(|v| v.as_str())
                                .unwrap_or("api")
                                .to_string();
                            let supports_tools = item
                                .get("supports_tools")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(true);
                            let supports_thinking = id_lc.contains("claude")
                                || id_lc.contains("o1")
                                || id_lc.contains("o3")
                                || id_lc.contains("reasoner")
                                || id_lc.contains("r1");
                            let context_window = item
                                .get("context_window")
                                .or_else(|| item.get("context_length"))
                                .and_then(|v| v.as_u64());
                            out.push(ModelInfo {
                                id: id.to_string(),
                                name: id.to_string(),
                                provider,
                                context_window,
                                supports_tools,
                                supports_thinking,
                            });
                        }
                        if !out.is_empty() {
                            return out;
                        }
                    }
                }
            }
        }
    }
    fallback_models()
}

pub fn fallback_models() -> Vec<ModelInfo> {
    vec![
        ModelInfo {
            id: "claude-sonnet-5.5".into(),
            name: "Claude Sonnet 5.5".into(),
            provider: "anthropic".into(),
            context_window: Some(200_000),
            supports_tools: true,
            supports_thinking: true,
        },
        ModelInfo {
            id: "claude-opus-4.6".into(),
            name: "Claude Opus 4.6".into(),
            provider: "anthropic".into(),
            context_window: Some(200_000),
            supports_tools: true,
            supports_thinking: true,
        },
        ModelInfo {
            id: "gpt-6.2-astra".into(),
            name: "GPT 6.2 Astra".into(),
            provider: "openai".into(),
            context_window: Some(200_000),
            supports_tools: true,
            supports_thinking: true,
        },
        ModelInfo {
            id: "deepseek-v4.1-flash".into(),
            name: "DeepSeek V4.1 Flash".into(),
            provider: "deepseek".into(),
            context_window: Some(128_000),
            supports_tools: true,
            supports_thinking: false,
        },
        ModelInfo {
            id: "deepseek-v4-pro".into(),
            name: "DeepSeek V4 Pro".into(),
            provider: "deepseek".into(),
            context_window: Some(128_000),
            supports_tools: true,
            supports_thinking: true,
        },
    ]
}
