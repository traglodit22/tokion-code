//! Anthropic Messages API SSE streaming client with prompt caching and extended thinking.

use std::collections::BTreeMap;

use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::types::{ContentBlock, LlmMessage, LlmRole, ProviderConfig, StreamEvent, ToolSpec};
use super::{is_retryable_status, retry_backoff, MAX_RETRY_ATTEMPTS, MAX_SSE_BUFFER_BYTES};

pub fn build_anthropic_payload(
    cfg: &ProviderConfig,
    system_prompt: &str,
    messages: &[LlmMessage],
    tools: &[ToolSpec],
) -> Value {
    let mut ant_msgs: Vec<Value> = Vec::with_capacity(messages.len());
    for m in messages {
        let role = match m.role {
            LlmRole::System => continue,
            LlmRole::User | LlmRole::Tool => "user",
            LlmRole::Assistant => "assistant",
        };
        let mut content = Vec::new();
        for b in &m.blocks {
            match b {
                ContentBlock::Text { text } if !text.is_empty() => {
                    content.push(json!({ "type": "text", "text": text }));
                }
                ContentBlock::Image {
                    media_type,
                    data_base64,
                } if !data_base64.is_empty() => {
                    content.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": media_type,
                            "data": data_base64,
                        }
                    }));
                }
                ContentBlock::Thinking {
                    thinking,
                    signature,
                } if !thinking.is_empty() => {
                    let mut obj = json!({ "type": "thinking", "thinking": thinking });
                    if let Some(sig) = signature {
                        obj["signature"] = json!(sig);
                    }
                    content.push(obj);
                }
                ContentBlock::ToolUse { id, name, input } => {
                    content.push(json!({
                        "type": "tool_use",
                        "id": id,
                        "name": name,
                        "input": input,
                    }));
                }
                ContentBlock::ToolResult {
                    tool_use_id,
                    content: body,
                    is_error,
                } => {
                    content.push(json!({
                        "type": "tool_result",
                        "tool_use_id": tool_use_id,
                        "content": body,
                        "is_error": is_error,
                    }));
                }
                _ => {}
            }
        }
        if content.is_empty() {
            continue;
        }
        // Merge consecutive same-role messages to satisfy Anthropic strict alternation.
        if let Some(last) = ant_msgs.last_mut() {
            if last.get("role").and_then(|v| v.as_str()) == Some(role) {
                if let Some(arr) = last.get_mut("content").and_then(|v| v.as_array_mut()) {
                    arr.extend(content);
                    continue;
                }
            }
        }
        ant_msgs.push(json!({ "role": role, "content": content }));
    }

    // Add ephemeral prompt cache breakpoint to the last user/tool block.
    if let Some(last_user) = ant_msgs
        .iter_mut()
        .rev()
        .find(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
    {
        if let Some(last_block) = last_user
            .get_mut("content")
            .and_then(|v| v.as_array_mut())
            .and_then(|a| a.last_mut())
        {
            if let Some(obj) = last_block.as_object_mut() {
                obj.insert("cache_control".into(), json!({ "type": "ephemeral" }));
            }
        }
    }

    let mut payload = json!({
        "model": cfg.model,
        "max_tokens": cfg.max_tokens.max(1024),
        "messages": ant_msgs,
        "stream": true,
    });
    if !system_prompt.trim().is_empty() {
        payload["system"] = json!([
            {
                "type": "text",
                "text": system_prompt,
                "cache_control": { "type": "ephemeral" }
            }
        ]);
    }
    if let Some(budget) = cfg.thinking_budget {
        if budget >= 1024 && cfg.max_tokens > budget {
            payload["thinking"] = json!({
                "type": "enabled",
                "budget_tokens": budget,
            });
        }
    }
    if !tools.is_empty() {
        let ant_tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.input_schema,
                })
            })
            .collect();
        payload["tools"] = Value::Array(ant_tools);
    }
    payload
}

struct BlockAccum {
    kind: String,
    id: String,
    name: String,
    json_buf: String,
}

