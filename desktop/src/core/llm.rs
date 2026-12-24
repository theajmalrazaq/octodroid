//! OpenAI Chat Completions compatible streaming client and the desktop agent loop.

use super::actions;
use super::backend::AgentBackend;
use super::codemode;
use super::config::LlmSettings;
use super::jev::{self, JevChoice, JevDecision, JevInput};
use super::timing::{BackendTiming, StepTiming, TaskTiming, TimingSummary};
use super::ui::{ScreenState, UiNode};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_MAX_STEPS: u32 = 30;
pub const DEFAULT_BLOCK_ACTIONS: u32 = 20;
pub const DEFAULT_BLOCK_OBSERVATIONS: u32 = codemode::MAX_OBSERVATIONS;
pub const DEFAULT_OBSERVATION_NODE_CAP: usize = 60;
pub const DEFAULT_KEEP_OBSERVATIONS: usize = 1;
pub const DEFAULT_KEEP_EXCHANGES: usize = 2;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TaskUsage {
    #[serde(default)]
    pub requests: u64,
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
}

impl TaskUsage {
    pub fn add(&mut self, delta: &TaskUsage) {
        self.requests = self.requests.saturating_add(delta.requests);
        self.prompt_tokens = self.prompt_tokens.saturating_add(delta.prompt_tokens);
        self.completion_tokens = self.completion_tokens.saturating_add(delta.completion_tokens);
        self.total_tokens = self.prompt_tokens.saturating_add(self.completion_tokens);
    }
}

#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
}

impl LlmConfig {
    pub fn from_settings(settings: &LlmSettings) -> Result<Self, String> {
        settings.validate()?;
        Ok(Self {
            base_url: settings.base_url.trim().trim_end_matches('/').to_string(),
            api_key: settings.api_key(),
            model: settings.model.trim().to_string(),
            temperature: settings.temperature,
        })
    }

    pub fn endpoint(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        if base.ends_with("/chat/completions") {
            base.to_string()
        } else {
            format!("{base}/chat/completions")
        }
    }
}

#[derive(Debug, Clone)]
pub enum StreamChunk {
    Content(String),
    Code(String),
}

pub trait LlmClient {
    fn chat(&mut self, body: &Value) -> Result<Value, String>;
    fn chat_stream(
        &mut self,
        body: &Value,
        on_chunk: &mut dyn FnMut(StreamChunk) -> bool,
    ) -> Result<ModelReply, String>;
}

#[derive(Debug, Clone, Default)]
pub struct ModelReply {
    pub thought: String,
    pub tool_name: String,
    pub tool_args: Value,
    pub args_error: Option<String>,
    pub tool_call_id: String,
    pub assistant_message: Value,
    pub usage: TaskUsage,
    pub stream_stopped: bool,
    pub ttft_ms: u64,
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

fn one_line(raw: &str, max: usize) -> String {
    let cleaned = raw.replace(['\n', '\r', '\t'], " ");
    truncate(cleaned.trim(), max)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn extract_stream_code_prefix(raw: &str) -> String {
    let Some(pos) = raw.find("\"code\"") else {
        return String::new();
    };
    let bytes = raw.as_bytes();
    let mut index = pos + 6;
    while index < bytes.len() && bytes[index] != b':' {
        index += 1;
    }
    if index >= bytes.len() {
        return String::new();
    }
    index += 1;
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    if index >= bytes.len() || bytes[index] != b'"' {
        return String::new();
    }
    index += 1;
    let mut out = String::new();
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'"' {
            break;
        }
        if byte == b'\\' {
            if index + 1 >= bytes.len() {
                break;
            }
            let escape = bytes[index + 1];
            match escape {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'b' => out.push('\u{0008}'),
                b'f' => out.push('\u{000C}'),
                b'u' => {
                    if index + 6 > bytes.len() {
                        break;
                    }
                    let hex = &raw[index + 2..index + 6];
                    if let Ok(code) = u32::from_str_radix(hex, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                    index += 6;
                    continue;
                }
                _ => {
                    let ch = raw[index + 1..].chars().next().unwrap_or('\\');
                    out.push(ch);
                    index += 1 + ch.len_utf8();
                    continue;
                }
            }
            index += 2;
            continue;
        }
        let ch = raw[index..].chars().next().unwrap_or('\0');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

fn merge_json_field(dst: &mut Option<Value>, incoming: &Value) {
    match dst {
        Some(existing) if existing.is_object() && incoming.is_object() => {
            merge_json_values(existing, incoming);
        }
        _ => *dst = Some(incoming.clone()),
    }
}

fn merge_json_values(dst: &mut Value, incoming: &Value) {
    if let (Some(dmap), Some(imap)) = (dst.as_object_mut(), incoming.as_object()) {
        for (key, value) in imap {
            match dmap.get_mut(key) {
                Some(existing) if existing.is_object() && value.is_object() => {
                    merge_json_values(existing, value);
                }
                _ => {
                    dmap.insert(key.clone(), value.clone());
                }
            }
        }
    } else {
        *dst = incoming.clone();
    }
}

fn capture_provider_extra(
    source: &Value,
    extra_content: &mut Option<Value>,
    thought_signature: &mut Option<Value>,
) {
    if let Some(extra) = source.get("extra_content") {
        merge_json_field(extra_content, extra);
    }
    if let Some(sig) = source
        .get("thought_signature")
        .or_else(|| source.get("thoughtSignature"))
    {
        merge_json_field(thought_signature, sig);
    }
}

fn http_error_message(status: u16, retry_after: Option<&str>, body: &str) -> String {
    let mut msg = format!("LLM HTTP {status}: {}", truncate(body, 500));
    if let Some(value) = retry_after.map(str::trim).filter(|v| !v.is_empty()) {
        msg.push_str(&format!(" [retry-after={value}]"));
    }
    msg
}

/// True when a provider error is transient and the same model request can be retried
/// after a bounded pause instead of ending the whole agent run.
pub fn is_retryable_llm_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    let http_retryable = [
        "llm http 408",
        "llm http 409",
        "llm http 425",
        "llm http 429",
        "llm http 500",
        "llm http 502",
        "llm http 503",
        "llm http 504",
        "llm http 529",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    if http_retryable {
        return true;
    }
    // Do not retry hard client/auth/model errors even if their prose mentions retry.
    if [
        "llm http 400",
        "llm http 401",
        "llm http 403",
        "llm http 404",
        "llm http 422",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return false;
    }
    [
        "llm request failed",
        "failed reading llm stream",
        "connection reset",
        "connection closed",
        "timed out",
        "timeout",
        "temporarily unavailable",
        "try again later",
        "high demand",
        "overloaded",
        "user_rate_limit_exceeded",
        "rate limit",
        "rate_limit",
        "too many requests",
        "resource_exhausted",
        "quota exceeded",
        "unavailable",
        "bad gateway",
        "service unavailable",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn parse_retry_after_ms(err: &str) -> Option<u64> {
    if let Some(pos) = err.find("[retry-after=") {
        let rest = &err[pos + "[retry-after=".len()..];
        let value = rest.split(']').next().unwrap_or("").trim();
        if let Ok(secs) = value.parse::<f64>() {
            if secs.is_finite() && secs > 0.0 {
                return Some((secs * 1000.0).ceil() as u64);
            }
        }
    }
    let lower = err.to_ascii_lowercase();
    for marker in ["try again in ", "retry in ", "retry after "] {
        if let Some(pos) = lower.find(marker) {
            let rest = &lower[pos + marker.len()..];
            let number: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if let Ok(value) = number.parse::<f64>() {
                if value.is_finite() && value > 0.0 {
                    let tail = &rest[number.len()..];
                    let ms = if tail.trim_start().starts_with("ms") {
                        value
                    } else {
                        value * 1000.0
                    };
                    return Some(ms.ceil() as u64);
                }
            }
        }
    }
    None
}

pub fn retry_delay_ms(err: &str, attempt: u32, base_ms: u64) -> u64 {
    let exp = attempt.saturating_sub(1).min(6);
    let base = base_ms.max(1).saturating_mul(1u64 << exp).min(60_000);
    let hinted = parse_retry_after_ms(err)
        .map(|ms| ms.clamp(500, 180_000))
        .unwrap_or(0);
    base.max(hinted)
}

fn retry_reason(err: &str) -> &'static str {
    let lower = err.to_ascii_lowercase();
    if lower.contains("429")
        || lower.contains("rate_limit")
        || lower.contains("rate limit")
        || lower.contains("too many requests")
        || lower.contains("resource_exhausted")
        || lower.contains("quota")
    {
        "Provider rate limit"
    } else if lower.contains("503")
        || lower.contains("high demand")
        || lower.contains("unavailable")
        || lower.contains("overloaded")
    {
        "Provider busy"
    } else {
        "Provider connection issue"
    }
}

fn sleep_cancelable(ms: u64, cancel: &AtomicBool) -> bool {
    let mut remaining = Duration::from_millis(ms);
    let slice = Duration::from_millis(100);
    while !remaining.is_zero() {
        if cancel.load(Ordering::SeqCst) {
            return false;
        }
        let step = remaining.min(slice);
        std::thread::sleep(step);
        remaining = remaining.saturating_sub(step);
    }
    !cancel.load(Ordering::SeqCst)
}

pub struct OpenAiLlm {
    pub cfg: LlmConfig,
    agent: ureq::Agent,
}

impl OpenAiLlm {
    pub fn new(cfg: LlmConfig) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(180))
            .timeout_write(Duration::from_secs(30))
            .build();
        Self { cfg, agent }
    }

    fn auth_header(&self) -> Option<String> {
        let key = self.cfg.api_key.trim();
        (!key.is_empty()).then(|| format!("Bearer {key}"))
    }
}

impl LlmClient for OpenAiLlm {
    fn chat(&mut self, body: &Value) -> Result<Value, String> {
        let endpoint = self.cfg.endpoint();
        let payload = serde_json::to_string(body).map_err(|e| e.to_string())?;
        let mut req = self
            .agent
            .post(&endpoint)
            .set("Content-Type", "application/json");
        if let Some(auth) = self.auth_header() {
            req = req.set("Authorization", &auth);
        }
        let resp = req.send_string(&payload);
        let response = match resp {
            Ok(r) => r,
            Err(ureq::Error::Status(_code, r)) => r,
            Err(ureq::Error::Transport(e)) => return Err(format!("LLM request failed: {e}")),
        };
        let status = response.status();
        let retry_after = response.header("Retry-After").map(str::to_string);
        let text = response
            .into_string()
            .map_err(|e| format!("Failed reading LLM response: {e}"))?;
        if status >= 400 {
            return Err(http_error_message(status, retry_after.as_deref(), &text));
        }
        let value: Value =
            serde_json::from_str(&text).map_err(|e| format!("Invalid LLM JSON response: {e}"))?;
        if let Some(err) = value.get("error") {
            return Err(format!("LLM error: {}", truncate(&err.to_string(), 500)));
        }
        Ok(value)
    }

    fn chat_stream(
        &mut self,
        body: &Value,
        on_chunk: &mut dyn FnMut(StreamChunk) -> bool,
    ) -> Result<ModelReply, String> {
        let endpoint = self.cfg.endpoint();
        let mut stream_body = body.clone();
        if let Some(obj) = stream_body.as_object_mut() {
            obj.insert("stream".to_string(), json!(true));
            obj.insert("stream_options".to_string(), json!({ "include_usage": true }));
        }
        let payload = serde_json::to_string(&stream_body).map_err(|e| e.to_string())?;
        let mut req = self
            .agent
            .post(&endpoint)
            .set("Content-Type", "application/json")
            .set("Accept", "text/event-stream");
        if let Some(auth) = self.auth_header() {
            req = req.set("Authorization", &auth);
        }
        let resp = req.send_string(&payload);
        let response = match resp {
            Ok(r) => r,
            Err(ureq::Error::Status(_code, r)) => r,
            Err(ureq::Error::Transport(e)) => return Err(format!("LLM request failed: {e}")),
        };
        let status = response.status();
        if status >= 400 {
            let retry_after = response.header("Retry-After").map(str::to_string);
            let text = response.into_string().unwrap_or_default();
            return Err(http_error_message(status, retry_after.as_deref(), &text));
        }

        let stream_started = Instant::now();
        let mut first_chunk_at: Option<Instant> = None;
        let mut content = String::new();
        let mut tool_id = String::new();
        let mut tool_name = String::new();
        let mut raw_args = String::new();
        let mut tool_extra_content: Option<Value> = None;
        let mut tool_thought_signature: Option<Value> = None;
        let mut message_extra_content: Option<Value> = None;
        let mut message_thought_signature: Option<Value> = None;
        let mut prompt_tokens = 0u64;
        let mut completion_tokens = 0u64;
        let mut code_seen = 0usize;
        let mut stopped = false;
        let mut reader = BufReader::new(response.into_reader());
        let mut line = String::new();
        'stream: loop {
            line.clear();
            let read = reader
                .read_line(&mut line)
                .map_err(|e| format!("Failed reading LLM stream: {e}"))?;
            if read == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() || trimmed.starts_with(':') {
                continue;
            }
            let Some(data) = trimmed.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim_start();
            if data == "[DONE]" {
                break;
            }
            let value: Value = serde_json::from_str(data)
                .map_err(|e| format!("Invalid LLM stream JSON: {e}"))?;
            if let Some(err) = value.get("error") {
                return Err(format!("LLM error: {}", truncate(&err.to_string(), 500)));
            }
            if let Some(usage) = value.get("usage") {
                if let Some(found) = usage.get("prompt_tokens").and_then(Value::as_u64) {
                    prompt_tokens = found;
                }
                if let Some(found) = usage.get("completion_tokens").and_then(Value::as_u64) {
                    completion_tokens = found;
                }
            }
            let choice = value
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|items| items.first());
            let Some(delta) = choice.and_then(|c| c.get("delta")) else {
                continue;
            };
            capture_provider_extra(
                delta,
                &mut message_extra_content,
                &mut message_thought_signature,
            );
            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                if !text.is_empty() {
                    if first_chunk_at.is_none() {
                        first_chunk_at = Some(Instant::now());
                    }
                    content.push_str(text);
                    if !on_chunk(StreamChunk::Content(text.to_string())) {
                        stopped = true;
                        break 'stream;
                    }
                }
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    if call.get("index").and_then(Value::as_u64).unwrap_or(0) != 0 {
                        continue;
                    }
                    if first_chunk_at.is_none() {
                        first_chunk_at = Some(Instant::now());
                    }
                    if let Some(id) = call.get("id").and_then(Value::as_str) {
                        tool_id.push_str(id);
                    }
                    capture_provider_extra(
                        call,
                        &mut tool_extra_content,
                        &mut tool_thought_signature,
                    );
                    let Some(function) = call.get("function") else {
                        continue;
                    };
                    capture_provider_extra(
                        function,
                        &mut tool_extra_content,
                        &mut tool_thought_signature,
                    );
                    if let Some(name) = function.get("name").and_then(Value::as_str) {
                        tool_name.push_str(name);
                    }
                    if let Some(fragment) = function.get("arguments").and_then(Value::as_str) {
                        raw_args.push_str(fragment);
                        if tool_name.is_empty() || tool_name == "run_code" {
                            let prefix = extract_stream_code_prefix(&raw_args);
                            let total_chars = prefix.chars().count();
                            if total_chars > code_seen {
                                if first_chunk_at.is_none() {
                                    first_chunk_at = Some(Instant::now());
                                }
                                let delta_text: String =
                                    prefix.chars().skip(code_seen).collect();
                                code_seen = total_chars;
                                if !on_chunk(StreamChunk::Code(delta_text)) {
                                    stopped = true;
                                    break 'stream;
                                }
                            }
                        }
                    }
                }
            }
        }
        drop(reader);
        let parsed_args = serde_json::from_str::<Value>(&raw_args).ok();
        let tool_args = match parsed_args {
            Some(value) if value.is_object() => value,
            _ if tool_name == "run_code" => {
                json!({ "code": extract_stream_code_prefix(&raw_args) })
            }
            _ => return Err("Streamed tool arguments were not valid JSON".to_string()),
        };
        let tool_call_id = if tool_id.is_empty() {
            format!("call_stream_{}", now_ms())
        } else {
            tool_id
        };
        let call_name = if tool_name.is_empty() {
            "run_code".to_string()
        } else {
            tool_name
        };
        let mut tool_call = json!({
            "id": tool_call_id,
            "type": "function",
            "function": {
                "name": call_name,
                "arguments": tool_args.to_string(),
            }
        });
        // Gemini 3+ (OpenAI compatibility) requires echoing thought signatures on
        // assistant tool calls. Fall back to the documented skip sentinel for Gemini
        // endpoints if the gateway did not surface a signature.
        if tool_extra_content.is_none()
            && tool_thought_signature.is_none()
            && (self.cfg.base_url.to_lowercase().contains("generativelanguage.googleapis.com")
                || self.cfg.model.to_lowercase().contains("gemini"))
        {
            tool_extra_content = Some(json!({
                "google": { "thought_signature": "skip_thought_signature_validator" }
            }));
        }
        if let Some(extra) = tool_extra_content {
            tool_call["extra_content"] = extra;
        }
        if let Some(sig) = tool_thought_signature {
            tool_call["thought_signature"] = sig;
        }
        let mut message = json!({
            "role": "assistant",
            "content": content,
            "tool_calls": [tool_call]
        });
        if let Some(extra) = message_extra_content {
            message["extra_content"] = extra;
        }
        if let Some(sig) = message_thought_signature {
            message["thought_signature"] = sig;
        }
        let response = json!({
            "choices": [{ "message": message }],
            "usage": {
                "prompt_tokens": prompt_tokens,
                "completion_tokens": completion_tokens,
            }
        });
        let mut reply = parse_model_reply(&response)?;
        reply.stream_stopped = stopped;
        reply.ttft_ms = first_chunk_at
            .map(|at| at.duration_since(stream_started).as_millis() as u64)
            .unwrap_or(0);
        Ok(reply)
    }
}

