//! OpenAI Chat Completions compatible streaming client and the desktop agent loop.

use super::actions;
use super::backend::AgentBackend;
use super::codemode;
use super::config::{LlmSettings, ModelProfile};
use super::jev::{self, JevChoice, JevDecision, JevInput};
use super::backend::PendingApproval;
use super::runtime::{self, GuardDecision, ProgressGuard, RunState, Subgoal};
use super::safety;
use super::timing::{BackendTiming, StepTiming, TaskTiming, TimingSummary};
use super::tools;
use super::trace::RunTrace;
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
    /// Select a planner/executor/verifier role when the client is a model router.
    fn set_role(&mut self, _role: &str) {}
    fn active_model(&self) -> Option<String> {
        None
    }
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
    fn active_model(&self) -> Option<String> {
        Some(self.cfg.model.clone())
    }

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
// Observation formatting: full meaningful tree with flags and bounds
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
    let b = &node.bounds;
    format!(
        "[{}] {} \"{}\"{}{}{} @{},{},{},{}",
        node.id,
        node.short_class(),
        one_line(&label, 160).replace('"', "'"),
        res,
        node_flags(node),
        source_tag,
        b.left,
        b.top,
        b.right,
        b.bottom
    )
}

fn node_signature(node: &UiNode) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{:?}|{}|{:?}|{},{},{},{}",
        node.short_class(),
        node.combined_label(),
        node.res_id,
        node.clickable,
        node.editable,
        node.scrollable,
        node.focused,
        node.checked,
        node.source,
        node.confidence,
        node.bounds.left,
        node.bounds.top,
        node.bounds.right,
        node.bounds.bottom
    )
}

/// Full observation with all meaningful nodes. The accessibility tree is already
/// viewport-scoped on the phone; merging duplicate adjacent signatures keeps text compact
/// without hiding distinct nodes. `budget == 0` means no node budget.
pub fn format_observation(state: &ScreenState) -> String {
    format_observation_with_cap(state, 0)
}

pub fn format_observation_with_cap(state: &ScreenState, cap: usize) -> String {
    format_observation_with_budget(state, cap)
}

