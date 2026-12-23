//! Canonical provider-agnostic LLM message and streaming event types.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmProtocol {
    OpenAi,
    Anthropic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmRole {
    System,
    User,
    Assistant,
    Tool,
}

pub const MAX_IMAGE_BASE64_BYTES: usize = 6 * 1024 * 1024;
pub const MAX_IMAGES_PER_PROMPT: usize = 4;
const ALLOWED_IMAGE_MEDIA_TYPES: &[&str] = &["image/png", "image/jpeg", "image/webp", "image/gif"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub media_type: String,
    pub data_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

fn decode_base64_prefix(data: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    if !data.len().is_multiple_of(4) {
        return Err("Image attachment base64 length must be a multiple of 4".into());
    }
    let val = |b: u8| -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("Image attachment contains invalid base64 characters".into()),
        }
    };
    let bytes = data.as_bytes();
    let mut out = Vec::with_capacity(max_bytes.min((bytes.len() / 4) * 3));
    let (chunks, _) = bytes.as_chunks::<4>();
    for (i, chunk) in chunks.iter().enumerate() {
        let is_last = i + 1 == bytes.len() / 4;
        let pad1 = chunk[2] == b'=';
        let pad2 = chunk[3] == b'=';
        if (pad1 && !pad2) || ((pad1 || pad2) && !is_last) {
            return Err("Image attachment contains invalid base64 padding".into());
        }
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let c = if pad1 { 0 } else { val(chunk[2])? };
        let d = if pad2 { 0 } else { val(chunk[3])? };
        if out.len() < max_bytes {
            out.push((a << 2) | (b >> 4));
        }
        if !pad1 && out.len() < max_bytes {
            out.push((b << 4) | (c >> 2));
        }
        if !pad2 && out.len() < max_bytes {
            out.push((c << 6) | d);
        }
    }
    Ok(out)
}

fn magic_matches_mime(mime: &str, head: &[u8]) -> bool {
    match mime {
        "image/png" => head.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]),
        "image/jpeg" => head.len() >= 3 && head[0] == 0xff && head[1] == 0xd8 && head[2] == 0xff,
        "image/gif" => head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a"),
        "image/webp" => head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP",
        _ => false,
    }
}

pub fn validate_image_attachment(att: &ImageAttachment) -> Result<(), String> {
    let mime = att.media_type.trim().to_ascii_lowercase();
    if !ALLOWED_IMAGE_MEDIA_TYPES.contains(&mime.as_str()) {
        return Err(format!("Unsupported image MIME type: {}", att.media_type));
    }
    let data = att.data_base64.trim();
    if data.is_empty() {
        return Err("Image attachment data is empty".into());
    }
    if data.len() > MAX_IMAGE_BASE64_BYTES {
        return Err(format!(
            "Image attachment exceeds maximum size ({} bytes base64)",
            MAX_IMAGE_BASE64_BYTES
        ));
    }
    let head = decode_base64_prefix(data, 16)?;
    if head.is_empty() {
        return Err("Image attachment decoded to empty payload".into());
    }
    if !magic_matches_mime(&mime, &head) {
        return Err(format!("Image header bytes do not match {mime}"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        media_type: String,
        data_base64: String,
    },
    Thinking {
        thinking: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmMessage {
    pub role: LlmRole,
    pub blocks: Vec<ContentBlock>,
}

impl LlmMessage {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: LlmRole::User,
            blocks: vec![ContentBlock::Text { text: text.into() }],
        }
    }

    pub fn user_with_images(text: String, images: Vec<ImageAttachment>) -> Self {
        let mut blocks = Vec::with_capacity(images.len() + 1);
        for img in images {
            blocks.push(ContentBlock::Image {
                media_type: img.media_type.trim().to_ascii_lowercase(),
                data_base64: img.data_base64.trim().to_string(),
            });
        }
        if !text.is_empty() {
            blocks.push(ContentBlock::Text { text });
        }
        Self {
            role: LlmRole::User,
            blocks,
        }
    }

    pub fn assistant_text(text: impl Into<String>) -> Self {
        Self {
            role: LlmRole::Assistant,
            blocks: vec![ContentBlock::Text { text: text.into() }],
        }
    }

    pub fn text_content(&self) -> String {
        self.blocks
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone)]
pub enum StreamEvent {
    TextDelta(String),
    ThinkingDelta(String),
    ThinkingSignature(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        cached_tokens: u64,
    },
    Done {
        stop_reason: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct ProviderConfig {
    pub openai_base_url: String,
    pub anthropic_base_url: String,
    pub api_key: String,
    pub model: String,
    pub max_tokens: u32,
    pub thinking_budget: Option<u32>,
}

impl ProviderConfig {
    pub fn protocol(&self) -> LlmProtocol {
        choose_protocol(self)
    }
}

/// Uses Anthropic Messages API for `claude*` models when an Anthropic base URL is configured.
pub fn choose_protocol(cfg: &ProviderConfig) -> LlmProtocol {
    let model = cfg.model.trim().to_ascii_lowercase();
    if model.starts_with("claude") && !cfg.anthropic_base_url.trim().is_empty() {
        LlmProtocol::Anthropic
    } else {
        LlmProtocol::OpenAi
    }
}