// ---------------------------------------------------------------------------
// Observation formatting (ported from the original agent loop)
// ---------------------------------------------------------------------------

fn node_flags(node: &UiNode) -> String {
    let mut flags = Vec::new();
    if node.clickable {
        flags.push("clickable");
    }
    if node.editable {
        flags.push("editable");
    }
    if node.scrollable {
        flags.push("scrollable");
    }
    if node.focused {
        flags.push("focused");
    }
    if let Some(checked) = node.checked {
        flags.push(if checked { "checked" } else { "unchecked" });
    }
    if flags.is_empty() {
        String::new()
    } else {
        format!(" [{}]", flags.join(","))
    }
}

fn format_node_line(node: &UiNode) -> String {
    let label = node.combined_label();
    let res = if node.res_id.is_empty() {
        String::new()
    } else {
        format!(" id={}", node.res_id)
    };
    let source = if node.source.trim().is_empty() {
        "tree"
    } else {
        node.source.trim()
    };
    let source_tag = if source == "tree" {
        String::new()
    } else {
        match node.confidence {
            Some(conf) => format!(" [{} {:.2}]", source, conf),
            None => format!(" [{}]", source),
        }
    };
    format!(
        "[{}] {} \"{}\"{}{}{}",
        node.id,
        node.short_class(),
        one_line(&label, 60).replace('"', "'"),
        res,
        node_flags(node),
        source_tag
    )
}

fn node_signature(node: &UiNode) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{:?}|{}|{:?}",
        node.short_class(),
        node.combined_label(),
        node.res_id,
        node.clickable,
        node.editable,
        node.scrollable,
        node.focused,
        node.checked,
        node.source,
        node.confidence
    )
}

fn is_modal_node(node: &UiNode) -> bool {
    let cls = node.cls.to_lowercase();
    let res_id = node.res_id.to_lowercase();
    for token in ["alertdialog", "dialog", "bottomsheet", "popupwindow"] {
        if cls.contains(token) || res_id.contains(token) {
            return true;
        }
    }
    false
}

fn bounds_contain(outer: (i32, i32, i32, i32), node: &UiNode) -> bool {
    node.bounds.left >= outer.0
        && node.bounds.top >= outer.1
        && node.bounds.right <= outer.2
        && node.bounds.bottom <= outer.3
}

fn modal_bounds(state: &ScreenState) -> Option<(i32, i32, i32, i32)> {
    let mut best: Option<((i32, i32, i32, i32), i64)> = None;
    for node in &state.nodes {
        if !is_modal_node(node) {
            continue;
        }
        let b = &node.bounds;
        let area = i64::from((b.right - b.left).max(0)) * i64::from((b.bottom - b.top).max(0));
        let bounds = (b.left, b.top, b.right, b.bottom);
        if best.map(|found| area > found.1).unwrap_or(true) {
            best = Some((bounds, area));
        }
    }
    best.map(|found| found.0)
}

pub fn format_observation(state: &ScreenState) -> String {
    format_observation_with_cap(state, DEFAULT_OBSERVATION_NODE_CAP)
}