pub fn format_observation_with_budget(state: &ScreenState, budget: usize) -> String {
    let mut groups: Vec<(&UiNode, usize)> = Vec::new();
    let mut candidates = 0usize;
    let mut last_sig = String::new();
    for node in &state.nodes {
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
        "Current screen: package={} size={}x{} visibleNodes={} snapshotId={}\n",
        if state.package_name.is_empty() {
            "unknown"
        } else {
            &state.package_name
        },
        state.screen_width,
        state.screen_height,
        candidates,
        if state.snapshot_id.is_empty() {
            "-"
        } else {
            &state.snapshot_id
        }
    );
    let mut shown = 0usize;
    for (node, count) in groups {
        if budget > 0 && shown >= budget {
            out.push_str(&format!(
                "... ({} more nodes not shown; node budget={budget})\n",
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
    format_diff_with_cap(prev, curr, 0)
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
        return format_observation_with_budget(curr, cap);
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
        if cap > 0 && lines >= cap {
            break;
        }
        out.push_str(&format!("+ {}\n", format_node_line(node)));
        lines += 1;
    }
    for node in removed {
        if cap > 0 && lines >= cap {
            break;
        }
        out.push_str(&format!("- {}\n", format_node_line(node)));
        lines += 1;
    }
    for node in changed {
        if cap > 0 && lines >= cap {
            break;
        }
        out.push_str(&format!("~ {}\n", format_node_line(node)));
        lines += 1;
    }
    if cap > 0 && lines < all {
        out.push_str(&format!("... ({} more changes not shown)\n", all - lines));
    }
    out.trim_end().to_string()
}

// ---------------------------------------------------------------------------
// Tool definitions and model response parsing
// ---------------------------------------------------------------------------

pub fn tool_definitions() -> Vec<Value> {
    tools::definitions()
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
// History maintenance: current screenshot only + token-aware summarization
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

/// Keep only the current observation's image in the prompt. Older screenshots are
/// removed so history never grows by an image per step.
fn strip_old_images(messages: &mut [Value]) {
    for msg in messages.iter_mut() {
        let Some(parts) = msg.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        parts.retain(|part| part.get("type").and_then(Value::as_str) != Some("image_url"));
        if parts.len() == 1 && parts[0].get("type").and_then(Value::as_str) == Some("text") {
            if let Some(text) = parts[0].get("text").cloned() {
                msg["content"] = text;
            }
        }
    }
}

/// Replace very old bulky tool/observation text with a one-line digest when the
/// estimated history size exceeds `budget_chars`. Protocol pairs are never removed.
fn summarize_history_history(messages: &mut [Value], budget_chars: usize) {
    if budget_chars == 0 {
        return;
    }
    let total: usize = messages.iter().map(|m| message_text(m).len()).sum();
    if total <= budget_chars {
        return;
    }
    let keep_from = messages.len().saturating_sub(10);
    for (index, msg) in messages.iter_mut().enumerate() {
        if index >= keep_from {
            break;
        }
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "system" || role == "assistant" {
            continue;
        }
        let text = message_text(msg);
        if role == "tool" && text.len() > 220 {
            let digest = one_line(&text, 180);
            msg["content"] = json!(format!("[earlier tool result summarized] {digest}"));
        } else if role == "user" && text.len() > 900 && text.starts_with("Step ") {
            let digest: String = text.chars().take(500).collect();
            msg["content"] = json!(format!(
                "[earlier observation summarized]\n{digest}\n..."
            ));
        }
    }
}

fn build_goal_message(task: &str, context: Option<&str>) -> Value {
    let mut content = format!(
        "Task goal:\n{task}\n\nStart by planning concrete subgoals with done_when conditions using set_plan when the task needs multiple steps. Act on the freshest observation, re-check the result after each action, record durable facts with note, and finish with complete(success, message). Do not stop until the goal is completed or you are genuinely blocked."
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
// Agent options, events, and summary
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub system_prompt: String,
    pub max_steps: u32,
    pub vision: bool,
    /// `off`, `on`, or `only`. Empty derives from the legacy `vision` flag.
    pub vision_mode: String,
    pub fast_ocr: bool,
    pub context: Option<String>,
    pub temperature: f32,
    pub retry_max: u32,
    pub retry_base_ms: u64,
    pub known_apps: Vec<String>,
    /// Explicit resource budgets. 0 disables that budget.
    pub max_actions: u32,
    pub max_wall_seconds: u64,
    pub observation_node_budget: usize,
    pub verify_completion: bool,
    pub plan_first: bool,
    pub confirm_actions: bool,
    pub approval: Option<Arc<safety::ApprovalBroker>>,
    pub adb_serial: Option<String>,
    pub run_state_chars: usize,
    pub history_char_budget: usize,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            system_prompt: String::new(),
            max_steps: DEFAULT_MAX_STEPS,
            vision: false,
            vision_mode: String::new(),
            fast_ocr: true,
            context: None,
            temperature: 0.0,
            retry_max: 7,
            retry_base_ms: 4000,
            known_apps: Vec::new(),
            max_actions: 0,
            max_wall_seconds: 0,
            observation_node_budget: 0,
            verify_completion: false,
            plan_first: false,
            confirm_actions: false,
            approval: None,
            adb_serial: None,
            run_state_chars: runtime::DEFAULT_RUN_STATE_CHARS,
            history_char_budget: 160_000,
        }
    }
}

impl RunOptions {
    pub fn effective_vision_mode(&self) -> String {
        match self.vision_mode.trim().to_ascii_lowercase().as_str() {
            "off" => "off".to_string(),
            "on" => "on".to_string(),
            "only" => "only".to_string(),
            _ => {
                if self.vision {
                    "on".to_string()
                } else {
                    "off".to_string()
                }
            }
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
    #[serde(default)]
    pub trace_path: Option<String>,
}

#[derive(Debug, Clone)]
pub enum AgentEvent {
    Started { goal: String, model: String },
    Step { step: u32 },
    Phase { phase: String },
    ThoughtDelta { text: String },
    CodeDelta { text: String },
    Thought { text: String },
    Plan { subgoals: Vec<Subgoal>, revision: u32 },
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
    ApprovalRequested { approval: PendingApproval },
    ApprovalResolved { id: String },
    Complete { success: bool, message: String },
    Error { message: String },
    Cancelled,
    Finished { summary: RunSummary },
}

struct ActionBatchExec {
    outcome: actions::BatchOutcome,
    timing: BackendTiming,
    after_state: Option<ScreenState>,
    pending_shot: Vec<u8>,
    post_observe_ms: u64,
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
    let vision_mode = options.effective_vision_mode();
    let observe_started = Instant::now();
    let after_result = if vision_mode != "off" {
        backend
            .observe_fresh(false, true)
            .or_else(|_| backend.observe().map(|s| (s, Vec::new())))
    } else if let Some(after) = backend.take_last_state() {
        Ok((after, Vec::new()))
    } else {
        backend.observe().map(|s| (s, Vec::new()))
    };
    let observe_elapsed = observe_started.elapsed().as_millis() as u64;
    let post_timing = backend.take_timing();
    let post_observe_ms = if post_timing.observe_ms > 0 {
        post_timing.observe_ms
    } else {
        observe_elapsed
    };
    let mut after_state = None;
    let mut pending_shot = Vec::new();
    let screen_text = match after_result {
        Ok((after, shot)) => {
            let compact = format_observation_with_budget(&after, options.observation_node_budget);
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
                "settledBy": record.result.get("settledBy"),
            })
        })
        .collect();
    let result_json = json!({
        "ok": outcome.ok,
        "error": outcome.error,
        "failedAction": outcome.failed_action,
        "results": compact_results,
        "actions": outcome.actions_count,
        "postObservation": if after_state.is_some() { "queued" } else { screen_text.as_str() },
    });
    Ok(ActionBatchExec {
        outcome,
        timing,
        after_state,
        pending_shot,
        post_observe_ms,
        result_json,
    })
}

fn emit_step_timing(
    sample: &mut StepTiming,
    step_started: Instant,
    timing: &mut TaskTiming,
    on_event: &mut dyn FnMut(AgentEvent),
) {
    sample.total_ms = step_started.elapsed().as_millis() as u64;
    timing.push(sample.clone());
    on_event(AgentEvent::Timing {
        sample: sample.clone(),
        summary: timing.summary.clone(),
    });
}

fn request_llm(
    llm: &mut dyn LlmClient,
    body: &Value,
    options: &RunOptions,
    cancel: &AtomicBool,
    on_event: &mut dyn FnMut(AgentEvent),
) -> Result<ModelReply, String> {
    let mut request_attempt: u32 = 0;
    loop {
        let mut streamed_any = false;
        let attempt = llm.chat_stream(body, &mut |chunk: StreamChunk| -> bool {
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
            Ok(reply) => return Ok(reply),
            Err(err)
                if options.retry_max > 0
                    && request_attempt < options.retry_max
                    && !streamed_any
                    && is_retryable_llm_error(&err)
                    && !cancel.load(Ordering::SeqCst) =>
            {
                request_attempt += 1;
                let wait_ms = retry_delay_ms(&err, request_attempt, options.retry_base_ms);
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
                if !sleep_cancelable(wait_ms, cancel) {
                    return Ok(ModelReply::default());
                }
                on_event(AgentEvent::Phase {
                    phase: "Waiting for model".to_string(),
                });
                continue;
            }
            Err(err) if request_attempt > 0 && is_retryable_llm_error(&err) => {
                return Err(format!("{err} (after {request_attempt} automatic retries)"));
            }
            Err(err) => return Err(err),
        }
    }
}

fn tool_error_message(messages: &mut Vec<Value>, call_id: &str, err: &str) {
    messages.push(json!({
        "role": "tool",
        "tool_call_id": call_id,
        "content": json!({ "ok": false, "error": err }).to_string(),
    }));
}

fn tool_ok_message(messages: &mut Vec<Value>, call_id: &str, value: &Value) {
    messages.push(json!({
        "role": "tool",
        "tool_call_id": call_id,
        "content": value.to_string(),
    }));
}

struct VerifyOutcome {
    accepted: bool,
    message: String,
    usage: TaskUsage,
    llm_ms: u64,
}

fn verify_completion(
    llm: &mut dyn LlmClient,
    goal: &str,
    state: &ScreenState,
    run_state: &RunState,
    claimed_message: &str,
    options: &RunOptions,
    cancel: &AtomicBool,
    on_event: &mut dyn FnMut(AgentEvent),
) -> Result<VerifyOutcome, String> {
    let verify_tools: Vec<Value> = tools::definitions()
        .into_iter()
        .filter(|d| {
            d.pointer("/function/name").and_then(Value::as_str) == Some("complete")
        })
        .collect();
    let observation = format_observation_with_budget(state, options.observation_node_budget);
    let run_block = run_state.render(Some(state), options.run_state_chars);
    let prompt = format!(
        "You are the completion verifier. Decide whether the task goal is actually satisfied by the current phone screen and run evidence. Do not be generous: check the exact visible state, package, and stated done_when conditions. Reply ONLY by calling complete(success=true, message=\"verified\") only if the evidence proves the goal is complete; otherwise call complete(success=false, message=\"<specific missing/incorrect thing>\").\n\nGoal: {goal}\n\nExecutor claim: {claimed_message}\n\n{run_block}\n\n{observation}"
    );
    llm.set_role("planner");
    let body = json!({
        "model": llm.active_model().unwrap_or_default(),
        "messages": [
            { "role": "system", "content": "You verify task completion from the current phone screen. Use the complete tool." },
            { "role": "user", "content": prompt }
        ],
        "tools": verify_tools,
        "tool_choice": "auto",
        "temperature": 0.0,
    });
    let started = Instant::now();
    let result = request_llm(llm, &body, options, cancel, on_event);
    let elapsed = started.elapsed().as_millis() as u64;
    llm.set_role("executor");
    let reply = result?;
    let usage = reply.usage.clone();
    if reply.tool_name == "complete" {
        let success = arg_bool(&reply.tool_args, "success").unwrap_or(false);
        let message = reply
            .tool_args
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        Ok(VerifyOutcome {
            accepted: success,
            message,
            usage,
            llm_ms: elapsed,
        })
    } else {
        Ok(VerifyOutcome {
            accepted: false,
            message: format!(
                "Verifier returned '{}' instead of complete",
                reply.tool_name
            ),
            usage,
            llm_ms: elapsed,
        })
    }
}

fn fail_run(
    final_status: &mut String,
    final_success: &mut Option<bool>,
    final_message: &mut String,
    final_error: &mut Option<String>,
    message: String,
    on_event: &mut dyn FnMut(AgentEvent),
) {
    *final_status = "failed".to_string();
    *final_success = Some(false);
    *final_message = message.clone();
    *final_error = Some(message.clone());
    on_event(AgentEvent::Error {
        message: message.clone(),
    });
}

/// Run the observe -> plan -> execute -> verify loop until completion, failure,
/// cancellation, or an explicit budget is exhausted.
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

fn request_desktop_approval(
    broker: &safety::ApprovalBroker,
    verdict: &safety::SafetyVerdict,
    action_desc: &str,
    package_name: &str,
    fingerprint: &str,
    step: u32,
    cancel: &AtomicBool,
    trace: &mut RunTrace,
    on_event: &mut dyn FnMut(AgentEvent),
) -> bool {
    let prompt = verdict.prompt();
    let category = verdict.category.clone();
    let reason = verdict.reason.clone();
    let action = action_desc.to_string();
    let pkg = package_name.to_string();
    on_event(AgentEvent::Phase {
        phase: format!("Waiting for approval: {}", verdict.category),
    });
    let mut shown_id = String::new();
    let approved = {
        let mut notify = |pending: &PendingApproval| {
            shown_id = pending.id.clone();
            on_event(AgentEvent::ApprovalRequested {
                approval: pending.clone(),
            });
        };
        broker.request(fingerprint, cancel, &mut notify, |id| {
            safety::make_request(
                prompt.clone(),
                category.clone(),
                reason.clone(),
                action.clone(),
                pkg.clone(),
                id,
            )
        })
    };
    if !shown_id.is_empty() {
        on_event(AgentEvent::ApprovalResolved { id: shown_id });
    }
    trace.record(
        "approval",
        json!({
            "step": step,
            "category": verdict.category,
            "reason": verdict.reason,
            "action": action_desc,
            "approved": approved,
        }),
    );
    approved
}

fn gate_phone_actions(
    raw_actions: &mut [Value],
    state: &ScreenState,
    goal: &str,
    options: &RunOptions,
    step: u32,
    cancel: &AtomicBool,
    trace: &mut RunTrace,
    on_event: &mut dyn FnMut(AgentEvent),
) -> Result<(), String> {
    // Approval flags are runtime-owned. Strip anything the model put in its action
    // arguments so it can never self-approve past the desktop or phone safety gates.
    for action in raw_actions.iter_mut() {
        if let Some(obj) = action.as_object_mut() {
            obj.remove("approved");
            obj.remove("desktopApproved");
        }
    }
    if !options.confirm_actions {
        return Ok(());
    }
    let Some(broker) = options.approval.as_ref() else {
        return Ok(());
    };
    for action in raw_actions.iter_mut() {
        let Some(verdict) = safety::evaluate_phone_action(action, Some(state), goal) else {
            continue;
        };
        if cancel.load(Ordering::SeqCst) {
            return Err("Run cancelled while awaiting approval".to_string());
        }
        let detail = action.to_string();
        let kind = action
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("action");
        let fingerprint = safety::action_fingerprint(
            &verdict.category,
            &format!("{kind}|{detail}"),
        );
        trace.record(
            "approval_required",
            json!({
                "step": step,
                "source": "phone",
                "category": verdict.category,
                "reason": verdict.reason,
                "action": detail,
            }),
        );
        let approved = request_desktop_approval(
            broker,
            &verdict,
            &detail,
            state.package_name.as_str(),
            &fingerprint,
            step,
            cancel,
            trace,
            on_event,
        );
        if !approved {
            return Err(if cancel.load(Ordering::SeqCst) {
                "Run cancelled while awaiting approval".to_string()
            } else {
                format!(
                    "Action rejected on desktop: {} ({})",
                    verdict.category, verdict.reason
                )
            });
        }
        if let Some(obj) = action.as_object_mut() {
            obj.insert("approved".to_string(), json!(true));
        }
    }
    Ok(())
}

fn gate_host_tool(
    registry: &tools::ToolRegistry,
    host_name: &str,
    args: &Value,
    goal: &str,
    options: &RunOptions,
    step: u32,
    cancel: &AtomicBool,
    trace: &mut RunTrace,
    on_event: &mut dyn FnMut(AgentEvent),
) -> Result<(), String> {
    if !options.confirm_actions {
        return Ok(());
    }
    let Some(verdict) = safety::evaluate_host_tool(host_name, args, goal) else {
        return Ok(());
    };
    let Some(broker) = options.approval.as_ref() else {
        return Ok(());
    };
    let detail = format!("{} {}", host_name, args);
    let fingerprint = safety::action_fingerprint(&verdict.category, &detail);
    trace.record(
        "approval_required",
        json!({
            "step": step,
            "source": "host",
            "category": verdict.category,
            "reason": verdict.reason,
            "action": detail,
        }),
    );
    let approved = request_desktop_approval(
        broker,
        &verdict,
        &detail,
        "desktop",
        &fingerprint,
        step,
        cancel,
        trace,
        on_event,
    );
    let _ = registry;
    if approved {
        Ok(())
    } else if cancel.load(Ordering::SeqCst) {
        Err("Run cancelled while awaiting approval".to_string())
    } else {
        Err(format!(
            "Action rejected on desktop: {} ({})",
            verdict.category, verdict.reason
        ))
    }
}

/// Same agent loop as [`run_agent`], optionally with a TypeSafe Jev typed decision
/// model choosing the next action. Jev delegates to the planner/executor LLM when
/// typing, planning, confidence fallback, or errors require it.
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
    let max_actions = options.max_actions;
    let max_wall_seconds = options.max_wall_seconds;
    let vision_mode = options.effective_vision_mode();
    let use_som = vision_mode == "on" || vision_mode == "only";
    let registry = tools::registry();
    let tool_defs = registry.definitions();

    on_event(AgentEvent::Started {
        goal: goal.to_string(),
        model: model_name.to_string(),
    });

    let mut trace = RunTrace::start(goal, model_name);
    let mut run_state = RunState::new(goal);
    let mut guard = ProgressGuard::default();
    let mut messages = vec![
        json!({ "role": "system", "content": options.system_prompt }),
        build_goal_message(goal, options.context.as_deref()),
    ];
    let mut jev_memory: Vec<String> = Vec::new();
    let mut current_state: Option<ScreenState> = None;
    let mut current_shot: Vec<u8> = Vec::new();
    let mut pending_obs: Option<(ScreenState, Vec<u8>)> = None;
    let mut need_observation = true;
    let mut pending_observe_ms: u64 = 0;
    let mut steps = 0u32;
    let mut actions_count = 0u32;
    let mut llm_ms = 0u64;
    let mut usage = TaskUsage::default();
    let mut timing = TaskTiming::default();
    let mut final_status = "failed".to_string();
    let mut final_success: Option<bool> = None;
    let mut final_message = String::new();
    let mut final_error: Option<String> = None;
    let mut verify_rejections = 0u32;

    // Optional explicit planning stage: planner produces subgoals with done_when.
    if options.plan_first && !cancel.load(Ordering::SeqCst) {
        on_event(AgentEvent::Phase {
            phase: "Planning task".to_string(),
        });
        llm.set_role("planner");
        let planning_tools: Vec<Value> = tool_defs
            .iter()
            .filter(|d| {
                matches!(
                    d.pointer("/function/name").and_then(Value::as_str),
                    Some("set_plan")
                )
            })
            .cloned()
            .collect();
        let planning_messages = vec![
            json!({ "role": "system", "content": options.system_prompt }),
            build_goal_message(goal, options.context.as_deref()),
            json!({
                "role": "user",
                "content": "Planning phase. Break the goal into a short ordered list of concrete subgoals, each with an observable done_when condition, and call set_plan. You may not execute phone actions yet. Include verification-friendly conditions such as visible text, installed package, or profile state."
            }),
        ];
        let body = json!({
            "model": llm.active_model().unwrap_or_else(|| model_name.to_string()),
            "messages": planning_messages,
            "tools": planning_tools,
            "tool_choice": "auto",
            "temperature": 0.0,
        });
        let plan_started = Instant::now();
        on_event(AgentEvent::Phase {
            phase: "Waiting for planner model".to_string(),
        });
        match request_llm(llm, &body, options, &cancel, on_event) {
            Ok(reply) if !cancel.load(Ordering::SeqCst) => {
                let elapsed = plan_started.elapsed().as_millis() as u64;
                llm_ms = llm_ms.saturating_add(elapsed);
                usage.add(&reply.usage);
                steps = steps.saturating_add(1);
                let mut sample = StepTiming {
                    step: steps,
                    llm_ms: elapsed,
                    ttft_ms: reply.ttft_ms,
                    tokens_in: reply.usage.prompt_tokens,
                    tokens_out: reply.usage.completion_tokens,
                    phase: "planner".to_string(),
                    ..Default::default()
                };
                if let Some(args_error) = &reply.args_error {
                    trace.record("planner_error", json!({ "error": args_error }));
                } else if reply.tool_name == "set_plan" {
                    match run_state.set_plan(&reply.tool_args) {
                        Ok(summary) => {
                            trace.record(
                                "plan",
                                json!({
                                    "revision": run_state.plan_revision,
                                    "subgoals": run_state.subgoals,
                                    "rationale": reply.tool_args.get("rationale"),
                                }),
                            );
                            on_event(AgentEvent::Plan {
                                subgoals: run_state.subgoals.clone(),
                                revision: run_state.plan_revision,
                            });
                            messages.push(reply.assistant_message.clone());
                            tool_ok_message(
                                &mut messages,
                                &reply.tool_call_id,
                                &json!({
                                    "ok": true,
                                    "message": summary,
                                    "subgoals": run_state.subgoals,
                                }),
                            );
                        }
                        Err(err) => {
                            trace.record("planner_error", json!({ "error": err }));
                            run_state.add_warning(format!("Planner produced invalid plan: {err}"));
                        }
                    }
                } else {
                    trace.record(
                        "planner_ignored",
                        json!({ "tool": reply.tool_name, "args": reply.tool_args }),
                    );
                }
                emit_step_timing(&mut sample, plan_started, &mut timing, on_event);
            }
            Ok(_) => {}
            Err(err) => {
                trace.record("planner_error", json!({ "error": err }));
                run_state.add_warning(format!("Planner call failed ({err}); continuing with executor"));
            }
        }
        llm.set_role("executor");
    }

    'run: loop {
        if cancel.load(Ordering::SeqCst) {
            final_status = "cancelled".to_string();
            final_success = Some(false);
            final_message = "Run cancelled".to_string();
            trace.record("cancelled", json!({ "step": steps }));
            on_event(AgentEvent::Cancelled);
            break 'run;
        }
        if max_wall_seconds > 0 && started_at.elapsed().as_secs() >= max_wall_seconds {
            let msg = format!("Wall-clock budget reached ({max_wall_seconds}s)");
            trace.record("budget", json!({ "kind": "wall_clock", "limit": max_wall_seconds }));
            fail_run(
                &mut final_status,
                &mut final_success,
                &mut final_message,
                &mut final_error,
                msg,
                on_event,
            );
            break 'run;
        }
        if steps >= max_steps {
            let msg = format!("Maximum steps reached ({max_steps})");
            trace.record("budget", json!({ "kind": "steps", "limit": max_steps }));
            fail_run(
                &mut final_status,
                &mut final_success,
                &mut final_message,
                &mut final_error,
                msg,
                on_event,
            );
            break 'run;
        }
        if max_actions > 0 && actions_count >= max_actions {
            let msg = format!("Action budget reached ({max_actions})");
            trace.record("budget", json!({ "kind": "actions", "limit": max_actions }));
            fail_run(
                &mut final_status,
                &mut final_success,
                &mut final_message,
                &mut final_error,
                msg,
                on_event,
            );
            break 'run;
        }

        let step_started = Instant::now();
        let step_number = steps + 1;
        on_event(AgentEvent::Step { step: step_number });
        trace.record(
            "step_start",
            json!({
                "step": step_number,
                "needObservation": need_observation,
                "actions": actions_count,
                "wallMs": started_at.elapsed().as_millis() as u64,
            }),
        );

        // Obtain a fresh observation when needed. After memory-only tools the previous
        // observation remains current; after any effectful action the runtime re-observes.
        if need_observation {
            on_event(AgentEvent::Phase {
                phase: "Observing screen".to_string(),
            });
            let from_reobserve = pending_obs.is_some();
            trace.record(
                "observe_start",
                json!({
                    "step": step_number,
                    "source": if from_reobserve { "reobserve" } else { "observe" },
                    "vision": vision_mode,
                }),
            );
            let obs_started = Instant::now();
            let observed = if let Some(obs) = pending_obs.take() {
                Ok(obs)
            } else if vision_mode != "off" {
                backend.observe_fresh(false, use_som)
            } else {
                backend.observe().map(|s| (s, Vec::new()))
            };
            let elapsed = obs_started.elapsed().as_millis() as u64;
            let bt = backend.take_timing();
            pending_observe_ms = pending_observe_ms.saturating_add(if bt.observe_ms > 0 {
                bt.observe_ms
            } else {
                elapsed
            });
            let (state, shot_bytes) = match observed {
                Ok(pair) => pair,
                Err(e) => {
                    let msg = format!("Observation failed: {e}");
                    trace.record("observation_error", json!({ "error": e }));
                    fail_run(
                        &mut final_status,
                        &mut final_success,
                        &mut final_message,
                        &mut final_error,
                        msg,
                        on_event,
                    );
                    break 'run;
                }
            };
            let observation = if vision_mode == "only" {
                format!(
                    "Vision-only mode: package={} size={}x{} nodes={}. Use the numbered Set-of-Mark badges on the current screenshot; node ids match the badge numbers.",
                    if state.package_name.is_empty() { "unknown" } else { &state.package_name },
                    state.screen_width,
                    state.screen_height,
                    state.nodes.len()
                )
            } else {
                format_observation_with_budget(&state, options.observation_node_budget)
            };
            let run_state_text = run_state.render(Some(&state), options.run_state_chars);
            let full_text = format!("{run_state_text}\n\n{observation}");
            let vision_image = if vision_mode != "off" && !shot_bytes.is_empty() {
                Some(format!(
                    "data:image/jpeg;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(&shot_bytes)
                ))
            } else {
                None
            };
            on_event(AgentEvent::Observation {
                text: observation.clone(),
            });
            trace.record(
                "observation",
                json!({
                    "step": step_number,
                    "package": state.package_name,
                    "snapshotId": state.snapshot_id,
                    "nodes": state.nodes.len(),
                    "text": observation,
                    "runState": run_state_text,
                    "source": if from_reobserve { "reobserve" } else { "observe" },
                }),
            );
            strip_old_images(&mut messages);
            messages.push(observation_message(step_number, &full_text, vision_image));
            summarize_history_history(&mut messages, options.history_char_budget);
            current_state = Some(state.clone());
            current_shot = shot_bytes;
            run_state.package_name = state.package_name.clone();
            need_observation = false;
        }

        let Some(state) = current_state.clone() else {
            let msg = "Observation failed: no current screen state".to_string();
            fail_run(
                &mut final_status,
                &mut final_success,
                &mut final_message,
                &mut final_error,
                msg,
                on_event,
            );
            break 'run;
        };
        let shot_bytes = current_shot.clone();
        // Optional typed decision layer: TypeSafe Jev picks the single next action.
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
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let input = JevInput {
                goal: goal.to_string(),
                observation: format_observation_with_budget(&state, options.observation_node_budget),
                state: state.clone(),
                screenshot: if vision_mode != "off" && !shot_bytes.is_empty() {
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
                    pre_llm_ms = jev_started.elapsed().as_millis() as u64;
                    usage.requests = usage.requests.saturating_add(1);
                    usage.prompt_tokens = usage
                        .prompt_tokens
                        .saturating_add(decision.usage.input_tokens);
                    usage.completion_tokens = usage
                        .completion_tokens
                        .saturating_add(decision.usage.output_tokens);
                    usage.total_tokens = usage.prompt_tokens.saturating_add(usage.completion_tokens);
                    trace.record(
                        "jev",
                        json!({
                            "choice": format!("{:?}", decision.choice),
                            "confidence": decision.confidence,
                            "note": decision.note,
                            "ms": pre_llm_ms,
                        }),
                    );
                    jev_decision = Some(decision);
                }
                Err(err) => {
                    trace.record("jev_error", json!({ "error": err }));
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
                    if max_actions > 0 && actions_count >= max_actions {
                        let msg = format!("Action budget reached ({max_actions})");
                        fail_run(
                            &mut final_status,
                            &mut final_success,
                            &mut final_message,
                            &mut final_error,
                            msg,
                            on_event,
                        );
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
                    let mut raw_actions = vec![action.clone()];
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
                        observe_ms: pending_observe_ms,
                        tokens_in: decision.usage.input_tokens,
                        tokens_out: decision.usage.output_tokens,
                        phase: if vision_mode != "off" {
                            "jev+vision".to_string()
                        } else {
                            "jev".to_string()
                        },
                        ..Default::default()
                    };
                    pending_observe_ms = 0;
                    if let Err(err) = gate_phone_actions(
                        &mut raw_actions,
                        &state,
                        goal,
                        options,
                        steps,
                        &cancel,
                        &mut trace,
                        on_event,
                    ) {
                        trace.record("action_error", json!({ "step": steps, "error": err }));
                        if cancel.load(Ordering::SeqCst) {
                            final_status = "cancelled".to_string();
                            final_success = Some(false);
                            final_message = "Run cancelled".to_string();
                            on_event(AgentEvent::Cancelled);
                            break 'run;
                        }
                        tool_error_message(&mut messages, &call_id, &err);
                        emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                        continue;
                    }
                    match run_action_batch(backend, &raw_actions, &state, steps, options, on_event) {
                        Ok(exec) => {
                            if cancel.load(Ordering::SeqCst) {
                                final_status = "cancelled".to_string();
                                final_success = Some(false);
                                final_message = "Run cancelled".to_string();
                                on_event(AgentEvent::Cancelled);
                                break 'run;
                            }
                            actions_count = actions_count.saturating_add(exec.outcome.actions_count);
                            // Post-action observation is attributed to the next step, matching
                            // the planner/executor path (avoid double counting in timings).
                            pending_observe_ms = pending_observe_ms.saturating_add(exec.post_observe_ms);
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
                                        160
                                    )
                                )
                            };
                            run_state.step = steps;
                            run_state.actions = actions_count;
                            run_state.last_action = summary.clone();
                            run_state.last_result = outcome_brief.clone();
                            jev_memory.push(format!(
                                "Step {}: {} -> {}",
                                steps, summary, outcome_brief
                            ));
                            if jev_memory.len() > 20 {
                                jev_memory.remove(0);
                            }
                            trace.record(
                                "action",
                                json!({
                                    "step": steps,
                                    "source": "jev",
                                    "actions": raw_actions,
                                    "ok": exec.outcome.ok,
                                    "error": exec.outcome.error,
                                    "results": exec.result_json.get("results"),
                                    "actHttpMs": exec.timing.act_http_ms,
                                    "settleMs": exec.timing.settle_ms,
                                    "postObserveMs": exec.post_observe_ms,
                                }),
                            );
                            let mut guard_stop: Option<String> = None;
                            if let Some(after) = exec.after_state.clone() {
                                let sig = runtime::screen_signature(&after);
                                let attempt = format!("{summary}|{}", exec.outcome.ok);
                                match guard.record(&attempt, &sig) {
                                    GuardDecision::Continue => {}
                                    GuardDecision::Warn(msg) => {
                                        run_state.add_warning(msg.clone());
                                        trace.record("guard", json!({ "decision": "warn", "message": msg }));
                                        on_event(AgentEvent::Thought { text: msg.clone() });
                                    }
                                    GuardDecision::Stop(msg) => {
                                        trace.record("guard", json!({ "decision": "stop", "message": msg }));
                                        guard_stop = Some(msg);
                                    }
                                }
                                pending_obs = Some((after, exec.pending_shot.clone()));
                            }
                            need_observation = true;
                            tool_ok_message(&mut messages, &call_id, &exec.result_json);
                            emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                            if let Some(msg) = guard_stop {
                                fail_run(
                                    &mut final_status,
                                    &mut final_success,
                                    &mut final_message,
                                    &mut final_error,
                                    msg,
                                    on_event,
                                );
                                break 'run;
                            }
                            continue;
                        }
                        Err(err) => {
                            tool_error_message(&mut messages, &call_id, &err);
                            trace.record("action_error", json!({ "step": steps, "error": err }));
                            jev_memory.push(format!(
                                "Step {}: {} -> error: {}",
                                steps,
                                summary,
                                truncate(&err, 160)
                            ));
                            if jev_memory.len() > 20 {
                                jev_memory.remove(0);
                            }
                            emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                            continue;
                        }
                    }
                }
                JevChoice::Complete(success) => {
                    steps += 1;
                    llm_ms = llm_ms.saturating_add(pre_llm_ms);
                    let mut message = if *success {
                        format!("Completed: {}", truncate(goal, 160))
                    } else {
                        "TypeSafe Jev reported the goal could not be completed from the current screen."
                            .to_string()
                    };
                    let mut sample = StepTiming {
                        step: steps,
                        llm_ms: pre_llm_ms,
                        observe_ms: pending_observe_ms,
                        tokens_in: decision.usage.input_tokens,
                        tokens_out: decision.usage.output_tokens,
                        phase: "jev".to_string(),
                        ..Default::default()
                    };
                    pending_observe_ms = 0;
                    let mut verified = false;
                    if *success && options.verify_completion {
                        on_event(AgentEvent::Phase {
                            phase: "Verifying completion".to_string(),
                        });
                        match verify_completion(
                            llm,
                            goal,
                            &state,
                            &run_state,
                            &message,
                            options,
                            &cancel,
                            on_event,
                        ) {
                            Ok(outcome) => {
                                llm_ms = llm_ms.saturating_add(outcome.llm_ms);
                                usage.add(&outcome.usage);
                                sample.llm_ms = sample.llm_ms.saturating_add(outcome.llm_ms);
                                sample.tokens_in = sample
                                    .tokens_in
                                    .saturating_add(outcome.usage.prompt_tokens);
                                sample.tokens_out = sample
                                    .tokens_out
                                    .saturating_add(outcome.usage.completion_tokens);
                                steps = steps.saturating_add(1);
                                sample.step = steps;
                                run_state.step = steps;
                                trace.record(
                                    "verify",
                                    json!({
                                        "step": steps,
                                        "accepted": outcome.accepted,
                                        "message": outcome.message,
                                        "llmMs": outcome.llm_ms,
                                        "source": "jev",
                                    }),
                                );
                                if !outcome.accepted {
                                    verify_rejections += 1;
                                    let reason = if outcome.message.trim().is_empty() {
                                        "completion is not proven by the current screen".to_string()
                                    } else {
                                        outcome.message.clone()
                                    };
                                    run_state.add_warning(format!(
                                        "Verifier rejected completion: {reason}"
                                    ));
                                    let call_id = format!("call_jev_verify_{}", now_ms());
                                    messages.push(json!({
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [{
                                            "id": call_id,
                                            "type": "function",
                                            "function": {
                                                "name": "complete",
                                                "arguments": json!({
                                                    "success": true,
                                                    "message": message,
                                                }).to_string(),
                                            }
                                        }]
                                    }));
                                    tool_ok_message(
                                        &mut messages,
                                        &call_id,
                                        &json!({
                                            "ok": false,
                                            "verified": false,
                                            "error": format!("Verifier rejected completion: {reason}. Fix the issue and then call complete again."),
                                        }),
                                    );
                                    jev_memory.push(format!(
                                        "Step {}: completion rejected by verifier -> {}; fix and try again",
                                        steps,
                                        truncate(&reason, 160)
                                    ));
                                    if jev_memory.len() > 20 {
                                        jev_memory.remove(0);
                                    }
                                    emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                                    if verify_rejections >= 3 {
                                        let msg = format!(
                                            "Completion verification rejected 3 times: {reason}"
                                        );
                                        fail_run(
                                            &mut final_status,
                                            &mut final_success,
                                            &mut final_message,
                                            &mut final_error,
                                            msg,
                                            on_event,
                                        );
                                        break 'run;
                                    }
                                    continue;
                                }
                                if !outcome.message.trim().is_empty()
                                    && !outcome.message.eq_ignore_ascii_case("verified")
                                {
                                    message = outcome.message;
                                }
                                verified = true;
                            }
                            Err(err) => {
                                trace.record(
                                    "verify_error",
                                    json!({ "step": steps, "error": err, "source": "jev" }),
                                );
                                run_state.add_warning(format!(
                                    "Completion verifier unavailable ({err}); accepting Jev completion"
                                ));
                            }
                        }
                    }
                    final_success = Some(*success);
                    final_message = message.clone();
                    if *success {
                        final_status = "completed".to_string();
                        final_error = None;
                    } else {
                        final_status = "failed".to_string();
                        final_error = Some(message.clone());
                    }
                    trace.record(
                        "complete",
                        json!({
                            "step": steps,
                            "success": *success,
                            "message": message,
                            "source": "jev",
                            "verified": verified,
                        }),
                    );
                    on_event(AgentEvent::Complete {
                        success: *success,
                        message,
                    });
                    emit_step_timing(&mut sample, step_started, &mut timing, on_event);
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

        llm.set_role("executor");
        let body = json!({
            "model": llm.active_model().unwrap_or_else(|| model_name.to_string()),
            "messages": messages,
            "tools": tool_defs,
            "tool_choice": "auto",
            "temperature": options.temperature,
        });
        trace.record(
            "llm_start",
            json!({
                "step": steps + 1,
                "model": llm.active_model(),
                "messages": messages.len(),
                "toolCount": body.get("tools").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0),
            }),
        );
        let llm_started = Instant::now();
        on_event(AgentEvent::Phase {
            phase: "Waiting for model".to_string(),
        });
        let reply_result = request_llm(llm, &body, options, &cancel, on_event);
        let llm_elapsed_ms = llm_started.elapsed().as_millis() as u64;
        llm_ms = llm_ms.saturating_add(pre_llm_ms).saturating_add(llm_elapsed_ms);
        if cancel.load(Ordering::SeqCst) {
            final_status = "cancelled".to_string();
            final_success = Some(false);
            final_message = "Run cancelled".to_string();
            trace.record("cancelled", json!({ "step": steps }));
            on_event(AgentEvent::Cancelled);
            break 'run;
        }
        let reply = match reply_result {
            Ok(reply) => reply,
            Err(err) => {
                let message = if err.starts_with("LLM request failed:") {
                    err
                } else {
                    format!("LLM request failed: {err}")
                };
                trace.record("llm_error", json!({ "step": steps, "error": message }));
                fail_run(
                    &mut final_status,
                    &mut final_success,
                    &mut final_message,
                    &mut final_error,
                    message,
                    on_event,
                );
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
        trace.record(
            "llm",
            json!({
                "step": steps,
                "model": llm.active_model(),
                "tool": reply.tool_name,
                "args": reply.tool_args,
                "thought": reply.thought,
                "usage": reply.usage,
                "llmMs": llm_elapsed_ms,
                "ttftMs": reply.ttft_ms,
                "phase": format!("executor:{}", reply.tool_name),
            }),
        );
        let mut sample = StepTiming {
            step: steps,
            llm_ms: llm_elapsed_ms.saturating_add(pre_llm_ms),
            ttft_ms: reply.ttft_ms,
            observe_ms: pending_observe_ms,
            tokens_in: reply.usage.prompt_tokens,
            tokens_out: reply.usage.completion_tokens,
            phase: if pre_llm_ms > 0 {
                format!("jev-delegate+{}", reply.tool_name)
            } else {
                format!("executor:{}", reply.tool_name)
            },
            ..Default::default()
        };
        pending_observe_ms = 0;
        run_state.step = steps;
        run_state.actions = actions_count;

        if let Some(err) = &reply.args_error {
            tool_error_message(&mut messages, &reply.tool_call_id, err);
            emit_step_timing(&mut sample, step_started, &mut timing, on_event);
            continue;
        }

        match reply.tool_name.as_str() {
            "actions" => {
                let mut raw_actions = match reply.tool_args.get("actions").and_then(Value::as_array) {
                    Some(list) if !list.is_empty() => list.clone(),
                    _ => {
                        tool_error_message(
                            &mut messages,
                            &reply.tool_call_id,
                            "actions requires a non-empty 'actions' array",
                        );
                        emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                        continue;
                    }
                };
                if max_actions > 0 && actions_count >= max_actions {
                    let msg = format!("Action budget reached ({max_actions})");
                    trace.record("budget", json!({ "kind": "actions", "limit": max_actions }));
                    fail_run(
                        &mut final_status,
                        &mut final_success,
                        &mut final_message,
                        &mut final_error,
                        msg,
                        on_event,
                    );
                    break 'run;
                }
                if max_actions > 0
                    && (actions_count.saturating_add(raw_actions.len() as u32)) > max_actions
                {
                    let remaining = max_actions.saturating_sub(actions_count);
                    tool_error_message(
                        &mut messages,
                        &reply.tool_call_id,
                        &format!(
                            "action budget allows at most {remaining} more action(s) in this run; split or finish up"
                        ),
                    );
                    emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                    continue;
                }
                if let Err(err) = gate_phone_actions(
                    &mut raw_actions,
                    &state,
                    goal,
                    options,
                    steps,
                    &cancel,
                    &mut trace,
                    on_event,
                ) {
                    trace.record("action_error", json!({ "step": steps, "error": err }));
                    if cancel.load(Ordering::SeqCst) {
                        final_status = "cancelled".to_string();
                        final_success = Some(false);
                        final_message = "Run cancelled".to_string();
                        on_event(AgentEvent::Cancelled);
                        break 'run;
                    }
                    tool_error_message(&mut messages, &reply.tool_call_id, &err);
                    emit_step_timing(&mut sample, step_started, &mut timing, on_event);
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
                        trace.record("action_error", json!({ "step": steps, "error": err }));
                        tool_error_message(&mut messages, &reply.tool_call_id, &err);
                        emit_step_timing(&mut sample, step_started, &mut timing, on_event);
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
                actions_count = actions_count.saturating_add(exec.outcome.actions_count);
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
                            160
                        )
                    )
                };
                let action_key = format!(
                    "actions:{}",
                    raw_actions
                        .iter()
                        .map(|a| a.to_string())
                        .collect::<Vec<_>>()
                        .join(";")
                );
                run_state.actions = actions_count;
                run_state.last_action = truncate(&action_key, 240);
                run_state.last_result = outcome_brief.clone();
                jev_memory.push(format!(
                    "Step {}: planner ran {} action(s) -> {}",
                    steps,
                    raw_actions.len(),
                    outcome_brief
                ));
                if jev_memory.len() > 20 {
                    jev_memory.remove(0);
                }
                trace.record(
                    "action",
                    json!({
                        "step": steps,
                        "source": "executor",
                        "actions": raw_actions,
                        "ok": exec.outcome.ok,
                        "error": exec.outcome.error,
                        "results": exec.result_json.get("results"),
                        "actHttpMs": exec.timing.act_http_ms,
                        "settleMs": exec.timing.settle_ms,
                        "postObserveMs": exec.post_observe_ms,
                    }),
                );
                let mut guard_stop: Option<String> = None;
                let mut guard_warning: Option<String> = None;
                if let Some(after) = exec.after_state.clone() {
                    let sig = runtime::screen_signature(&after);
                    let attempt = format!("{action_key}|{}", exec.outcome.ok);
                    match guard.record(&attempt, &sig) {
                        GuardDecision::Continue => {}
                        GuardDecision::Warn(msg) => {
                            run_state.add_warning(msg.clone());
                            trace.record("guard", json!({ "decision": "warn", "message": msg }));
                            on_event(AgentEvent::Thought { text: msg.clone() });
                            guard_warning = Some(msg);
                        }
                        GuardDecision::Stop(msg) => {
                            trace.record("guard", json!({ "decision": "stop", "message": msg }));
                            guard_stop = Some(msg);
                        }
                    }
                    // Attribute post-action observation time to the next step.
                    pending_observe_ms = pending_observe_ms
                        .saturating_add(exec.post_observe_ms);
                    pending_obs = Some((after, exec.pending_shot.clone()));
                }
                need_observation = true;
                let mut result = exec.result_json.clone();
                if let Some(warn) = guard_warning {
                    result["guardWarning"] = json!(warn);
                }
                tool_ok_message(&mut messages, &reply.tool_call_id, &result);
                sample.observe_ms = 0;
                emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                if let Some(msg) = guard_stop {
                    fail_run(
                        &mut final_status,
                        &mut final_success,
                        &mut final_message,
                        &mut final_error,
                        msg,
                        on_event,
                    );
                    break 'run;
                }
                continue;
            }
            "set_plan" => {
                match run_state.set_plan(&reply.tool_args) {
                    Ok(summary) => {
                        trace.record(
                            "plan",
                            json!({
                                "step": steps,
                                "revision": run_state.plan_revision,
                                "subgoals": run_state.subgoals,
                                "rationale": reply.tool_args.get("rationale"),
                            }),
                        );
                        on_event(AgentEvent::Plan {
                            subgoals: run_state.subgoals.clone(),
                            revision: run_state.plan_revision,
                        });
                        tool_ok_message(
                            &mut messages,
                            &reply.tool_call_id,
                            &json!({
                                "ok": true,
                                "message": summary,
                                "subgoals": run_state.subgoals,
                            }),
                        );
                    }
                    Err(err) => {
                        tool_error_message(&mut messages, &reply.tool_call_id, &err);
                    }
                }
                need_observation = false;
                emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                continue;
            }
            "note" => {
                let text = reply
                    .tool_args
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match run_state.add_note(text) {
                    Ok(message) => {
                        trace.record("note", json!({ "step": steps, "text": text }));
                        tool_ok_message(
                            &mut messages,
                            &reply.tool_call_id,
                            &json!({ "ok": true, "message": message }),
                        );
                    }
                    Err(err) => {
                        tool_error_message(&mut messages, &reply.tool_call_id, &err);
                    }
                }
                need_observation = false;
                emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                continue;
            }
            "look" => {
                let mode = reply
                    .tool_args
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("full");
                let force_ocr = mode == "ocr" || options.fast_ocr;
                on_event(AgentEvent::Phase {
                    phase: "Refreshing screen".to_string(),
                });
                let observe_started = Instant::now();
                let observed = if vision_mode != "off" {
                    backend.observe_fresh(force_ocr, use_som)
                } else {
                    let state = if force_ocr {
                        backend.observe_ocr()
                    } else {
                        backend.observe()
                    };
                    state.map(|s| (s, Vec::new()))
                };
                let elapsed = observe_started.elapsed().as_millis() as u64;
                let bt = backend.take_timing();
                let observe_ms = if bt.observe_ms > 0 { bt.observe_ms } else { elapsed };
                pending_observe_ms = pending_observe_ms.saturating_add(observe_ms);
                match observed {
                    Ok((state, shot)) => {
                        trace.record(
                            "look",
                            json!({
                                "step": steps,
                                "mode": mode,
                                "nodes": state.nodes.len(),
                                "snapshotId": state.snapshot_id,
                                "observeMs": observe_ms,
                            }),
                        );
                        pending_obs = Some((state, shot));
                        need_observation = true;
                        tool_ok_message(
                            &mut messages,
                            &reply.tool_call_id,
                            &json!({
                                "ok": true,
                                "mode": mode,
                                "message": "Fresh observation queued in the next message.",
                            }),
                        );
                    }
                    Err(e) => {
                        trace.record("look_error", json!({ "step": steps, "error": e }));
                        tool_error_message(
                            &mut messages,
                            &reply.tool_call_id,
                            &format!("Observation failed: {e}"),
                        );
                        need_observation = false;
                    }
                }
                emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                continue;
            }
            "complete" => {
                let success = arg_bool(&reply.tool_args, "success").unwrap_or(false);
                let mut message = reply
                    .tool_args
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if success && options.verify_completion {
                    on_event(AgentEvent::Phase {
                        phase: "Verifying completion".to_string(),
                    });
                    match verify_completion(
                        llm,
                        goal,
                        &state,
                        &run_state,
                        &message,
                        options,
                        &cancel,
                        on_event,
                    ) {
                        Ok(outcome) => {
                            llm_ms = llm_ms.saturating_add(outcome.llm_ms);
                            usage.add(&outcome.usage);
                            steps = steps.saturating_add(1);
                            run_state.step = steps;
                            trace.record(
                                "verify",
                                json!({
                                    "step": steps,
                                    "accepted": outcome.accepted,
                                    "message": outcome.message,
                                    "llmMs": outcome.llm_ms,
                                }),
                            );
                            if !outcome.accepted {
                                verify_rejections += 1;
                                let reason = if outcome.message.trim().is_empty() {
                                    "completion is not proven by the current screen".to_string()
                                } else {
                                    outcome.message.clone()
                                };
                                run_state.add_warning(format!("Verifier rejected completion: {reason}"));
                                tool_ok_message(
                                    &mut messages,
                                    &reply.tool_call_id,
                                    &json!({
                                        "ok": false,
                                        "verified": false,
                                        "error": format!("Verifier rejected completion: {reason}. Fix the issue and then call complete again."),
                                    }),
                                );
                                emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                                if verify_rejections >= 3 {
                                    let msg = format!(
                                        "Completion verification rejected 3 times: {reason}"
                                    );
                                    fail_run(
                                        &mut final_status,
                                        &mut final_success,
                                        &mut final_message,
                                        &mut final_error,
                                        msg,
                                        on_event,
                                    );
                                    break 'run;
                                }
                                continue;
                            }
                            if !outcome.message.trim().is_empty()
                                && !outcome.message.eq_ignore_ascii_case("verified")
                            {
                                message = outcome.message;
                            }
                        }
                        Err(err) => {
                            trace.record(
                                "verify_error",
                                json!({ "step": steps, "error": err }),
                            );
                            run_state.add_warning(format!(
                                "Completion verifier unavailable ({err}); accepting executor completion"
                            ));
                        }
                    }
                }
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
                trace.record(
                    "complete",
                    json!({
                        "step": steps,
                        "success": success,
                        "message": message,
                        "verified": options.verify_completion && success,
                    }),
                );
                on_event(AgentEvent::Complete {
                    success,
                    message,
                });
                emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                break 'run;
            }
            host_name if registry.is_host(host_name) => {
                if let Err(err) = gate_host_tool(
                    registry,
                    host_name,
                    &reply.tool_args,
                    goal,
                    options,
                    steps,
                    &cancel,
                    &mut trace,
                    on_event,
                ) {
                    trace.record("action_error", json!({ "step": steps, "error": err }));
                    if cancel.load(Ordering::SeqCst) {
                        final_status = "cancelled".to_string();
                        final_success = Some(false);
                        final_message = "Run cancelled".to_string();
                        on_event(AgentEvent::Cancelled);
                        break 'run;
                    }
                    tool_error_message(&mut messages, &reply.tool_call_id, &err);
                    emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                    continue;
                }
                on_event(AgentEvent::Phase {
                    phase: format!("Running host tool {host_name}"),
                });
                let host_started = Instant::now();
                let result = registry
                    .run_host(host_name, &reply.tool_args, options.adb_serial.as_deref())
                    .unwrap_or_else(|| Err(format!("Unknown host tool '{host_name}'")));
                let exec_ms = host_started.elapsed().as_millis() as u64;
                let (ok, value) = match result {
                    Ok(value) => (value.get("ok").and_then(Value::as_bool).unwrap_or(true), value),
                    Err(err) => (false, json!({ "ok": false, "error": err })),
                };
                let display = serde_json::to_string_pretty(&json!({
                    host_name: reply.tool_args,
                }))
                .unwrap_or_else(|_| host_name.to_string());
                on_event(AgentEvent::CodeResult {
                    step: steps,
                    code: display,
                    ok,
                    error: value.get("error").and_then(Value::as_str).map(str::to_string),
                    failed_statement: None,
                    logs: vec![value.clone()],
                    actions: Vec::new(),
                    observations: 0,
                    exec_ms,
                    streamed: false,
                    completed: None,
                });
                trace.record(
                    "host_tool",
                    json!({
                        "step": steps,
                        "name": host_name,
                        "args": reply.tool_args,
                        "ok": ok,
                        "result": value,
                        "execMs": exec_ms,
                    }),
                );
                tool_ok_message(&mut messages, &reply.tool_call_id, &value);
                // Install and ADB activity can change device state; force fresh observation.
                need_observation = matches!(host_name, "install_apk" | "android_shell");
                emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                continue;
            }
            other => {
                let available: Vec<String> = registry
                    .specs()
                    .iter()
                    .map(|s| s.name.clone())
                    .collect();
                tool_error_message(
                    &mut messages,
                    &reply.tool_call_id,
                    &format!(
                        "Unknown tool '{other}'. Available tools: {}",
                        available.join(", ")
                    ),
                );
                need_observation = false;
                emit_step_timing(&mut sample, step_started, &mut timing, on_event);
                continue;
            }
        }
    }

    usage.total_tokens = usage.prompt_tokens.saturating_add(usage.completion_tokens);
    let wall_ms = now_ms().saturating_sub(started_at_ms);
    if final_status == "failed" && final_message.is_empty() {
        final_message = final_error
            .clone()
            .unwrap_or_else(|| "Task failed".to_string());
    }
    let trace_path = trace.path();
    trace.record(
        "finish",
        json!({
            "status": final_status,
            "success": final_success,
            "message": final_message,
            "error": final_error,
            "steps": steps,
            "actions": actions_count,
            "wallMs": wall_ms,
            "usage": usage,
            "plan": run_state.subgoals,
            "notes": run_state.notes,
            "warnings": run_state.warnings,
        }),
    );
    let _ = started_at.elapsed();
    let summary = RunSummary {
        status: final_status,
        success: final_success,
        message: final_message,
        error: final_error,
        steps,
        actions: actions_count,
        llm_ms,
        usage,
        timing,
        wall_ms,
        trace_path,
    };
    on_event(AgentEvent::Finished {
        summary: summary.clone(),
    });
    summary
}

