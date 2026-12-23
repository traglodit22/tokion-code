//! OpenAI Chat Completions SSE streaming client with multi-chunk tool_call assembly.

use std::collections::BTreeMap;

use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::types::{ContentBlock, LlmMessage, LlmRole, ProviderConfig, StreamEvent, ToolSpec};
use super::{is_retryable_status, retry_backoff, MAX_RETRY_ATTEMPTS, MAX_SSE_BUFFER_BYTES};

pub fn build_openai_payload(
    cfg: &ProviderConfig,
    system_prompt: &str,
    messages: &[LlmMessage],
    tools: &[ToolSpec],
) -> Value {
    let mut oai_msgs: Vec<Value> = Vec::with_capacity(messages.len() + 1);
    if !system_prompt.trim().is_empty() {
        oai_msgs.push(json!({ "role": "system", "content": system_prompt }));
    }
    for m in messages {
        match m.role {
            LlmRole::System => {
                let txt = m.text_content();
                if !txt.is_empty() {
                    oai_msgs.push(json!({ "role": "system", "content": txt }));
                }
            }
            LlmRole::User => {
                let mut text_parts = Vec::new();
                let mut image_parts = Vec::new();
                let mut tool_results = Vec::new();
                for b in &m.blocks {
                    match b {
                        ContentBlock::Text { text } => text_parts.push(text.as_str()),
                        ContentBlock::Image {
                            media_type,
                            data_base64,
                        } => {
                            image_parts.push(json!({
                                "type": "image_url",
                                "image_url": {
                                    "url": format!("data:{media_type};base64,{data_base64}")
                                }
                            }));
                        }
                        ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            ..
                        } => {
                            tool_results.push(json!({
                                "role": "tool",
                                "tool_call_id": tool_use_id,
                                "content": content,
                            }));
                        }
                        _ => {}
                    }
                }
                for tr in tool_results {
                    oai_msgs.push(tr);
                }
                if !image_parts.is_empty() {
                    let mut content = Vec::with_capacity(image_parts.len() + 1);
                    if !text_parts.is_empty() {
                        content.push(json!({ "type": "text", "text": text_parts.join("\n") }));
                    }
                    content.extend(image_parts);
                    oai_msgs.push(json!({ "role": "user", "content": content }));
                } else if !text_parts.is_empty() {
                    oai_msgs.push(json!({ "role": "user", "content": text_parts.join("\n") }));
                }
            }
            LlmRole::Tool => {
                for b in &m.blocks {
                    if let ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        ..
                    } = b
                    {
                        oai_msgs.push(json!({
                            "role": "tool",
                            "tool_call_id": tool_use_id,
                            "content": content,
                        }));
                    }
                }
            }
            LlmRole::Assistant => {
                let mut text = String::new();
                let mut tool_calls = Vec::new();
                for b in &m.blocks {
                    match b {
                        ContentBlock::Text { text: t } => text.push_str(t),
                        ContentBlock::ToolUse { id, name, input } => {
                            tool_calls.push(json!({
                                "id": id,
                                "type": "function",
                                "function": {
                                    "name": name,
                                    "arguments": serde_json::to_string(input).unwrap_or_else(|_| "{}".into()),
                                }
                            }));
                        }
                        ContentBlock::Thinking { .. }
                        | ContentBlock::ToolResult { .. }
                        | ContentBlock::Image { .. } => {}
                    }
                }
                let mut obj = json!({
                    "role": "assistant",
                    "content": if text.is_empty() && !tool_calls.is_empty() { Value::Null } else { json!(text) },
                });
                if !tool_calls.is_empty() {
                    obj["tool_calls"] = Value::Array(tool_calls);
                }
                oai_msgs.push(obj);
            }
        }
    }

    let mut payload = json!({
        "model": cfg.model,
        "messages": oai_msgs,
        "stream": true,
        "stream_options": { "include_usage": true },
        "max_tokens": cfg.max_tokens.max(128),
    });
    if !tools.is_empty() {
        let oai_tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.input_schema,
                    }
                })
            })
            .collect();
        payload["tools"] = Value::Array(oai_tools);
    }
    payload
}