pub fn format_observation_with_cap(state: &ScreenState, cap: usize) -> String {
    let modal = modal_bounds(state);
    let mut groups: Vec<(&UiNode, usize)> = Vec::new();
    let mut candidates = 0usize;
    let mut last_sig = String::new();
    for node in &state.nodes {
        if let Some(bounds) = modal {
            if !bounds_contain(bounds, node) {
                continue;
            }
        }
        let label = node.combined_label();
        if label.trim().is_empty() && !node.is_interactive() {
            continue;
        }
        candidates += 1;
        let sig = node_signature(node);
        if sig == last_sig {
            if let Some(last) = groups.last_mut() {
                last.1 += 1;
                continue;
            }
        }
        groups.push((node, 1));
        last_sig = sig;
    }
    let mut out = format!(
        "Current screen: package={} size={}x{} visibleNodes={}\n",
        if state.package_name.is_empty() {
            "unknown"
        } else {
            &state.package_name
        },
        state.screen_width,
        state.screen_height,
        candidates
    );
    let mut shown = 0usize;
    for (node, count) in groups {
        if shown >= cap {
            out.push_str(&format!(
                "... ({} more nodes not shown)\n",
                candidates.saturating_sub(shown)
            ));
            break;
        }
        out.push_str(&format_node_line(node));
        if count > 1 {
            out.push_str(&format!(" ... x {count}"));
        }
        out.push('\n');
        shown += count;
    }
    out.trim_end().to_string()
}

pub fn format_diff(prev: &ScreenState, curr: &ScreenState) -> String {
    format_diff_with_cap(prev, curr, DEFAULT_OBSERVATION_NODE_CAP)
}

pub fn format_diff_with_cap(prev: &ScreenState, curr: &ScreenState, cap: usize) -> String {
    let mut prev_by_id: BTreeMap<u32, &UiNode> = BTreeMap::new();
    for node in &prev.nodes {
        prev_by_id.insert(node.id, node);
    }
    let mut curr_ids: BTreeMap<u32, bool> = BTreeMap::new();
    let mut added: Vec<&UiNode> = Vec::new();
    let mut changed: Vec<&UiNode> = Vec::new();
    let mut unchanged = 0usize;
    for node in &curr.nodes {
        curr_ids.insert(node.id, true);
        if let Some(old) = prev_by_id.get(&node.id) {
            if node_signature(old) == node_signature(node) {
                unchanged += 1;
            } else {
                changed.push(node);
            }
        } else {
            added.push(node);
        }
    }
    let mut removed: Vec<&UiNode> = Vec::new();
    for node in &prev.nodes {
        if !curr_ids.contains_key(&node.id) {
            removed.push(node);
        }
    }
    let total = prev.nodes.len().max(curr.nodes.len());
    let changed_total = added.len() + removed.len() + changed.len();
    if total > 0 && changed_total * 100 > total * 60 {
        return format_observation_with_cap(curr, cap);
    }
    let mut out = format!(
        "Screen diff: package={} nodes={} added={} removed={} changed={} unchanged={}\n",
        if curr.package_name.is_empty() {
            "unknown"
        } else {
            &curr.package_name
        },
        curr.nodes.len(),
        added.len(),
        removed.len(),
        changed.len(),
        unchanged
    );
    let mut lines = 0usize;
    let all = added.len() + removed.len() + changed.len();
    for node in added {
        if lines >= cap {
            break;
        }
        out.push_str(&format!("+ {}\n", format_node_line(node)));
        lines += 1;
    }
    for node in removed {
        if lines >= cap {
            break;
        }
        out.push_str(&format!("- {}\n", format_node_line(node)));
        lines += 1;
    }
    for node in changed {
        if lines >= cap {
            break;
        }
        out.push_str(&format!("~ {}\n", format_node_line(node)));
        lines += 1;
    }
    if lines < all {
        out.push_str(&format!("... ({} more changes not shown)\n", all - lines));
    }
    out.trim_end().to_string()
}

// ---------------------------------------------------------------------------
// Tool definitions and model response parsing
// ---------------------------------------------------------------------------

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "actions",
                "description": "Run 1-12 deterministic AndroidControl-style actions in order, fail-fast. Prefer 4-10 actions per call whenever the sequence is predictable from the current screen; every extra model turn costs another API request and quota. Batch sequences like open_app -> wait_for_text -> click -> input_text -> press -> wait_for_text in one call. Only return a single action when the next step depends on new UI. The actions execute in one batched /act request; the tool result includes the fresh compact screen after execution — act directly from it instead of calling look. Use node ids from the latest screen (e.g. \"#12\") or visible labels (e.g. \"Display\", \"btn:Save\", \"id:search\", \"ocr:Sign in\").",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "actions": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 12,
                            "description": "Ordered actions to execute now. Prefer 4-10 predictable actions per call to minimize model API requests; stops on first failure.",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "action": {
                                        "type": "string",
                                        "enum": [
                                            "click",
                                            "long_press",
                                            "scroll",
                                            "scroll_to",
                                            "open_app",
                                            "input_text",
                                            "navigate_home",
                                            "navigate_back",
                                            "press",
                                            "wait",
                                            "wait_for_text",
                                            "wait_gone",
                                            "tap",
                                            "drag",
                                            "open_url",
                                            "dismiss",
                                            "hide_keyboard",
                                            "ask_human"
                                        ],
                                        "description": "Deterministic action name."
                                    },
                                    "target": {
                                        "type": "string",
                                        "description": "Node selector for click/long_press/input_text/scroll_to/wait_for_text/wait_gone, or the app name for open_app. Accepts '#12', '12', a visible label like 'Display', or selectors like 'btn:Save', 'id:search', 'ocr:Settings', 'edit:below:Email'."
                                    },
                                    "text": {
                                        "type": "string",
                                        "description": "Text for input_text (or URL for open_url)."
                                    },
                                    "direction": {
                                        "type": "string",
                                        "enum": ["up", "down"],
                                        "description": "Scroll direction for scroll/scroll_to (default down)."
                                    },
                                    "timeout_ms": {
                                        "type": "integer",
                                        "description": "Milliseconds for wait, wait_for_text, wait_gone (defaults: wait 500, wait_for_text 5000)."
                                    },
                                    "x": { "type": "number", "description": "Tap X coordinate in pixels (or 0-100 percent when percent=true)." },
                                    "y": { "type": "number", "description": "Tap Y coordinate in pixels (or 0-100 percent when percent=true)." },
                                    "percent": { "type": "boolean", "description": "Treat tap x/y as 0-100 screen percentages." },
                                    "path": { "type": "string", "description": "Drag path 'x1,y1;x2,y2;...' in screen pixels." },
                                    "duration_ms": { "type": "integer", "description": "Drag duration in milliseconds." },
                                    "reason": { "type": "string", "description": "Reason shown to the human for ask_human." }
                                },
                                "required": ["action"]
                            }
                        }
                    },
                    "required": ["actions"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "look",
                "description": "Expensive fallback: request a fresh full-screen observation. Actions results already include the current screen, so call look only when that screen is missing/unusable, after a surprise transition, or when OCR is explicitly needed with mode='ocr'. Avoid calling look after every action.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "mode": {
                            "type": "string",
                            "enum": ["full", "ocr"],
                            "description": "full = current screen tree/diff baseline; ocr = force OCR pass."
                        }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "complete",
                "description": "Finish the task with a concise result message.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "success": { "type": "boolean" },
                        "message": { "type": "string" }
                    },
                    "required": ["success", "message"]
                }
            }
        }),
    ]
}

fn arg_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(|v| {
        v.as_bool()
            .or_else(|| v.as_str().map(|s| s.eq_ignore_ascii_case("true")))
    })
}

fn content_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