// ---------------------------------------------------------------------------
// Model router: named profiles, cooldown, automatic failover
// ---------------------------------------------------------------------------

struct RouteEntry {
    profile: ModelProfile,
    client: OpenAiLlm,
    cooldown_until: Option<Instant>,
}

/// Routes planner/executor/verifier requests across named model profiles and falls
/// back automatically on 429/503/timeouts. Cooling profiles are skipped until their
/// cooldown expires; if every profile is cooling the runtime retries with a visible pause.
pub struct ModelRouter {
    entries: Vec<RouteEntry>,
    planner_profile: String,
    executor_profile: String,
    fallback_profiles: Vec<String>,
    pause_seconds: u64,
    role: String,
    last_model: Option<String>,
}

impl ModelRouter {
    pub fn from_settings(settings: &LlmSettings) -> Result<Self, String> {
        settings.validate()?;
        let primary = settings.primary_profile();
        let mut profiles: Vec<ModelProfile> = Vec::new();
        let mut push_unique = |profile: ModelProfile| {
            if !profiles.iter().any(|p| {
                p.provider.eq_ignore_ascii_case(&profile.provider)
                    && p.base_url.eq_ignore_ascii_case(&profile.base_url)
                    && p.model.eq_ignore_ascii_case(&profile.model)
            }) {
                profiles.push(profile);
            }
        };
        push_unique(primary);
        for profile in &settings.profiles {
            push_unique(profile.clone());
        }
        if !settings.planner_profile.trim().is_empty() {
            push_unique(settings.resolved_profile(&settings.planner_profile));
        }
        if !settings.executor_profile.trim().is_empty() {
            push_unique(settings.resolved_profile(&settings.executor_profile));
        }
        for name in &settings.fallback_profiles {
            push_unique(settings.resolved_profile(name));
        }
        let mut entries = Vec::new();
        for profile in profiles {
            settings.validate_profile(&profile)?;
            let cfg = LlmConfig {
                base_url: profile.base_url.trim().trim_end_matches('/').to_string(),
                api_key: settings.api_key_for_profile(&profile),
                model: profile.model.trim().to_string(),
                temperature: settings.temperature,
            };
            entries.push(RouteEntry {
                profile,
                client: OpenAiLlm::new(cfg),
                cooldown_until: None,
            });
        }
        Ok(Self {
            entries,
            planner_profile: settings.planner_profile.trim().to_string(),
            executor_profile: settings.executor_profile.trim().to_string(),
            fallback_profiles: settings.fallback_profiles.clone(),
            pause_seconds: settings.provider_pause_seconds.max(1),
            role: "executor".to_string(),
            last_model: None,
        })
    }