pub async fn stream_messages(
    http: &reqwest::Client,
    cfg: &ProviderConfig,
    system_prompt: &str,
    messages: &[LlmMessage],
    tools: &[ToolSpec],
    tx: mpsc::Sender<StreamEvent>,
) -> Result<(), String> {
    let base = cfg.anthropic_base_url.trim_end_matches('/');
    if base.is_empty() {
        return Err("Anthropic base URL is empty".into());
    }
    let url = if base.ends_with("/v1/messages") {
        base.to_string()
    } else if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    };
    let payload = build_anthropic_payload(cfg, system_prompt, messages, tools);
    let key = cfg.api_key.trim();

    let mut resp_opt = None;
    let mut last_err = String::new();
    for attempt in 0..MAX_RETRY_ATTEMPTS {
        let res = http
            .post(&url)
            .header("anthropic-version", "2023-06-01")
            .header("x-api-key", key)
            .bearer_auth(key)
            .json(&payload)
            .send()
            .await;
        match res {
            Ok(resp) if resp.status().is_success() => {
                resp_opt = Some(resp);
                break;
            }
            Ok(resp) if is_retryable_status(resp.status()) && attempt + 1 < MAX_RETRY_ATTEMPTS => {
                last_err = format!("HTTP {}", resp.status());
                tokio::time::sleep(retry_backoff(attempt)).await;
            }
            Ok(resp) => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                let snippet: String = body.chars().take(400).collect();
                return Err(format!("Anthropic provider HTTP {status}: {snippet}"));
            }
            Err(e) if attempt + 1 < MAX_RETRY_ATTEMPTS => {
                last_err = e.to_string();
                tokio::time::sleep(retry_backoff(attempt)).await;
            }
            Err(e) => return Err(format!("Anthropic request failed: {e}")),
        }
    }
    let Some(resp) = resp_opt else {
        return Err(format!(
            "Anthropic provider failed after retries: {last_err}"
        ));
    };

    let mut stream = resp.bytes_stream();
    let mut buf = Vec::<u8>::new();
    let mut blocks: BTreeMap<usize, BlockAccum> = BTreeMap::new();
    let mut input_tokens: u64 = 0;
    let mut cached_tokens: u64 = 0;
    let mut output_tokens: u64 = 0;
    let mut stop_reason: Option<String> = None;
    let mut saw_message_stop = false;

    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("SSE read error: {e}"))?;
        if buf.len() + chunk.len() > MAX_SSE_BUFFER_BYTES {
            return Err("SSE line buffer exceeded 4 MiB limit".into());
        }
        buf.extend_from_slice(&chunk);

        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let line = line.trim();
            if line.is_empty() || line.starts_with(':') || line.starts_with("event:") {
                continue;
            }
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let val = serde_json::from_str::<Value>(data.trim())
                .map_err(|e| format!("malformed Anthropic SSE JSON: {e}"))?;
            let ev_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match ev_type {
                "error" => {
                    let msg = val
                        .pointer("/error/message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown Anthropic stream error");
                    return Err(format!("Anthropic stream error: {msg}"));
                }
                "message_stop" => {
                    saw_message_stop = true;
                }
                "message_start" => {
                    if let Some(usage) = val.pointer("/message/usage") {
                        input_tokens = usage
                            .get("input_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        cached_tokens = usage
                            .get("cache_read_input_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                    }
                }
                "content_block_start" => {
                    let idx = val.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    if let Some(cb) = val.get("content_block") {
                        let kind = cb
                            .get("type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let id = cb
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let name = cb
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        blocks.insert(
                            idx,
                            BlockAccum {
                                kind,
                                id,
                                name,
                                json_buf: String::new(),
                            },
                        );
                    }
                }
                "content_block_delta" => {
                    let idx = val.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    if let Some(delta) = val.get("delta") {
                        match delta.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                            "text_delta" => {
                                if let Some(t) = delta.get("text").and_then(|v| v.as_str()) {
                                    if !t.is_empty() {
                                        let _ =
                                            tx.send(StreamEvent::TextDelta(t.to_string())).await;
                                    }
                                }
                            }
                            "thinking_delta" => {
                                if let Some(t) = delta.get("thinking").and_then(|v| v.as_str()) {
                                    if !t.is_empty() {
                                        let _ = tx
                                            .send(StreamEvent::ThinkingDelta(t.to_string()))
                                            .await;
                                    }
                                }
                            }
                            "signature_delta" => {
                                if let Some(sig) = delta.get("signature").and_then(|v| v.as_str()) {
                                    if !sig.is_empty() {
                                        let _ = tx
                                            .send(StreamEvent::ThinkingSignature(sig.to_string()))
                                            .await;
                                    }
                                }
                            }
                            "input_json_delta" => {
                                if let Some(p) = delta.get("partial_json").and_then(|v| v.as_str())
                                {
                                    if let Some(b) = blocks.get_mut(&idx) {
                                        b.json_buf.push_str(p);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "content_block_stop" => {
                    let idx = val.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    if let Some(b) = blocks.remove(&idx) {
                        if b.kind == "tool_use" && !b.name.is_empty() {
                            let input: Value = if b.json_buf.trim().is_empty() {
                                json!({})
                            } else {
                                serde_json::from_str(&b.json_buf)
                                    .unwrap_or_else(|_| json!({ "_raw": b.json_buf }))
                            };
                            let _ = tx
                                .send(StreamEvent::ToolUse {
                                    id: if b.id.is_empty() {
                                        format!("toolu_{idx}")
                                    } else {
                                        b.id
                                    },
                                    name: b.name,
                                    input,
                                })
                                .await;
                        }
                    }
                }
                "message_delta" => {
                    if let Some(sr) = val.pointer("/delta/stop_reason").and_then(|v| v.as_str()) {
                        stop_reason = Some(sr.to_string());
                    }
                    if let Some(out) = val.pointer("/usage/output_tokens").and_then(|v| v.as_u64())
                    {
                        output_tokens = out;
                    }
                }
                _ => {}
            }
        }
    }

    if !saw_message_stop {
        return Err("Anthropic SSE stream ended prematurely without message_stop".into());
    }

    let _ = tx
        .send(StreamEvent::Usage {
            input_tokens,
            output_tokens,
            cached_tokens,
        })
        .await;
    let _ = tx.send(StreamEvent::Done { stop_reason }).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn streams_thinking_text_tool_use_and_sets_cache_control() {
        let server = MockServer::start().await;
        let sse = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":60}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"plan\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Done\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"grep\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"pattern\\\":\\\"foo\\\"}\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":25}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        );
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse),
            )
            .mount(&server)
            .await;

        let cfg = ProviderConfig {
            openai_base_url: String::new(),
            anthropic_base_url: server.uri(),
            api_key: "sk-ant".into(),
            model: "claude-sonnet-5.5".into(),
            max_tokens: 4096,
            thinking_budget: Some(1024),
        };
        let payload = build_anthropic_payload(&cfg, "sys", &[LlmMessage::user_text("hi")], &[]);
        assert_eq!(payload["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(
            payload["messages"][0]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
        assert_eq!(payload["thinking"]["budget_tokens"], 1024);

        let (tx, mut rx) = mpsc::channel(32);
        stream_messages(
            &reqwest::Client::new(),
            &cfg,
            "sys",
            &[LlmMessage::user_text("hi")],
            &[],
            tx,
        )
        .await
        .unwrap();

        let mut events = Vec::new();
        while let Some(e) = rx.recv().await {
            events.push(e);
        }
        assert!(events
            .iter()
            .any(|e| matches!(e, StreamEvent::ThinkingDelta(t) if t == "plan")));
        assert!(events
            .iter()
            .any(|e| matches!(e, StreamEvent::TextDelta(t) if t == "Done")));
        assert!(events.iter().any(|e| matches!(
            e,
            StreamEvent::ToolUse { id, name, input }
            if id == "toolu_1" && name == "grep" && input["pattern"] == "foo"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            StreamEvent::Usage {
                input_tokens: 100,
                output_tokens: 25,
                cached_tokens: 60
            }
        )));
    }

    #[tokio::test]
    async fn rejects_truncated_anthropic_sse_and_stream_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string("event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"half\"}}\n\n"),
            )
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string("event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"overloaded\"}}\n\n"),
            )
            .mount(&server)
            .await;

        let cfg = ProviderConfig {
            openai_base_url: String::new(),
            anthropic_base_url: server.uri(),
            api_key: "sk-ant".into(),
            model: "claude-sonnet-5.5".into(),
            max_tokens: 4096,
            thinking_budget: None,
        };
        let (tx1, _rx1) = mpsc::channel(16);
        assert!(stream_messages(
            &reqwest::Client::new(),
            &cfg,
            "sys",
            &[LlmMessage::user_text("hi")],
            &[],
            tx1,
        )
        .await
        .is_err());

        let (tx2, _rx2) = mpsc::channel(16);
        let err = stream_messages(
            &reqwest::Client::new(),
            &cfg,
            "sys",
            &[LlmMessage::user_text("hi")],
            &[],
            tx2,
        )
        .await
        .unwrap_err();
        assert!(err.contains("overloaded"));
    }

    #[test]
    fn builds_multimodal_anthropic_base64_image_payload() {
        let cfg = ProviderConfig {
            openai_base_url: String::new(),
            anthropic_base_url: "https://apirf.ru/api".into(),
            api_key: "sk-test".into(),
            model: "claude-sonnet-5.5".into(),
            max_tokens: 4096,
            thinking_budget: None,
        };
        let msg = LlmMessage::user_with_images(
            "Describe UI".into(),
            vec![super::super::types::ImageAttachment {
                media_type: "image/jpeg".into(),
                data_base64: "/9j/4AAQ".into(),
                name: Some("ui.jpg".into()),
            }],
        );
        let payload = build_anthropic_payload(&cfg, "sys", &[msg], &[]);
        let content = payload["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["source"]["type"], "base64");
        assert_eq!(content[0]["source"]["media_type"], "image/jpeg");
        assert_eq!(content[0]["source"]["data"], "/9j/4AAQ");
        assert_eq!(content[1]["type"], "text");
    }
}