#[derive(Default)]
struct ToolCallAccum {
    id: String,
    name: String,
    args: String,
}

pub async fn stream_chat(
    http: &reqwest::Client,
    cfg: &ProviderConfig,
    system_prompt: &str,
    messages: &[LlmMessage],
    tools: &[ToolSpec],
    tx: mpsc::Sender<StreamEvent>,
) -> Result<(), String> {
    let base = cfg.openai_base_url.trim_end_matches('/');
    if base.is_empty() {
        return Err("OpenAI base URL is empty".into());
    }
    let url = if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    };
    let payload = build_openai_payload(cfg, system_prompt, messages, tools);

    let mut resp_opt = None;
    let mut last_err = String::new();
    for attempt in 0..MAX_RETRY_ATTEMPTS {
        let mut req = http.post(&url).json(&payload);
        let key = cfg.api_key.trim();
        if !key.is_empty() {
            req = req.bearer_auth(key);
        }
        let res = req.send().await;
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
                return Err(format!("OpenAI provider HTTP {status}: {snippet}"));
            }
            Err(e) if attempt + 1 < MAX_RETRY_ATTEMPTS => {
                last_err = e.to_string();
                tokio::time::sleep(retry_backoff(attempt)).await;
            }
            Err(e) => return Err(format!("OpenAI request failed: {e}")),
        }
    }
    let Some(resp) = resp_opt else {
        return Err(format!("OpenAI provider failed after retries: {last_err}"));
    };

    let mut stream = resp.bytes_stream();
    let mut buf = Vec::<u8>::new();
    let mut tool_acc: BTreeMap<usize, ToolCallAccum> = BTreeMap::new();
    let mut stop_reason: Option<String> = None;
    let mut saw_done = false;

    'outer: while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("SSE read error: {e}"))?;
        if buf.len() + chunk.len() > MAX_SSE_BUFFER_BYTES {
            return Err("SSE line buffer exceeded 4 MiB limit".into());
        }
        buf.extend_from_slice(&chunk);

        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let line = line.trim();
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                saw_done = true;
                break 'outer;
            }
            let val = serde_json::from_str::<Value>(data)
                .map_err(|e| format!("malformed OpenAI SSE JSON: {e}"))?;
            if let Some(err) = val.get("error") {
                return Err(format!("OpenAI stream error: {err}"));
            }
            if let Some(usage) = val.get("usage").filter(|v| v.is_object()) {
                let in_tok = usage
                    .get("prompt_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let out_tok = usage
                    .get("completion_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let cached = usage
                    .pointer("/prompt_tokens_details/cached_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let _ = tx
                    .send(StreamEvent::Usage {
                        input_tokens: in_tok,
                        output_tokens: out_tok,
                        cached_tokens: cached,
                    })
                    .await;
            }
            if let Some(choice) = val
                .get("choices")
                .and_then(|c| c.as_array())
                .and_then(|a| a.first())
            {
                if let Some(fr) = choice.get("finish_reason").and_then(|v| v.as_str()) {
                    stop_reason = Some(fr.to_string());
                }
                if let Some(delta) = choice.get("delta") {
                    if let Some(rc) = delta.get("reasoning_content").and_then(|v| v.as_str()) {
                        if !rc.is_empty() {
                            let _ = tx.send(StreamEvent::ThinkingDelta(rc.to_string())).await;
                        }
                    }
                    if let Some(txt) = delta.get("content").and_then(|v| v.as_str()) {
                        if !txt.is_empty() {
                            let _ = tx.send(StreamEvent::TextDelta(txt.to_string())).await;
                        }
                    }
                    if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                        for tc in tcs {
                            let idx =
                                tc.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                            let entry = tool_acc.entry(idx).or_default();
                            if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                                if !id.is_empty() {
                                    entry.id = id.to_string();
                                }
                            }
                            if let Some(name) =
                                tc.pointer("/function/name").and_then(|v| v.as_str())
                            {
                                entry.name.push_str(name);
                            }
                            if let Some(args) =
                                tc.pointer("/function/arguments").and_then(|v| v.as_str())
                            {
                                entry.args.push_str(args);
                            }
                        }
                    }
                }
            }
        }
    }

    if !saw_done && stop_reason.is_none() {
        return Err("OpenAI SSE stream ended prematurely without [DONE] or finish_reason".into());
    }

    for (idx, tc) in tool_acc {
        if tc.name.is_empty() {
            continue;
        }
        let id = if tc.id.is_empty() {
            format!("call_{idx}")
        } else {
            tc.id
        };
        let input: Value = if tc.args.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&tc.args).unwrap_or_else(|_| json!({ "_raw": tc.args }))
        };
        let _ = tx
            .send(StreamEvent::ToolUse {
                id,
                name: tc.name,
                input,
            })
            .await;
    }

    let _ = tx.send(StreamEvent::Done { stop_reason }).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn streams_text_thinking_tool_calls_and_usage() {
        let server = MockServer::start().await;
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hi \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.rs\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":40,\"completion_tokens\":12,\"prompt_tokens_details\":{\"cached_tokens\":10}}}\n\n",
            "data: [DONE]\n\n"
        );
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse),
            )
            .mount(&server)
            .await;

        let cfg = ProviderConfig {
            openai_base_url: server.uri(),
            anthropic_base_url: String::new(),
            api_key: "sk-test".into(),
            model: "gpt-6.2-astra".into(),
            max_tokens: 1024,
            thinking_budget: None,
        };
        let (tx, mut rx) = mpsc::channel(32);
        stream_chat(
            &reqwest::Client::new(),
            &cfg,
            "sys",
            &[LlmMessage::user_text("hello")],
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
            .any(|e| matches!(e, StreamEvent::ThinkingDelta(t) if t == "think ")));
        assert!(events
            .iter()
            .any(|e| matches!(e, StreamEvent::TextDelta(t) if t == "Hi ")));
        assert!(events.iter().any(|e| matches!(
            e,
            StreamEvent::ToolUse { id, name, input }
            if id == "call_1" && name == "read" && input["path"] == "a.rs"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            StreamEvent::Usage {
                input_tokens: 40,
                output_tokens: 12,
                cached_tokens: 10
            }
        )));
    }

    #[tokio::test]
    async fn rejects_truncated_sse_without_done_or_finish_reason() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n",
                    ),
            )
            .mount(&server)
            .await;

        let cfg = ProviderConfig {
            openai_base_url: server.uri(),
            anthropic_base_url: String::new(),
            api_key: "sk-test".into(),
            model: "gpt-6.2-astra".into(),
            max_tokens: 1024,
            thinking_budget: None,
        };
        let (tx, _rx) = mpsc::channel(16);
        let res = stream_chat(
            &reqwest::Client::new(),
            &cfg,
            "sys",
            &[LlmMessage::user_text("hi")],
            &[],
            tx,
        )
        .await;
        assert!(res.is_err());
    }

    #[test]
    fn builds_multimodal_openai_image_url_payload() {
        let cfg = ProviderConfig {
            openai_base_url: "https://apirf.ru/v1".into(),
            anthropic_base_url: String::new(),
            api_key: "sk-test".into(),
            model: "gpt-6.2-astra".into(),
            max_tokens: 1024,
            thinking_budget: None,
        };
        let msg = LlmMessage::user_with_images(
            "What is in this screenshot?".into(),
            vec![super::super::types::ImageAttachment {
                media_type: "image/png".into(),
                data_base64: "iVBORw0KGgo=".into(),
                name: Some("screen.png".into()),
            }],
        );
        let payload = build_openai_payload(&cfg, "sys", &[msg], &[]);
        let content = payload["messages"][1]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "image_url");
        assert_eq!(
            content[1]["image_url"]["url"],
            "data:image/png;base64,iVBORw0KGgo="
        );
    }
}