    fn role_profile_name(&self) -> String {
        match self.role.as_str() {
            "planner" | "verifier" if !self.planner_profile.is_empty() => {
                self.planner_profile.clone()
            }
            "executor" if !self.executor_profile.is_empty() => self.executor_profile.clone(),
            _ => String::new(),
        }
    }

    fn ordered_indices(&self) -> Vec<usize> {
        let mut order: Vec<usize> = Vec::new();
        let push_name = |name: &str, order: &mut Vec<usize>, entries: &[RouteEntry]| {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return;
            }
            if let Some(idx) = entries.iter().position(|e| {
                e.profile.name.eq_ignore_ascii_case(trimmed)
                    || e.profile.model.eq_ignore_ascii_case(trimmed)
            }) {
                if !order.contains(&idx) {
                    order.push(idx);
                }
            }
        };
        let role_name = self.role_profile_name();
        push_name(&role_name, &mut order, &self.entries);
        if self.role == "executor" && self.planner_profile.trim().is_empty() {
            // primary already added by fallback names
        }
        for name in &self.fallback_profiles {
            push_name(name, &mut order, &self.entries);
        }
        for idx in 0..self.entries.len() {
            if !order.contains(&idx) {
                order.push(idx);
            }
        }
        order
    }

    fn select_body_model(&self, body: &Value, entry: &RouteEntry) -> Value {
        let mut next = body.clone();
        if let Some(obj) = next.as_object_mut() {
            obj.insert("model".to_string(), json!(entry.profile.model));
        }
        next
    }

    fn cooldown_error(&self) -> String {
        let wait = self
            .entries
            .iter()
            .filter_map(|e| e.cooldown_until)
            .map(|until| until.saturating_duration_since(Instant::now()).as_secs().saturating_add(1))
            .min()
            .unwrap_or(self.pause_seconds);
        format!(
            "LLM HTTP 429: all model profiles are cooling down; retry after ~{wait}s"
        )
    }
}