pub fn parse_model_usage(resp: &Value) -> TaskUsage {
    let u = resp.get("usage").cloned().unwrap_or(Value::Null);
    let prompt = u
        .get("prompt_tokens")
        .or_else(|| u.get("input_tokens"))
        .or_else(|| u.get("promptTokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let completion = u
        .get("completion_tokens")
        .or_else(|| u.get("output_tokens"))
        .or_else(|| u.get("completionTokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    TaskUsage {
        requests: 1,
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: prompt.saturating_add(completion),
    }
}

pub fn parse_model_reply(resp: &Value) -> Result<ModelReply, String> {
    if let Some(err) = resp.get("error") {
        return Err(format!("LLM error: {}", truncate(&err.to_string(), 500)));
    }
    let choice = resp
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .ok_or_else(|| "LLM response missing choices[0]".to_string())?;
    let message = choice
        .get("message")
        .ok_or_else(|| "LLM response missing message".to_string())?
        .clone();
    let thought = content_text(&message);
    let tool_calls = message
        .get("tool_calls")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let Some(tc) = tool_calls.first() else {
        return Err(format!(
            "Model returned no tool call (content: {})",
            truncate(&thought, 200)
        ));
    };
    let func = tc.get("function").cloned().unwrap_or(Value::Null);
    let tool_name = func
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if tool_name.is_empty() {
        return Err("Model tool call has no name".to_string());
    }
    let raw_args = func.get("arguments");
    let (tool_args, args_error) = match raw_args {
        Some(Value::String(s)) if s.trim().is_empty() => (json!({}), None),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(v) if v.is_object() => (v, None),
            Ok(_) => (
                json!({}),
                Some("Tool arguments must be a JSON object".to_string()),
            ),
            Err(e) => (
                json!({}),
                Some(format!("Invalid tool arguments JSON: {e}")),
            ),
        },
        Some(Value::Object(_)) => (raw_args.cloned().unwrap_or(json!({})), None),
        None => (json!({}), None),
        Some(_) => (
            json!({}),
            Some("Tool arguments must be a JSON object".to_string()),
        ),
    };
    let tool_call_id = tc
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("call_{}", now_ms()));
    let usage = parse_model_usage(resp);
    Ok(ModelReply {
        thought,
        tool_name,
        tool_args,
        args_error,
        tool_call_id,
        assistant_message: message,
        usage,
        stream_stopped: false,
        ttft_ms: 0,
    })
}

// ---------------------------------------------------------------------------
// Message history maintenance
// ---------------------------------------------------------------------------

fn message_text(msg: &Value) -> String {
    match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn is_summary_message(msg: &Value) -> bool {
    msg.get("role").and_then(Value::as_str) == Some("user")
        && message_text(msg).starts_with("Earlier steps:")
}

fn is_observation_message(msg: &Value) -> bool {
    msg.get("role").and_then(Value::as_str) == Some("user")
        && message_text(msg).starts_with("Step ")
}

fn summarize_tool_text(content: &str) -> String {
    one_line(content, 160)
}

fn prune_agent_messages(
    messages: &mut Vec<Value>,
    keep_observations: usize,
    keep_exchanges: usize,
) {
    // Keep only the newest complete rounds (observation + assistant/tool exchange) so the
    // prompt stays small and every assistant tool call keeps its matching tool result.
    let keep_rounds = keep_observations.max(keep_exchanges).max(1);
    let mut summary_lines: Vec<String> = Vec::new();
    let mut rest: Vec<Value> = Vec::with_capacity(messages.len());
    for msg in messages.drain(..) {
        if is_summary_message(&msg) {
            let text = message_text(&msg);
            for line in text.lines().skip(1) {
                let line = line.trim();
                if !line.is_empty() {
                    summary_lines.push(line.to_string());
                }
            }
        } else {
            rest.push(msg);
        }
    }

    let obs_indices: Vec<usize> = rest
        .iter()
        .enumerate()
        .filter(|(_, m)| is_observation_message(m))
        .map(|(i, _)| i)
        .collect();
    if obs_indices.len() <= keep_rounds {
        *messages = rest;
        return;
    }

    let preamble_end = obs_indices[0];
    let keep_start = obs_indices[obs_indices.len() - keep_rounds];
    for msg in &rest[preamble_end..keep_start] {
        if msg.get("role").and_then(Value::as_str) == Some("tool") {
            let text = message_text(msg);
            summary_lines.push(format!("- tool result: {}", summarize_tool_text(&text)));
        }
    }
    if summary_lines.len() > 30 {
        let drain_to = summary_lines.len() - 30;
        summary_lines.drain(0..drain_to);
    }

    let mut out: Vec<Value> = rest[..preamble_end].to_vec();
    if !summary_lines.is_empty() {
        out.push(json!({
            "role": "user",
            "content": format!("Earlier steps:\n{}", summary_lines.join("\n")),
        }));
    }
    out.extend_from_slice(&rest[keep_start..]);
    *messages = out;
}

fn build_goal_message(task: &str, context: Option<&str>) -> Value {
    let mut content = format!(
        "Task goal:\n{task}\n\nWork straight through with as few model calls as possible: put 4-10 predictable actions in each actions call (up to 12), and only split when the next action depends on new UI. When finished, call complete(success, message)."
    );
    if let Some(ctx) = context.map(str::trim).filter(|c| !c.is_empty()) {
        content.push_str("\n\nPrevious attempt context:\n");
        content.push_str(ctx);
    }
    json!({ "role": "user", "content": content })
}

/// Return true only when the accessibility tree is empty/sparse or contains a canvas-like view
/// where a screenshot actually adds information beyond the AX hierarchy.
fn screen_needs_vision(state: &ScreenState) -> bool {
    if state.nodes.is_empty() {
        return true;
    }
    let meaningful = state
        .nodes
        .iter()
        .filter(|n| {
            let has_label = !n.label.trim().is_empty() || !n.desc.trim().is_empty();
            has_label || n.clickable || n.editable
        })
        .count();
    if meaningful < 4 {
        return true;
    }
    let has_opaque_surface = state.nodes.iter().any(|n| {
        let cls = n.cls.to_lowercase();
        cls.contains("surfaceview")
            || cls.contains("glsurfaceview")
            || cls.contains("textureview")
            || cls.contains("flutterview")
            || cls.contains("unityplayer")
    });
    if has_opaque_surface && meaningful < 12 {
        return true;
    }
    false
}

fn observation_message(step: u32, text: &str, vision_image: Option<String>) -> Value {
    let label = format!("Step {step} UI state:\n{text}");
    match vision_image {
        Some(url) => json!({
            "role": "user",
            "content": [
                { "type": "text", "text": label },
                { "type": "image_url", "image_url": { "url": url } }
            ]
        }),
        None => json!({ "role": "user", "content": label }),
    }
}

// ---------------------------------------------------------------------------
// Agent loop
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub system_prompt: String,
    pub max_steps: u32,
    pub vision: bool,
    pub fast_ocr: bool,
    pub batch: bool,
    pub block_actions: u32,
    pub block_observations: u32,
    pub keep_observations: usize,
    pub keep_exchanges: usize,
    pub context: Option<String>,
    pub temperature: f32,
    pub retry_max: u32,
    pub retry_base_ms: u64,
    pub known_apps: Vec<String>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            system_prompt: String::new(),
            max_steps: DEFAULT_MAX_STEPS,
            vision: false,
            fast_ocr: true,
            batch: false,
            block_actions: DEFAULT_BLOCK_ACTIONS,
            block_observations: DEFAULT_BLOCK_OBSERVATIONS,
            keep_observations: DEFAULT_KEEP_OBSERVATIONS,
            keep_exchanges: DEFAULT_KEEP_EXCHANGES,
            context: None,
            temperature: 0.0,
            retry_max: 7,
            retry_base_ms: 4000,
            known_apps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub status: String,
    pub success: Option<bool>,
    pub message: String,
    pub error: Option<String>,
    pub steps: u32,
    pub actions: u32,
    pub llm_ms: u64,
    pub usage: TaskUsage,
    pub timing: TaskTiming,
    pub wall_ms: u64,
}

#[derive(Debug, Clone)]
pub enum AgentEvent {
    Started { goal: String, model: String },
    Step { step: u32 },
    Phase { phase: String },
    ThoughtDelta { text: String },
    CodeDelta { text: String },
    Thought { text: String },
    CodeResult {
        step: u32,
        code: String,
        ok: bool,
        error: Option<String>,
        failed_statement: Option<String>,
        logs: Vec<Value>,
        actions: Vec<codemode::ActionRecord>,
        observations: u32,
        exec_ms: u64,
        streamed: bool,
        completed: Option<(bool, String)>,
    },
    Observation { text: String },
    Timing { sample: StepTiming, summary: TimingSummary },
    Complete { success: bool, message: String },
    Error { message: String },
    Cancelled,
    Finished { summary: RunSummary },
}

struct ActionBatchExec {
    outcome: actions::BatchOutcome,
    timing: BackendTiming,
    after_state: Option<ScreenState>,
    pending_shot: Option<Vec<u8>>,
    screen_text: String,
    result_json: Value,
}

fn run_action_batch(
    backend: &mut dyn AgentBackend,
    raw_actions: &[Value],
    state: &ScreenState,
    step: u32,
    options: &RunOptions,
    on_event: &mut dyn FnMut(AgentEvent),
) -> Result<ActionBatchExec, String> {
    on_event(AgentEvent::Phase {
        phase: "Running actions".to_string(),
    });
    let exec_started = Instant::now();
    let outcome = actions::execute_actions_with_state(backend, raw_actions, Some(state))?;
    let exec_ms = exec_started.elapsed().as_millis() as u64;
    let timing = backend.take_timing();
    let display = serde_json::to_string_pretty(&json!({ "actions": raw_actions }))
        .unwrap_or_else(|_| json!({ "actions": raw_actions }).to_string());
    on_event(AgentEvent::CodeResult {
        step,
        code: display,
        ok: outcome.ok,
        error: outcome.error.clone(),
        failed_statement: outcome.failed_action.clone(),
        logs: Vec::new(),
        actions: outcome.records.clone(),
        observations: 1,
        exec_ms,
        streamed: false,
        completed: None,
    });
    on_event(AgentEvent::Phase {
        phase: "Observing result".to_string(),
    });
    // Reuse the structured screen state already returned by /act when available,
    // falling back to a fresh observe() only when /act did not provide one.
    let after_result = match backend.take_last_state() {
        Some(after) => {
            let shot = if options.vision && screen_needs_vision(&after) {
                backend.screenshot().ok()
            } else {
                None
            };
            Ok((after, shot))
        }
        None => backend.observe().map(|after| {
            let shot = if options.vision && screen_needs_vision(&after) {
                backend.screenshot().ok()
            } else {
                None
            };
            (after, shot)
        }),
    };
    let mut after_state = None;
    let mut pending_shot = None;
    let screen_text = match after_result {
        Ok((after, shot)) => {
            let compact = format_observation_with_cap(&after, 45);
            after_state = Some(after);
            pending_shot = shot;
            compact
        }
        Err(e) => format!("<observation failed: {e}>"),
    };
    let compact_results: Vec<Value> = outcome
        .records
        .iter()
        .map(|record| {
            json!({
                "action": record.step,
                "ok": record.result.get("ok"),
                "code": record.result.get("code"),
                "error": record.result.get("error"),
            })
        })
        .collect();
    let result_json = json!({
        "ok": outcome.ok,
        "error": outcome.error,
        "failedAction": outcome.failed_action,
        "results": compact_results,
        "actions": outcome.actions_count,
        "screen": screen_text,
    });
    Ok(ActionBatchExec {
        outcome,
        timing,
        after_state,
        pending_shot,
        screen_text,
        result_json,
    })
}

/// Run the observe -> model -> act loop until completion, failure, cancellation, or max steps.
pub fn run_agent(
    goal: &str,
    backend: &mut dyn AgentBackend,
    llm: &mut dyn LlmClient,
    model_name: &str,
    options: &RunOptions,
    cancel: Arc<AtomicBool>,
    on_event: &mut dyn FnMut(AgentEvent),
) -> RunSummary {
    run_agent_with_decision(goal, backend, llm, model_name, options, cancel, on_event, None)
}

/// Same agent loop as [`run_agent`], optionally with a TypeSafe Jev typed decision
/// model choosing the next action. Jev delegates back to the planner LLM when typing,
/// planning, confidence fallback, or errors require it.
pub fn run_agent_with_decision(
    goal: &str,
    backend: &mut dyn AgentBackend,
    llm: &mut dyn LlmClient,
    model_name: &str,
    options: &RunOptions,
    cancel: Arc<AtomicBool>,
    on_event: &mut dyn FnMut(AgentEvent),
    mut jev_client: Option<&mut dyn jev::JevClient>,
) -> RunSummary {
    let started_at = Instant::now();
    let started_at_ms = now_ms();
    let max_steps = if options.max_steps == 0 {
        DEFAULT_MAX_STEPS
    } else {
        options.max_steps
    };
    let total_cap = max_steps.max(1).saturating_mul(15);
    let block_actions = options.block_actions.max(1);
    let keep_observations = options.keep_observations.max(1);
    let keep_exchanges = options.keep_exchanges.max(1);

    on_event(AgentEvent::Started {
        goal: goal.to_string(),
        model: model_name.to_string(),
    });

    let tools = tool_definitions();
    let mut messages = vec![
        json!({ "role": "system", "content": options.system_prompt }),
        build_goal_message(goal, options.context.as_deref()),
    ];
    let mut jev_memory: Vec<String> = Vec::new();
    let mut prev_state: Option<ScreenState> = None;
    let mut pending_state: Option<ScreenState> = None;
    let mut pending_shot: Option<Vec<u8>> = None;
    let mut pending_observation: Option<String> = None;
    let mut steps = 0u32;
    let mut actions = 0u32;
    let mut llm_ms = 0u64;
    let mut usage = TaskUsage::default();
    let mut timing = TaskTiming::default();
    let mut final_status = "failed".to_string();
    let mut final_success: Option<bool> = None;
    let mut final_message = String::new();
    let mut final_error: Option<String> = None;

    'run: loop {
        if cancel.load(Ordering::SeqCst) {
            final_status = "cancelled".to_string();
            final_success = Some(false);
            final_message = "Run cancelled".to_string();
            on_event(AgentEvent::Cancelled);
            break 'run;
        }
        if max_steps > 0 && steps >= max_steps {
            let msg = format!("Maximum steps reached ({max_steps})");
            final_status = "failed".to_string();
            final_success = Some(false);
            final_message = msg.clone();
            final_error = Some(msg.clone());
            on_event(AgentEvent::Error { message: msg });
            break 'run;
        }

        let step_started = Instant::now();
        let _ = backend.take_timing();
        let step_number = steps + 1;
        on_event(AgentEvent::Step { step: step_number });
        on_event(AgentEvent::Phase {
            phase: "Observing screen".to_string(),
        });

        let (state, shot_bytes) = if let Some(cached) = pending_state.take() {
            (cached, pending_shot.take().unwrap_or_default())
        } else {
            // AX-first: observe the accessibility tree without grabbing a screenshot,
            // and only fetch an image when the tree is sparse/opaque and vision is enabled.
            match backend.observe() {
                Ok(state) => {
                    let bytes = if options.vision && screen_needs_vision(&state) {
                        backend.screenshot().unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    (state, bytes)
                }
                Err(e) => {
                    let msg = format!("Observation failed: {e}");
                    final_error = Some(msg.clone());
                    final_message = msg.clone();
                    on_event(AgentEvent::Error { message: msg });
                    break 'run;
                }
            }
        };
        let carried_observation = pending_observation.take();
        let observation = match &carried_observation {
            Some(text) => text.clone(),
            None => match &prev_state {
                Some(previous) => format_diff(previous, &state),
                None => format_observation(&state),
            },
        };
        prev_state = Some(state.clone());
        if carried_observation.is_none() {
            on_event(AgentEvent::Observation {
                text: observation.clone(),
            });
        }

        let vision_image = if options.vision && screen_needs_vision(&state) && !shot_bytes.is_empty()
        {
            let encoded = base64::engine::general_purpose::STANDARD.encode(&shot_bytes);
            Some(format!("data:image/jpeg;base64,{encoded}"))
        } else {
            None
        };
        if carried_observation.is_none() {
            messages.push(observation_message(step_number, &observation, vision_image));
        }
        prune_agent_messages(&mut messages, keep_observations, keep_exchanges);

        // Optional typed decision layer: TypeSafe Jev picks the single next action.
        // When it abstains, has low confidence, needs typing/planning, or errors, we
        // fall through to the planner LLM below.
        let mut pre_llm_ms = 0u64;
        let mut jev_decision: Option<JevDecision> = None;
        if let Some(decider) = jev_client.as_deref_mut() {
            if cancel.load(Ordering::SeqCst) {
                final_status = "cancelled".to_string();
                final_success = Some(false);
                final_message = "Run cancelled".to_string();
                on_event(AgentEvent::Cancelled);
                break 'run;
            }
            let memory: Vec<String> = jev_memory
                .iter()
                .rev()
                .take(10)
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let input = JevInput {
                goal: goal.to_string(),
                observation: format_observation_with_cap(&state, 60),
                state: state.clone(),
                screenshot: if options.vision && !shot_bytes.is_empty() {
                    Some(shot_bytes.clone())
                } else {
                    None
                },
                memory,
                previous_action: jev_memory.last().cloned(),
                known_apps: options.known_apps.clone(),
            };
            on_event(AgentEvent::Phase {
                phase: "TypeSafe Jev deciding next action".to_string(),
            });
            let jev_started = Instant::now();
            match decider.decide(&input) {
                Ok(decision) => {
                    let elapsed = jev_started.elapsed().as_millis() as u64;
                    usage.requests = usage.requests.saturating_add(1);
                    usage.prompt_tokens = usage
                        .prompt_tokens
                        .saturating_add(decision.usage.input_tokens);
                    usage.completion_tokens = usage
                        .completion_tokens
                        .saturating_add(decision.usage.output_tokens);
                    usage.total_tokens = usage.prompt_tokens.saturating_add(usage.completion_tokens);
                    jev_decision = Some(decision);
                    pre_llm_ms = elapsed;
                }
                Err(err) => {
                    on_event(AgentEvent::Phase {
                        phase: format!(
                            "TypeSafe Jev unavailable ({}) — using planner model",
                            truncate(&err, 120)
                        ),
                    });
                }
            }
        }
        if let Some(decision) = jev_decision {
            match &decision.choice {
                JevChoice::Action { action, summary } => {
                    if actions >= total_cap {
                        let msg = format!("Action budget reached ({total_cap})");
                        final_status = "failed".to_string();
                        final_success = Some(false);
                        final_message = msg.clone();
                        final_error = Some(msg.clone());
                        on_event(AgentEvent::Error { message: msg });
                        break 'run;
                    }
                    steps += 1;
                    llm_ms = llm_ms.saturating_add(pre_llm_ms);
                    on_event(AgentEvent::Thought {
                        text: format!(
                            "TypeSafe Jev chose {} ({:.0}% confidence)",
                            summary,
                            decision.confidence.clamp(0.0, 1.0) * 100.0
                        ),
                    });
                    let raw_actions = vec![action.clone()];
                    let call_id = format!("call_jev_{}", now_ms());
                    let call_args = json!({ "actions": raw_actions });
                    messages.push(json!({
                        "role": "assistant",
                        "content": "",
                        "tool_calls": [{
                            "id": call_id,
                            "type": "function",
                            "function": {
                                "name": "actions",
                                "arguments": call_args.to_string(),
                            }
                        }]
                    }));
                    let mut sample = StepTiming {
                        step: steps,
                        llm_ms: pre_llm_ms,
                        total_ms: step_started.elapsed().as_millis() as u64,
                        tokens_in: decision.usage.input_tokens,
                        tokens_out: decision.usage.output_tokens,
                        phase: if options.vision && !shot_bytes.is_empty() {
                            "jev+vision".to_string()
                        } else {
                            "jev".to_string()
                        },
                        ..Default::default()
                    };
                    match run_action_batch(backend, &raw_actions, &state, steps, options, on_event) {
                        Ok(exec) => {
                            if cancel.load(Ordering::SeqCst) {
                                final_status = "cancelled".to_string();
                                final_success = Some(false);
                                final_message = "Run cancelled".to_string();
                                on_event(AgentEvent::Cancelled);
                                break 'run;
                            }
                            actions = actions.saturating_add(exec.outcome.actions_count);
                            sample.observe_ms = exec.timing.observe_ms;
                            sample.act_http_ms = exec.timing.act_http_ms;
                            sample.settle_ms = exec.timing.settle_ms;
                            sample.diff_ms = exec.timing.diff_ms;
                            sample.actions = exec.timing.actions;
                            sample.act_requests = exec.timing.act_requests;
                            let outcome_brief = if exec.outcome.ok {
                                "ok".to_string()
                            } else {
                                format!(
                                    "error: {}",
                                    truncate(
                                        exec.outcome.error.as_deref().unwrap_or("action failed"),
                                        120
                                    )
                                )
                            };
                            jev_memory.push(format!(
                                "Step {}: {} -> {}",
                                steps, summary, outcome_brief
                            ));
                            if jev_memory.len() > 12 {
                                jev_memory.remove(0);
                            }
                            if let Some(after) = exec.after_state {
                                pending_state = Some(after);
                                pending_observation = Some(exec.screen_text.clone());
                            }
                            pending_shot = exec.pending_shot;
                            messages.push(json!({
                                "role": "tool",
                                "tool_call_id": call_id,
                                "content": truncate(&exec.result_json.to_string(), 5000),
                            }));
                            sample.total_ms = step_started.elapsed().as_millis() as u64;
                            timing.push(sample.clone());
                            on_event(AgentEvent::Timing {
                                sample,
                                summary: timing.summary.clone(),
                            });
                            continue;
                        }
                        Err(err) => {
                            messages.push(json!({
                                "role": "tool",
                                "tool_call_id": call_id,
                                "content": json!({ "ok": false, "error": err }).to_string(),
                            }));
                            jev_memory.push(format!(
                                "Step {}: {} -> error: {}",
                                steps,
                                summary,
                                truncate(&err, 120)
                            ));
                            if jev_memory.len() > 12 {
                                jev_memory.remove(0);
                            }
                            sample.total_ms = step_started.elapsed().as_millis() as u64;
                            timing.push(sample.clone());
                            on_event(AgentEvent::Timing {
                                sample,
                                summary: timing.summary.clone(),
                            });
                            continue;
                        }
                    }
                }
                JevChoice::Complete(success) => {
                    steps += 1;
                    llm_ms = llm_ms.saturating_add(pre_llm_ms);
                    let message = if *success {
                        format!("Completed: {}", truncate(goal, 160))
                    } else {
                        "TypeSafe Jev reported the goal could not be completed from the current screen."
                            .to_string()
                    };
                    final_success = Some(*success);
                    final_message = message.clone();
                    if *success {
                        final_status = "completed".to_string();
                        final_error = None;
                    } else {
                        final_status = "failed".to_string();
                        final_error = Some(message.clone());
                    }
                    on_event(AgentEvent::Complete {
                        success: *success,
                        message,
                    });
                    let sample = StepTiming {
                        step: steps,
                        llm_ms: pre_llm_ms,
                        total_ms: step_started.elapsed().as_millis() as u64,
                        tokens_in: decision.usage.input_tokens,
                        tokens_out: decision.usage.output_tokens,
                        phase: "jev".to_string(),
                        ..Default::default()
                    };
                    timing.push(sample.clone());
                    on_event(AgentEvent::Timing {
                        sample,
                        summary: timing.summary.clone(),
                    });
                    break 'run;
                }
                JevChoice::Delegate => {
                    if let Some(note) = &decision.note {
                        on_event(AgentEvent::Thought {
                            text: format!("TypeSafe Jev: {note} — delegating to planner model"),
                        });
                    }
                }
            }
        }

        let body = json!({
            "model": model_name,
            "messages": messages,
            "tools": tools,
            "tool_choice": "auto",
            "temperature": options.temperature,
        });
        let llm_started = Instant::now();
        on_event(AgentEvent::Phase {
            phase: "Waiting for model".to_string(),
        });

        let mut request_attempt: u32 = 0;
        let reply_result: Result<ModelReply, (bool, String)> = loop {
            let mut streamed_any = false;
            let attempt = llm.chat_stream(&body, &mut |chunk: StreamChunk| -> bool {
                if cancel.load(Ordering::SeqCst) {
                    return false;
                }
                match chunk {
                    StreamChunk::Content(delta) => {
                        streamed_any = true;
                        on_event(AgentEvent::ThoughtDelta { text: delta });
                        true
                    }
                    StreamChunk::Code(_) => true,
                }
            });
            match attempt {
                Ok(reply) => break Ok(reply),
                Err(err)
                    if options.retry_max > 0
                        && request_attempt < options.retry_max
                        && !streamed_any
                        && is_retryable_llm_error(&err)
                        && !cancel.load(Ordering::SeqCst) =>
                {
                    request_attempt += 1;
                    let wait_ms =
                        retry_delay_ms(&err, request_attempt, options.retry_base_ms);
                    let wait_secs = wait_ms.max(1000) / 1000;
                    on_event(AgentEvent::Phase {
                        phase: format!(
                            "{} — retrying in {}s (attempt {}/{})",
                            retry_reason(&err),
                            wait_secs,
                            request_attempt,
                            options.retry_max
                        ),
                    });
                    if !sleep_cancelable(wait_ms, &cancel) {
                        break Ok(ModelReply::default());
                    }
                    on_event(AgentEvent::Phase {
                        phase: "Waiting for model".to_string(),
                    });
                    continue;
                }
                Err(err) if request_attempt > 0 && is_retryable_llm_error(&err) => {
                    break Err((
                        true,
                        format!("{err} (after {request_attempt} automatic retries)"),
                    ));
                }
                Err(err) => break Err((true, err)),
            }
        };
        let llm_elapsed_ms = llm_started.elapsed().as_millis() as u64;
        llm_ms = llm_ms.saturating_add(pre_llm_ms).saturating_add(llm_elapsed_ms);
        if cancel.load(Ordering::SeqCst) {
            final_status = "cancelled".to_string();
            final_success = Some(false);
            final_message = "Run cancelled".to_string();
            on_event(AgentEvent::Cancelled);
            break 'run;
        }

        let reply = match reply_result {
            Ok(reply) => reply,
            Err((request_failed, err)) => {
                let message = if request_failed {
                    if err.starts_with("LLM request failed:") {
                        err
                    } else {
                        format!("LLM request failed: {err}")
                    }
                } else {
                    err
                };
                final_status = "failed".to_string();
                final_success = Some(false);
                final_message = message.clone();
                final_error = Some(message.clone());
                on_event(AgentEvent::Error { message });
                break 'run;
            }
        };
        steps += 1;
        usage.add(&reply.usage);
        if !reply.thought.trim().is_empty() {
            on_event(AgentEvent::Thought {
                text: reply.thought.clone(),
            });
        }
        messages.push(reply.assistant_message.clone());

        let mut sample = StepTiming {
            step: steps,
            llm_ms: llm_elapsed_ms.saturating_add(pre_llm_ms),
            ttft_ms: reply.ttft_ms,
            total_ms: step_started.elapsed().as_millis() as u64,
            tokens_in: reply.usage.prompt_tokens,
            tokens_out: reply.usage.completion_tokens,
            phase: if pre_llm_ms > 0 {
                format!("jev-delegate+{}", reply.tool_name)
            } else {
                reply.tool_name.clone()
            },
            ..Default::default()
        };

        if reply.tool_name == "actions" {
            if let Some(err) = &reply.args_error {
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": reply.tool_call_id,
                    "content": json!({ "ok": false, "error": err }).to_string(),
                }));
                sample.total_ms = step_started.elapsed().as_millis() as u64;
                timing.push(sample.clone());
                on_event(AgentEvent::Timing {
                    sample,
                    summary: timing.summary.clone(),
                });
                continue;
            }
            let raw_actions = match reply.tool_args.get("actions").and_then(Value::as_array) {
                Some(list) if !list.is_empty() => list.clone(),
                _ => {
                    let err = "actions requires a non-empty 'actions' array";
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": reply.tool_call_id,
                        "content": json!({ "ok": false, "error": err }).to_string(),
                    }));
                    sample.total_ms = step_started.elapsed().as_millis() as u64;
                    timing.push(sample.clone());
                    on_event(AgentEvent::Timing {
                        sample,
                        summary: timing.summary.clone(),
                    });
                    continue;
                }
            };
            if actions >= total_cap {
                let msg = format!("Action budget reached ({total_cap})");
                final_status = "failed".to_string();
                final_success = Some(false);
                final_message = msg.clone();
                final_error = Some(msg.clone());
                on_event(AgentEvent::Error { message: msg });
                break 'run;
            }
            let remaining = total_cap.saturating_sub(actions);
            let limit = (remaining.min(block_actions)) as usize;
            if raw_actions.len() > limit {
                let err = format!(
                    "action budget allows at most {limit} action(s) in this turn (remaining total {remaining})"
                );
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": reply.tool_call_id,
                    "content": json!({ "ok": false, "error": err }).to_string(),
                }));
                sample.total_ms = step_started.elapsed().as_millis() as u64;
                timing.push(sample.clone());
                on_event(AgentEvent::Timing {
                    sample,
                    summary: timing.summary.clone(),
                });
                continue;
            }
            let exec = match run_action_batch(
                backend,
                &raw_actions,
                &state,
                steps,
                options,
                on_event,
            ) {
                Ok(exec) => exec,
                Err(err) => {
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": reply.tool_call_id,
                        "content": json!({ "ok": false, "error": err }).to_string(),
                    }));
                    sample.total_ms = step_started.elapsed().as_millis() as u64;
                    timing.push(sample.clone());
                    on_event(AgentEvent::Timing {
                        sample,
                        summary: timing.summary.clone(),
                    });
                    continue;
                }
            };
            if cancel.load(Ordering::SeqCst) {
                final_status = "cancelled".to_string();
                final_success = Some(false);
                final_message = "Run cancelled".to_string();
                on_event(AgentEvent::Cancelled);
                break 'run;
            }
            actions = actions.saturating_add(exec.outcome.actions_count);
            sample.observe_ms = exec.timing.observe_ms;
            sample.act_http_ms = exec.timing.act_http_ms;
            sample.settle_ms = exec.timing.settle_ms;
            sample.diff_ms = exec.timing.diff_ms;
            sample.actions = exec.timing.actions;
            sample.act_requests = exec.timing.act_requests;
            let outcome_brief = if exec.outcome.ok {
                "ok".to_string()
            } else {
                format!(
                    "error: {}",
                    truncate(exec.outcome.error.as_deref().unwrap_or("action failed"), 120)
                )
            };
            jev_memory.push(format!(
                "Step {}: planner ran {} action(s) -> {}",
                steps,
                raw_actions.len(),
                outcome_brief
            ));
            if jev_memory.len() > 12 {
                jev_memory.remove(0);
            }
            if let Some(after) = exec.after_state {
                pending_state = Some(after);
                pending_observation = Some(exec.screen_text.clone());
            }
            pending_shot = exec.pending_shot;
            messages.push(json!({
                "role": "tool",
                "tool_call_id": reply.tool_call_id,
                "content": truncate(&exec.result_json.to_string(), 5000),
            }));
            sample.total_ms = step_started.elapsed().as_millis() as u64;
            timing.push(sample.clone());
            on_event(AgentEvent::Timing {
                sample,
                summary: timing.summary.clone(),
            });
            continue;
        }

        if reply.tool_name == "look" {
            if let Some(err) = &reply.args_error {
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": reply.tool_call_id,
                    "content": json!({ "ok": false, "error": err }).to_string(),
                }));
                sample.total_ms = step_started.elapsed().as_millis() as u64;
                timing.push(sample.clone());
                on_event(AgentEvent::Timing {
                    sample,
                    summary: timing.summary.clone(),
                });
                continue;
            }
            let mode = reply
                .tool_args
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("full");
            on_event(AgentEvent::Phase {
                phase: "Refreshing screen".to_string(),
            });
            let observe_started = Instant::now();
            let observed = if mode == "ocr" || options.fast_ocr {
                backend.observe_ocr()
            } else {
                backend.observe()
            };
            sample.observe_ms = observe_started.elapsed().as_millis() as u64;
            let pending = backend.take_timing();
            sample.observe_ms = sample.observe_ms.max(pending.observe_ms);
            match observed {
                Ok(state) => {
                    let text = format_observation_with_cap(&state, 45);
                    prev_state = Some(state.clone());
                    pending_state = Some(state);
                    pending_observation = Some(text.clone());
                    pending_shot = None;
                    on_event(AgentEvent::Observation { text: text.clone() });
                    let result = json!({
                        "ok": true,
                        "mode": mode,
                        "screen": truncate(&text, 3600),
                    });
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": reply.tool_call_id,
                        "content": result.to_string(),
                    }));
                }
                Err(e) => {
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": reply.tool_call_id,
                        "content": json!({ "ok": false, "error": format!("Observation failed: {e}") }).to_string(),
                    }));
                }
            }
            sample.total_ms = step_started.elapsed().as_millis() as u64;
            timing.push(sample.clone());
            on_event(AgentEvent::Timing {
                sample,
                summary: timing.summary.clone(),
            });
            continue;
        }

        if reply.tool_name == "complete" {
            if let Some(err) = &reply.args_error {
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": reply.tool_call_id,
                    "content": json!({ "ok": false, "error": err }).to_string(),
                }));
                sample.total_ms = step_started.elapsed().as_millis() as u64;
                timing.push(sample.clone());
                on_event(AgentEvent::Timing {
                    sample,
                    summary: timing.summary.clone(),
                });
                continue;
            }
            let success = arg_bool(&reply.tool_args, "success").unwrap_or(false);
            let message = reply
                .tool_args
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            final_success = Some(success);
            final_message = message.clone();
            if success {
                final_status = "completed".to_string();
                final_error = None;
            } else {
                final_status = "failed".to_string();
                final_error = Some(if message.is_empty() {
                    "Task reported failure".to_string()
                } else {
                    message.clone()
                });
            }
            on_event(AgentEvent::Complete { success, message });
            sample.total_ms = step_started.elapsed().as_millis() as u64;
            timing.push(sample.clone());
            on_event(AgentEvent::Timing {
                sample,
                summary: timing.summary.clone(),
            });
            break 'run;
        }

        // Any other tool call is reported back to the model as unsupported.
        let result = json!({
            "ok": false,
            "error": format!("Unknown tool '{}'. Use actions, look, or complete.", reply.tool_name),
        });
        messages.push(json!({
            "role": "tool",
            "tool_call_id": reply.tool_call_id,
            "content": result.to_string(),
        }));
        sample.total_ms = step_started.elapsed().as_millis() as u64;
        timing.push(sample.clone());
        on_event(AgentEvent::Timing {
            sample,
            summary: timing.summary.clone(),
        });
    }

    usage.total_tokens = usage.prompt_tokens.saturating_add(usage.completion_tokens);
    let wall_ms = now_ms().saturating_sub(started_at_ms);
    if final_status == "failed" && final_message.is_empty() {
        final_message = final_error
            .clone()
            .unwrap_or_else(|| "Task failed".to_string());
    }
    let _ = started_at.elapsed();
    let summary = RunSummary {
        status: final_status,
        success: final_success,
        message: final_message,
        error: final_error,
        steps,
        actions,
        llm_ms,
        usage,
        timing,
        wall_ms,
    };
    on_event(AgentEvent::Finished {
        summary: summary.clone(),
    });
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_gemini_thought_signature_on_tool_call() {
        let mut extra: Option<Value> = None;
        let mut sig: Option<Value> = None;
        capture_provider_extra(
            &json!({
                "extra_content": { "google": { "thought_signature": "sig-123" } }
            }),
            &mut extra,
            &mut sig,
        );
        let extra = extra.expect("extra_content captured");
        assert_eq!(extra["google"]["thought_signature"], "sig-123");
        assert!(sig.is_none());
    }

    #[test]
    fn streams_code_prefix_and_parses_partial_tool_arguments() {
        let raw = r#"{"code": "ui();\nclick(1);"}"#;
        let prefix = extract_stream_code_prefix(raw);
        assert_eq!(prefix, "ui();\nclick(1);");
    }

    #[test]
    fn parse_model_reply_reads_tool_call_and_usage() {
        let resp = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "Checking settings",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "run_code",
                            "arguments": "{\"code\":\"launch(\\\"Settings\\\");\"}"
                        }
                    }]
                }
            }],
            "usage": {"prompt_tokens": 120, "completion_tokens": 24}
        });
        let reply = parse_model_reply(&resp).unwrap();
        assert_eq!(reply.thought, "Checking settings");
        assert_eq!(reply.tool_name, "run_code");
        assert_eq!(reply.tool_args["code"], "launch(\"Settings\");");
        assert_eq!(reply.usage.total_tokens, 144);
    }

    #[test]
    fn run_agent_executes_deterministic_actions_tool() {
        use crate::core::backend::AgentBackend;
        use crate::core::ui::{NodeBounds, ScreenState, UiNode};
        use std::sync::atomic::AtomicBool;

        struct LoopBackend {
            batches: Vec<Vec<Value>>,
        }
        impl AgentBackend for LoopBackend {
            fn observe(&mut self) -> Result<ScreenState, String> {
                Ok(ScreenState {
                    package_name: "com.android.settings".into(),
                    screen_width: 100,
                    screen_height: 100,
                    nodes: vec![UiNode {
                        id: 1,
                        cls: "TextView".into(),
                        label: "Battery".into(),
                        bounds: NodeBounds::default(),
                        clickable: true,
                        ..Default::default()
                    }],
                    truncated_count: 0,
                })
            }
            fn act(&mut self, action: &Value) -> Result<Value, String> {
                Ok(json!({ "ok": true, "action": action }))
            }
            fn act_batch(&mut self, actions: &[Value], _fast: bool) -> Result<Value, String> {
                self.batches.push(actions.to_vec());
                let outcomes: Vec<Value> = actions
                    .iter()
                    .map(|a| json!({ "ok": true, "code": "ok", "action": a }))
                    .collect();
                Ok(json!({ "ok": true, "outcomes": outcomes }))
            }
        }

        struct ScriptLlm {
            replies: Vec<ModelReply>,
        }
        impl LlmClient for ScriptLlm {
            fn chat(&mut self, _body: &Value) -> Result<Value, String> {
                Err("not used".into())
            }
            fn chat_stream(
                &mut self,
                _body: &Value,
                on_chunk: &mut dyn FnMut(StreamChunk) -> bool,
            ) -> Result<ModelReply, String> {
                let reply = self.replies.remove(0);
                if !reply.thought.is_empty() {
                    on_chunk(StreamChunk::Content(reply.thought.clone()));
                }
                Ok(reply)
            }
        }

        let action_reply = ModelReply {
            thought: "Tap Battery".into(),
            tool_name: "actions".into(),
            tool_args: json!({
                "actions": [
                    { "action": "click", "target": "Battery" },
                    { "action": "navigate_back" }
                ]
            }),
            tool_call_id: "call_actions".into(),
            assistant_message: json!({
                "role": "assistant",
                "content": "Tap Battery",
                "tool_calls": [{ "id": "call_actions", "type": "function", "function": { "name": "actions", "arguments": "{}" } }]
            }),
            ..ModelReply::default()
        };
        let done_reply = ModelReply {
            thought: "Done".into(),
            tool_name: "complete".into(),
            tool_args: json!({ "success": true, "message": "Opened Battery" }),
            tool_call_id: "call_done".into(),
            assistant_message: json!({
                "role": "assistant",
                "content": "Done",
                "tool_calls": [{ "id": "call_done", "type": "function", "function": { "name": "complete", "arguments": "{}" } }]
            }),
            ..ModelReply::default()
        };
        let mut backend = LoopBackend { batches: Vec::new() };
        let mut llm = ScriptLlm {
            replies: vec![action_reply, done_reply],
        };
        let mut options = RunOptions::default();
        options.system_prompt = "test".into();
        let mut events: Vec<String> = Vec::new();
        let summary = run_agent(
            "Open Battery",
            &mut backend,
            &mut llm,
            "test-model",
            &options,
            Arc::new(AtomicBool::new(false)),
            &mut |ev| match ev {
                AgentEvent::CodeResult { ok, actions, .. } => {
                    assert!(ok);
                    assert_eq!(actions.len(), 2);
                    events.push(format!("code:{}", actions.len()));
                }
                AgentEvent::Complete { success, .. } => {
                    assert!(success);
                    events.push("complete".into());
                }
                _ => {}
            },
        );
        assert_eq!(summary.status, "completed");
        assert_eq!(summary.actions, 2);
        assert!(events.contains(&"code:2".to_string()));
        assert_eq!(backend.batches.len(), 1);
        assert_eq!(backend.batches[0][0]["type"], "click");
        assert_eq!(backend.batches[0][0]["selector"], "Battery");
        assert_eq!(backend.batches[0][1]["type"], "back");
    }

    #[test]
    fn prune_agent_messages_keeps_protocol_pairs_and_bounds_history() {
        let mut messages = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": "Task goal:\nOpen Settings" }),
        ];
        for step in 1..=6 {
            messages.push(json!({
                "role": "user",
                "content": format!("Step {step} UI state:\npkg=com.a")
            }));
            messages.push(json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": format!("call_{step}"),
                    "type": "function",
                    "function": { "name": "actions", "arguments": "{}" }
                }]
            }));
            messages.push(json!({
                "role": "tool",
                "tool_call_id": format!("call_{step}"),
                "content": format!("{step}")
            }));
        }
        prune_agent_messages(&mut messages, 1, 2);
        assert_eq!(messages.iter().filter(|m| is_observation_message(m)).count(), 2);
        assert_eq!(messages.iter().filter(|m| is_summary_message(m)).count(), 1);
        assert!(messages.iter().any(|m| message_text(m).contains("Step 6 UI state")));
        assert!(!messages.iter().any(|m| message_text(m).contains("Step 3 UI state")));
        // Every retained assistant tool_call must have its matching tool response.
        let tool_ids: Vec<String> = messages
            .iter()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
            .filter_map(|m| m.get("tool_call_id").and_then(Value::as_str).map(str::to_string))
            .collect();
        for msg in &messages {
            if let Some(calls) = msg.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let id = call.get("id").and_then(Value::as_str).unwrap_or("");
                    assert!(tool_ids.iter().any(|t| t == id), "missing tool result for {id}");
                }
            }
        }
        // Pruning again collapses the existing summary instead of duplicating it.
        messages.push(json!({ "role": "user", "content": "Step 7 UI state:\npkg=com.a" }));
        messages.push(json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": "call_7", "type": "function", "function": { "name": "actions", "arguments": "{}" } }] }));
        messages.push(json!({ "role": "tool", "tool_call_id": "call_7", "content": "7" }));
        prune_agent_messages(&mut messages, 1, 2);
        assert_eq!(messages.iter().filter(|m| is_summary_message(m)).count(), 1);
        assert_eq!(messages.iter().filter(|m| is_observation_message(m)).count(), 2);
    }

    #[test]
    fn retry_policy_classifies_rate_limits_and_honors_retry_after() {
        assert!(is_retryable_llm_error(
            "LLM HTTP 429: {\"error\":{\"code\":\"user_rate_limit_exceeded\"}}"
        ));
        assert!(is_retryable_llm_error(
            "LLM HTTP 503: This model is currently experiencing high demand"
        ));
        assert!(is_retryable_llm_error("LLM request failed: connection reset"));
        assert!(!is_retryable_llm_error("LLM HTTP 404: model not found"));
        assert!(!is_retryable_llm_error("LLM HTTP 401: invalid api key"));
        assert_eq!(retry_delay_ms("LLM HTTP 503", 1, 4000), 4000);
        assert_eq!(retry_delay_ms("LLM HTTP 503", 3, 4000), 16000);
        assert_eq!(
            retry_delay_ms("LLM HTTP 429 [retry-after=12]: slow down", 1, 4000),
            12000
        );
        assert_eq!(
            retry_delay_ms("LLM HTTP 429 [retry-after=5]: slow down", 4, 4000),
            32000
        );
        assert_eq!(
            parse_retry_after_ms("Please retry in 7.5s."),
            Some(7500)
        );
    }

    #[test]
    fn run_agent_retries_transient_provider_errors_then_continues() {
        use crate::core::backend::AgentBackend;
        use crate::core::ui::ScreenState;
        use std::sync::atomic::AtomicBool;

        struct StubBackend;
        impl AgentBackend for StubBackend {
            fn observe(&mut self) -> Result<ScreenState, String> {
                Ok(ScreenState {
                    package_name: "com.android.settings".into(),
                    screen_width: 100,
                    screen_height: 100,
                    nodes: Vec::new(),
                    truncated_count: 0,
                })
            }
            fn act(&mut self, _action: &Value) -> Result<Value, String> {
                Ok(json!({ "ok": true }))
            }
        }

        struct FlakyLlm {
            attempts: u32,
        }
        impl LlmClient for FlakyLlm {
            fn chat(&mut self, _body: &Value) -> Result<Value, String> {
                Err("not used".into())
            }
            fn chat_stream(
                &mut self,
                _body: &Value,
                _on_chunk: &mut dyn FnMut(StreamChunk) -> bool,
            ) -> Result<ModelReply, String> {
                self.attempts += 1;
                if self.attempts < 3 {
                    return Err("LLM HTTP 503: high demand".into());
                }
                Ok(ModelReply {
                    thought: "Done".into(),
                    tool_name: "complete".into(),
                    tool_args: json!({ "success": true, "message": "ok" }),
                    tool_call_id: "call_done".into(),
                    assistant_message: json!({ "role": "assistant", "content": "Done" }),
                    ..ModelReply::default()
                })
            }
        }

        let mut backend = StubBackend;
        let mut llm = FlakyLlm { attempts: 0 };
        let mut options = RunOptions::default();
        options.system_prompt = "test".into();
        options.retry_base_ms = 1;
        let mut phases: Vec<String> = Vec::new();
        let summary = run_agent(
            "Do a simple task",
            &mut backend,
            &mut llm,
            "test-model",
            &options,
            Arc::new(AtomicBool::new(false)),
            &mut |ev| {
                if let AgentEvent::Phase { phase } = ev {
                    phases.push(phase);
                }
            },
        );
        assert_eq!(llm.attempts, 3);
        assert_eq!(summary.status, "completed");
        assert!(phases.iter().any(|p| p.contains("retrying in")));
    }

    #[test]
    fn run_agent_uses_jev_action_then_completes_without_llm() {
        use crate::core::backend::AgentBackend;
        use crate::core::ui::{NodeBounds, ScreenState, UiNode};
        use crate::core::jev::{JevChoice, JevDecision, JevUsage};
        use std::sync::atomic::AtomicBool;

        struct StubBackend {
            batches: Vec<Vec<Value>>,
        }
        impl AgentBackend for StubBackend {
            fn observe(&mut self) -> Result<ScreenState, String> {
                Ok(ScreenState {
                    package_name: "com.android.settings".into(),
                    screen_width: 100,
                    screen_height: 100,
                    nodes: vec![UiNode {
                        id: 3,
                        cls: "android.widget.TextView".into(),
                        label: "Display".into(),
                        bounds: NodeBounds {
                            left: 10,
                            top: 10,
                            right: 90,
                            bottom: 30,
                        },
                        clickable: true,
                        ..UiNode::default()
                    }],
                    truncated_count: 0,
                })
            }
            fn act(&mut self, _action: &Value) -> Result<Value, String> {
                Ok(json!({ "ok": true }))
            }
            fn act_batch(
                &mut self,
                actions: &[Value],
                _fast_batch: bool,
            ) -> Result<Value, String> {
                self.batches.push(actions.to_vec());
                let outcomes: Vec<Value> = actions
                    .iter()
                    .map(|_| json!({ "ok": true, "code": "ok" }))
                    .collect();
                Ok(json!({ "ok": true, "outcomes": outcomes }))
            }
        }

        struct NeverLlm;
        impl LlmClient for NeverLlm {
            fn chat(&mut self, _body: &Value) -> Result<Value, String> {
                Err("planner LLM should not be called".into())
            }
            fn chat_stream(
                &mut self,
                _body: &Value,
                _on_chunk: &mut dyn FnMut(StreamChunk) -> bool,
            ) -> Result<ModelReply, String> {
                Err("planner LLM should not be called".into())
            }
        }

        struct FakeJev {
            calls: u32,
            memories: Vec<Vec<String>>,
        }
        impl jev::JevClient for FakeJev {
            fn decide(&mut self, input: &JevInput) -> Result<JevDecision, String> {
                self.calls += 1;
                self.memories.push(input.memory.clone());
                if self.calls == 1 {
                    Ok(JevDecision {
                        choice: JevChoice::Action {
                            action: json!({ "action": "click", "target": "#3" }),
                            summary: "tap #3 Display".into(),
                        },
                        confidence: 0.95,
                        target_confidence: None,
                        usage: JevUsage {
                            input_tokens: 100,
                            output_tokens: 10,
                        },
                        latency_ms: 5,
                        note: None,
                    })
                } else {
                    Ok(JevDecision {
                        choice: JevChoice::Complete(true),
                        confidence: 0.9,
                        target_confidence: None,
                        usage: JevUsage {
                            input_tokens: 80,
                            output_tokens: 8,
                        },
                        latency_ms: 4,
                        note: None,
                    })
                }
            }
        }

        let mut backend = StubBackend {
            batches: Vec::new(),
        };
        let mut llm = NeverLlm;
        let mut jev_client = FakeJev {
            calls: 0,
            memories: Vec::new(),
        };
        let mut options = RunOptions::default();
        options.system_prompt = "test".into();
        let summary = run_agent_with_decision(
            "Open Display",
            &mut backend,
            &mut llm,
            "test-model",
            &options,
            Arc::new(AtomicBool::new(false)),
            &mut |_| {},
            Some(&mut jev_client),
        );
        assert_eq!(summary.status, "completed");
        assert_eq!(summary.success, Some(true));
        assert_eq!(summary.steps, 2);
        assert_eq!(summary.actions, 1);
        assert_eq!(summary.usage.requests, 2);
        assert_eq!(summary.usage.prompt_tokens, 180);
        assert_eq!(summary.usage.completion_tokens, 18);
        assert_eq!(backend.batches.len(), 1);
        assert_eq!(backend.batches[0][0]["type"], "tap_pct");
        assert!(jev_client.memories[1]
            .iter()
            .any(|line| line.contains("Step 1") && line.contains("Display")));
    }

    #[test]
    fn run_agent_delegates_to_planner_when_jev_abstains() {
        use crate::core::backend::AgentBackend;
        use crate::core::ui::ScreenState;
        use crate::core::jev::{JevChoice, JevDecision, JevUsage};
        use std::sync::atomic::AtomicBool;

        struct StubBackend;
        impl AgentBackend for StubBackend {
            fn observe(&mut self) -> Result<ScreenState, String> {
                Ok(ScreenState {
                    package_name: "com.android.settings".into(),
                    screen_width: 100,
                    screen_height: 100,
                    nodes: Vec::new(),
                    truncated_count: 0,
                })
            }
            fn act(&mut self, _action: &Value) -> Result<Value, String> {
                Ok(json!({ "ok": true }))
            }
        }

        struct CountingLlm {
            calls: u32,
        }
        impl LlmClient for CountingLlm {
            fn chat(&mut self, _body: &Value) -> Result<Value, String> {
                Err("not used".into())
            }
            fn chat_stream(
                &mut self,
                _body: &Value,
                _on_chunk: &mut dyn FnMut(StreamChunk) -> bool,
            ) -> Result<ModelReply, String> {
                self.calls += 1;
                Ok(ModelReply {
                    thought: "Done".into(),
                    tool_name: "complete".into(),
                    tool_args: json!({ "success": true, "message": "ok" }),
                    tool_call_id: "call_done".into(),
                    assistant_message: json!({ "role": "assistant", "content": "Done" }),
                    usage: TaskUsage {
                        requests: 1,
                        ..TaskUsage::default()
                    },
                    ..ModelReply::default()
                })
            }
        }

        struct DelegatingJev;
        impl jev::JevClient for DelegatingJev {
            fn decide(&mut self, _input: &JevInput) -> Result<JevDecision, String> {
                Ok(JevDecision {
                    choice: JevChoice::Delegate,
                    confidence: 0.4,
                    target_confidence: None,
                    usage: JevUsage {
                        input_tokens: 60,
                        output_tokens: 4,
                    },
                    latency_ms: 3,
                    note: Some("confidence 0.40 below 0.70 threshold".into()),
                })
            }
        }

        let mut backend = StubBackend;
        let mut llm = CountingLlm { calls: 0 };
        let mut jev_client = DelegatingJev;
        let mut options = RunOptions::default();
        options.system_prompt = "test".into();
        let summary = run_agent_with_decision(
            "Do a simple task",
            &mut backend,
            &mut llm,
            "test-model",
            &options,
            Arc::new(AtomicBool::new(false)),
            &mut |_| {},
            Some(&mut jev_client),
        );
        assert_eq!(llm.calls, 1);
        assert_eq!(summary.status, "completed");
        assert_eq!(summary.steps, 1);
        assert_eq!(summary.usage.requests, 2);
        assert_eq!(summary.usage.prompt_tokens, 60);
    }

    #[test]
    fn screen_needs_vision_only_for_sparse_or_opaque_screens() {
        use crate::core::ui::{NodeBounds, UiNode};

        let make_node = |id: u32, cls: &str, label: &str| UiNode {
            id,
            cls: cls.to_string(),
            label: label.to_string(),
            bounds: NodeBounds {
                left: 0,
                top: 0,
                right: 100,
                bottom: 100,
            },
            clickable: true,
            ..UiNode::default()
        };

        let rich = ScreenState {
            package_name: "com.android.contacts".to_string(),
            screen_width: 1080,
            screen_height: 2400,
            truncated_count: 0,
            nodes: (1..=6)
                .map(|i| make_node(i, "android.widget.TextView", &format!("Item {i}")))
                .collect(),
        };
        assert!(!screen_needs_vision(&rich));

        let empty = ScreenState {
            package_name: "com.example.game".to_string(),
            screen_width: 1080,
            screen_height: 2400,
            truncated_count: 0,
            nodes: Vec::new(),
        };
        assert!(screen_needs_vision(&empty));

        let canvas = ScreenState {
            package_name: "com.example.canvas".to_string(),
            screen_width: 1080,
            screen_height: 2400,
            truncated_count: 0,
            nodes: vec![
                make_node(1, "android.view.SurfaceView", ""),
                make_node(2, "android.widget.Button", "Pause"),
            ],
        };
        assert!(screen_needs_vision(&canvas));
    }

    #[test]
    fn observation_diff_detects_added_nodes() {
        use crate::core::ui::{NodeBounds, UiNode};
        let mk = |id, label: &str| UiNode {
            id,
            cls: "TextView".into(),
            label: label.into(),
            bounds: NodeBounds::default(),
            ..Default::default()
        };
        let before = ScreenState {
            package_name: "com.a".into(),
            screen_width: 100,
            screen_height: 100,
            nodes: vec![mk(1, "Home")],
            truncated_count: 0,
        };
        let after = ScreenState {
            package_name: "com.a".into(),
            screen_width: 100,
            screen_height: 100,
            nodes: vec![mk(1, "Home"), mk(2, "Settings")],
            truncated_count: 0,
        };
        let diff = format_diff(&before, &after);
        assert!(diff.contains("+ [2]"));
        assert!(diff.contains("Settings"));
    }
}