impl LlmClient for ModelRouter {
    fn set_role(&mut self, role: &str) {
        self.role = role.to_string();
    }

    fn active_model(&self) -> Option<String> {
        if let Some(found) = &self.last_model {
            return Some(found.clone());
        }
        let order = self.ordered_indices();
        order
            .first()
            .and_then(|idx| self.entries.get(*idx))
            .map(|e| e.profile.model.clone())
    }

    fn chat(&mut self, body: &Value) -> Result<Value, String> {
        let order = self.ordered_indices();
        let mut last_error = None;
        let mut skipped_cooling = false;
        for idx in order {
            let now = Instant::now();
            if let Some(until) = self.entries[idx].cooldown_until {
                if until > now {
                    skipped_cooling = true;
                    continue;
                }
            }
            let routed_body = self.select_body_model(body, &self.entries[idx]);
            match self.entries[idx].client.chat(&routed_body) {
                Ok(value) => {
                    self.entries[idx].cooldown_until = None;
                    self.last_model = Some(self.entries[idx].profile.model.clone());
                    return Ok(value);
                }
                Err(err) => {
                    if is_retryable_llm_error(&err) {
                        let wait = Duration::from_secs(self.pause_seconds);
                        self.entries[idx].cooldown_until = Some(Instant::now() + wait);
                        last_error = Some(err);
                        continue;
                    }
                    return Err(err);
                }
            }
        }
        if skipped_cooling {
            return Err(self.cooldown_error());
        }
        Err(last_error.unwrap_or_else(|| "No model profiles configured".to_string()))
    }

    fn chat_stream(
        &mut self,
        body: &Value,
        on_chunk: &mut dyn FnMut(StreamChunk) -> bool,
    ) -> Result<ModelReply, String> {
        let order = self.ordered_indices();
        let mut last_error = None;
        let mut skipped_cooling = false;
        for idx in order {
            let now = Instant::now();
            if let Some(until) = self.entries[idx].cooldown_until {
                if until > now {
                    skipped_cooling = true;
                    continue;
                }
            }
            let routed_body = self.select_body_model(body, &self.entries[idx]);
            match self.entries[idx].client.chat_stream(&routed_body, on_chunk) {
                Ok(reply) => {
                    self.entries[idx].cooldown_until = None;
                    self.last_model = Some(self.entries[idx].profile.model.clone());
                    return Ok(reply);
                }
                Err(err) => {
                    if is_retryable_llm_error(&err) {
                        let wait = Duration::from_secs(self.pause_seconds);
                        self.entries[idx].cooldown_until = Some(Instant::now() + wait);
                        last_error = Some(err);
                        continue;
                    }
                    return Err(err);
                }
            }
        }
        if skipped_cooling {
            return Err(self.cooldown_error());
        }
        Err(last_error.unwrap_or_else(|| "No model profiles configured".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ui::NodeBounds;

    fn sample_state(label: &str) -> ScreenState {
        ScreenState {
            package_name: "com.demo".into(),
            screen_width: 1000,
            screen_height: 2000,
            nodes: vec![UiNode {
                id: 1,
                cls: "android.widget.Button".into(),
                label: label.into(),
                bounds: NodeBounds {
                    left: 10,
                    top: 20,
                    right: 110,
                    bottom: 70,
                },
                clickable: true,
                ..Default::default()
            }],
            truncated_count: 0,
            snapshot_id: "snap-1".into(),
        }
    }

    struct FakeLlm {
        replies: Vec<Result<Value, String>>,
        calls: usize,
        bodies: Vec<Value>,
    }

    impl FakeLlm {
        fn with_replies(replies: Vec<Result<Value, String>>) -> Self {
            Self {
                replies,
                calls: 0,
                bodies: Vec::new(),
            }
        }
    }

    impl LlmClient for FakeLlm {
        fn chat(&mut self, _body: &Value) -> Result<Value, String> {
            Err("unused".into())
        }

        fn chat_stream(
            &mut self,
            body: &Value,
            _on_chunk: &mut dyn FnMut(StreamChunk) -> bool,
        ) -> Result<ModelReply, String> {
            self.bodies.push(body.clone());
            let next = if self.calls < self.replies.len() {
                self.replies[self.calls].clone()
            } else {
                Err("no more replies".into())
            };
            self.calls += 1;
            next.and_then(|resp| parse_model_reply(&resp))
        }
    }

    fn tool_reply(name: &str, args: Value) -> Result<Value, String> {
        Ok(json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{
                        "id": format!("call_{name}"),
                        "type": "function",
                        "function": { "name": name, "arguments": args.to_string() }
                    }]
                }
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
        }))
    }

    struct LoopBackend {
        batches: Vec<Vec<Value>>,
        labels: Vec<&'static str>,
        observes: usize,
    }

    impl LoopBackend {
        fn new(labels: Vec<&'static str>) -> Self {
            Self {
                batches: Vec::new(),
                labels,
                observes: 0,
            }
        }

        fn next_state(&mut self) -> ScreenState {
            let idx = self.observes.min(self.labels.len().saturating_sub(1));
            self.observes += 1;
            sample_state(self.labels[idx])
        }
    }

    impl AgentBackend for LoopBackend {
        fn observe(&mut self) -> Result<ScreenState, String> {
            Ok(self.next_state())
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

    fn options_without_caps() -> RunOptions {
        let mut options = RunOptions::default();
        options.retry_base_ms = 1;
        options.retry_max = 1;
        options
    }

    #[test]
    fn format_observation_has_no_hidden_node_cap_and_includes_bounds() {
        let mut state = sample_state("Go");
        for id in 2..90 {
            state.nodes.push(UiNode {
                id,
                cls: "android.widget.TextView".into(),
                label: format!("Row {id}"),
                bounds: NodeBounds {
                    left: 1,
                    top: id as i32 * 10,
                    right: 100,
                    bottom: id as i32 * 10 + 8,
                },
                ..Default::default()
            });
        }
        let text = format_observation(&state);
        assert!(text.contains("Row 89"));
        assert!(!text.contains("more nodes not shown"));
        assert!(text.contains("@10,20,110,70"));
        let budgeted = format_observation_with_budget(&state, 5);
        assert!(budgeted.contains("node budget=5"));
    }

    #[test]
    fn parses_tool_reply_and_retry_policy() {
        let reply = parse_model_reply(&tool_reply("note", json!({"text":"hi"})).unwrap()).unwrap();
        assert_eq!(reply.tool_name, "note");
        assert_eq!(reply.tool_args["text"], "hi");
        assert!(is_retryable_llm_error("LLM HTTP 503: unavailable"));
        assert!(is_retryable_llm_error("LLM HTTP 429: rate limit"));
        assert!(!is_retryable_llm_error("LLM HTTP 401: bad key"));
        assert_eq!(retry_delay_ms("[retry-after=2]", 1, 100), 2000);
    }

    #[test]
    fn run_agent_executes_actions_reobserves_and_plans_notes_and_completes() {
        let mut backend = LoopBackend::new(vec!["Open", "Display", "Battery"]);
        let mut llm = FakeLlm::with_replies(vec![
            tool_reply("set_plan", json!({"subgoals":[{"title":"Open battery","done_when":"Battery screen shows"}]})),
            tool_reply("actions", json!({"actions":[{"action":"click","target":"#1"}]})),
            tool_reply("note", json!({"text":"Opened battery"})),
            tool_reply("complete", json!({"success":true,"message":"Battery open"})),
        ]);
        let mut events = Vec::new();
        let summary = run_agent(
            "Open battery settings",
            &mut backend,
            &mut llm,
            "fake-model",
            &options_without_caps(),
            Arc::new(AtomicBool::new(false)),
            &mut |event| events.push(format!("{event:?}")),
        );
        assert_eq!(summary.status, "completed");
        assert_eq!(summary.success, Some(true));
        assert_eq!(summary.steps, 4);
        assert_eq!(summary.actions, 1);
        assert_eq!(backend.batches.len(), 1);
        assert_eq!(backend.batches[0][0]["selector"], "#1");
        assert_eq!(backend.batches[0][0]["snapshotId"], "snap-1");
        assert!(summary.trace_path.is_some());
        assert!(events.iter().any(|e| e.contains("Plan")));
        // history includes observation messages and tool pairs
        let sent = &llm.bodies[1]["messages"].as_array().unwrap();
        assert!(sent.iter().any(|m| m.get("role").and_then(Value::as_str) == Some("tool")));
        assert!(sent.iter().any(|m| m.get("role").and_then(Value::as_str) == Some("user")
            && message_text(m).contains("Run state:")));
    }

    #[test]
    fn run_agent_retries_transient_provider_errors_then_continues() {
        let mut backend = LoopBackend::new(vec!["Home"]);
        let mut llm = FakeLlm::with_replies(vec![
            Err("LLM HTTP 503: high demand".into()),
            tool_reply("complete", json!({"success":true,"message":"done"})),
        ]);
        let mut options = options_without_caps();
        options.retry_max = 2;
        let mut events = Vec::new();
        let summary = run_agent(
            "Say done",
            &mut backend,
            &mut llm,
            "fake-model",
            &options,
            Arc::new(AtomicBool::new(false)),
            &mut |event| events.push(format!("{event:?}")),
        );
        assert_eq!(summary.status, "completed");
        assert_eq!(llm.calls, 2);
        assert!(events.iter().any(|e| e.contains("retrying")));
    }

    #[test]
    fn run_agent_verifies_completion_and_rejects_false_claim() {
        let mut backend = LoopBackend::new(vec!["Home", "Settings"]);
        let mut llm = FakeLlm::with_replies(vec![
            tool_reply("complete", json!({"success":true,"message":"done"})),
            tool_reply("complete", json!({"success":false,"message":"Goal screen not visible"})),
            tool_reply("complete", json!({"success":true,"message":"Fixed"})),
            tool_reply("complete", json!({"success":true,"message":"verified"})),
        ]);
        let mut options = options_without_caps();
        options.verify_completion = true;
        let summary = run_agent(
            "Reach settings",
            &mut backend,
            &mut llm,
            "fake-model",
            &options,
            Arc::new(AtomicBool::new(false)),
            &mut |_| {},
        );
        assert_eq!(summary.status, "completed");
        assert!(summary.steps >= 3);
        assert!(llm.calls >= 4);
    }

    #[test]
    fn run_agent_progress_guard_warns_then_stops_on_unchanged_screen() {
        let mut backend = LoopBackend::new(vec!["Same"]);
        let replies: Vec<Result<Value, String>> = (0..10)
            .map(|_| {
                tool_reply(
                    "actions",
                    json!({"actions":[{"action":"click","target":"#1"}]}),
                )
            })
            .collect();
        let mut llm = FakeLlm::with_replies(replies);
        let mut events = Vec::new();
        let summary = run_agent(
            "Stuck task",
            &mut backend,
            &mut llm,
            "fake-model",
            &options_without_caps(),
            Arc::new(AtomicBool::new(false)),
            &mut |event| events.push(format!("{event:?}")),
        );
        assert_eq!(summary.status, "failed");
        assert!(summary.error.unwrap_or_default().contains("Progress guard"));
        assert!(events.iter().any(|e| e.contains("screen unchanged")));
        assert!(backend.batches.len() < 10);
    }

    #[test]
    fn run_agent_executes_host_tools() {
        let mut backend = LoopBackend::new(vec!["Home"]);
        let mut llm = FakeLlm::with_replies(vec![
            tool_reply("list_packages", json!({"query":"definitely-not-installed-xyz"})),
            tool_reply("complete", json!({"success":true,"message":"checked"})),
        ]);
        let mut options = options_without_caps();
        // No adb available in unit tests: the tool must return a structured error, not crash.
        options.adb_serial = Some("no-such-device".into());
        let summary = run_agent(
            "Check app list",
            &mut backend,
            &mut llm,
            "fake-model",
            &options,
            Arc::new(AtomicBool::new(false)),
            &mut |_| {},
        );
        assert_eq!(summary.status, "completed");
        let tool_msg = llm.bodies[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
            .unwrap();
        assert!(tool_msg["content"].as_str().unwrap().contains("ok"));
    }

    #[test]
    fn run_agent_safety_gate_prompts_once_and_ignores_model_approval_flags() {
        let broker = Arc::new(safety::ApprovalBroker::new());
        let broker_for_event = broker.clone();
        let mut backend = LoopBackend::new(vec!["Send", "Send", "Send"]);
        let mut llm = FakeLlm::with_replies(vec![
            tool_reply(
                "actions",
                json!({"actions":[{"action":"click","target":"#1","approved":true}]}),
            ),
            tool_reply(
                "actions",
                json!({"actions":[{"action":"click","target":"#1"}]}),
            ),
            tool_reply("complete", json!({"success":true,"message":"done"})),
        ]);
        let mut options = options_without_caps();
        options.confirm_actions = true;
        options.approval = Some(broker.clone());
        let mut prompts = Vec::new();
        let summary = run_agent(
            "Check the weather",
            &mut backend,
            &mut llm,
            "fake-model",
            &options,
            Arc::new(AtomicBool::new(false)),
            &mut |event| {
                if let AgentEvent::ApprovalRequested { approval } = &event {
                    prompts.push(approval.prompt.clone());
                    assert!(broker_for_event.resolve(&approval.id, true));
                }
            },
        );
        assert_eq!(summary.status, "completed");
        // Even though the model tried to smuggle approved=true in its args, the
        // desktop gate stripped it, asked once, and marked both identical actions.
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("send"));
        assert_eq!(backend.batches.len(), 2);
        assert_eq!(backend.batches[0][0]["approved"], true);
        assert_eq!(backend.batches[1][0]["approved"], true);
    }

    #[test]
    fn run_agent_rejects_risky_host_tool_on_desktop_denial() {
        let broker = Arc::new(safety::ApprovalBroker::new());
        let broker_for_event = broker.clone();
        let mut backend = LoopBackend::new(vec!["Home"]);
        let mut llm = FakeLlm::with_replies(vec![
            tool_reply(
                "android_shell",
                json!({"args":["pm","clear","com.example"]}),
            ),
            tool_reply("complete", json!({"success":true,"message":"stopped"})),
        ]);
        let mut options = options_without_caps();
        options.confirm_actions = true;
        options.approval = Some(broker.clone());
        let mut prompts = Vec::new();
        let summary = run_agent(
            "Open settings",
            &mut backend,
            &mut llm,
            "fake-model",
            &options,
            Arc::new(AtomicBool::new(false)),
            &mut |event| {
                if let AgentEvent::ApprovalRequested { approval } = &event {
                    prompts.push(approval.prompt.clone());
                    assert!(broker_for_event.resolve(&approval.id, false));
                }
            },
        );
        assert_eq!(summary.status, "completed");
        assert_eq!(prompts.len(), 1);
        let tool_msg = llm.bodies[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
            .unwrap();
        assert!(tool_msg["content"].as_str().unwrap().contains("rejected"));
    }

    struct FakeJev {
        calls: usize,
    }

    impl jev::JevClient for FakeJev {
        fn decide(&mut self, _input: &JevInput) -> Result<JevDecision, String> {
            self.calls += 1;
            Ok(JevDecision {
                choice: JevChoice::Complete(true),
                confidence: 0.95,
                target_confidence: None,
                usage: jev::JevUsage::default(),
                latency_ms: 1,
                note: None,
            })
        }
    }

    #[test]
    fn run_agent_verifies_jev_completion_claims() {
        let mut backend = LoopBackend::new(vec!["Home"]);
        let mut llm = FakeLlm::with_replies(vec![
            tool_reply(
                "complete",
                json!({"success":false,"message":"Goal screen is not visible yet"}),
            ),
            tool_reply("complete", json!({"success":true,"message":"verified"})),
        ]);
        let mut options = options_without_caps();
        options.verify_completion = true;
        let mut fake_jev = FakeJev { calls: 0 };
        let summary = run_agent_with_decision(
            "Reach settings",
            &mut backend,
            &mut llm,
            "fake-model",
            &options,
            Arc::new(AtomicBool::new(false)),
            &mut |_| {},
            Some(&mut fake_jev),
        );
        assert_eq!(summary.status, "completed");
        assert_eq!(summary.success, Some(true));
        assert_eq!(llm.calls, 2);
        assert_eq!(fake_jev.calls, 2);
        assert_eq!(summary.steps, 4);
    }

    #[test]
    fn strips_old_screenshots_from_history() {
        let mut messages = vec![
            json!({"role":"user","content":[{"type":"text","text":"old"},{"type":"image_url","image_url":{"url":"data:x"}}]}),
            json!({"role":"assistant","content":"ok"}),
        ];
        strip_old_images(&mut messages);
        assert_eq!(messages[0]["content"], "old");
        assert!(messages[0].to_string().find("image_url").is_none());
    }

    #[test]
    fn model_router_falls_back_on_retryable_errors() {
        // Construct a router with two local profiles; first points to a closed port so
        // the call fails retryably and the second is also closed, ensuring structured error.
        let mut settings = LlmSettings::default();
        settings.provider = "custom".into();
        settings.base_url = "http://127.0.0.1:9".into();
        settings.model = "model-a".into();
        settings.profiles = vec![ModelProfile {
            name: "backup".into(),
            provider: "custom".into(),
            base_url: "http://127.0.0.1:9".into(),
            model: "model-b".into(),
        }];
        settings.fallback_profiles = vec!["backup".into()];
        settings.provider_pause_seconds = 1;
        let mut router = ModelRouter::from_settings(&settings).unwrap();
        let body = json!({"model":"x","messages":[]});
        let err = router.chat_stream(&body, &mut |_| true).unwrap_err();
        assert!(is_retryable_llm_error(&err), "unexpected err: {err}");
        assert!(router.active_model().is_some());
    }
}
