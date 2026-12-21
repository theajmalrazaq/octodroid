use crate::http::http_request;
use crate::ui::{self, ScreenState};
use serde_json::{json, Value};
use std::time::Duration;

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push_str("...");
        out
    }
}

fn act_error(value: &Value) -> Option<String> {
    if let Some(err) = value
        .get("error")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(err.to_string());
    }
    if let Some(outcomes) = value.get("outcomes").and_then(Value::as_array) {
        for outcome in outcomes {
            if outcome.get("ok").and_then(Value::as_bool) == Some(false) {
                return outcome
                    .get("error")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
            }
        }
    }
    None
}

fn act_failed_index(value: &Value) -> Option<u64> {
    if let Some(index) = value
        .get("failedIndex")
        .or_else(|| value.get("failed_index"))
        .and_then(Value::as_u64)
    {
        return Some(index);
    }
    let outcomes = value.get("outcomes").and_then(Value::as_array)?;
    for (index, outcome) in outcomes.iter().enumerate() {
        if outcome.get("ok").and_then(Value::as_bool) != Some(true) {
            return Some(index as u64);
        }
    }
    None
}

fn compact_outcome(value: &Value) -> Value {
    let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let error = value
        .get("error")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let diff = value.get("diffText").and_then(Value::as_str).unwrap_or("");
    json!({
        "ok": ok,
        "error": error,
        "diffText": truncate(diff, 300),
    })
}

pub trait AgentBackend {
    fn observe(&mut self) -> Result<ScreenState, String>;
    fn observe_text(&mut self, needle: &str) -> Result<Option<ScreenState>, String> {
        let state = self.observe()?;
        let needle_lower = needle.to_lowercase();
        if state
            .nodes
            .iter()
            .any(|n| ui::node_matches_text(n, &needle_lower))
        {
            Ok(Some(state))
        } else {
            Ok(None)
        }
    }
    fn act(&mut self, action: &Value) -> Result<Value, String>;
    fn act_batch(&mut self, actions: &[Value], _fast_batch: bool) -> Result<Value, String> {
        let mut outcomes = Vec::new();
        let mut failed_index = Value::Null;
        let mut error: Option<String> = None;
        let mut last_diff = String::new();
        for (index, action) in actions.iter().enumerate() {
            let result = match self.act(action) {
                Ok(value) => value,
                Err(e) => json!({ "ok": false, "error": e, "diffText": "" }),
            };
            let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if let Some(diff) = result.get("diffText").and_then(Value::as_str) {
                last_diff = diff.to_string();
            }
            if !ok {
                if error.is_none() {
                    error = result
                        .get("error")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                }
                failed_index = json!(index);
            }
            outcomes.push(result);
            if !ok {
                break;
            }
        }
        Ok(json!({
            "ok": failed_index.is_null(),
            "error": error,
            "outcomes": outcomes,
            "failedIndex": failed_index,
            "diffText": last_diff,
        }))
    }
    fn sleep_ms(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

pub struct LiveBackend {
    pub url: String,
    pub token: String,
    empty_observations: u32,
}

impl LiveBackend {
    pub fn new(url: String, token: String) -> Self {
        Self {
            url,
            token,
            empty_observations: 0,
        }
    }

    fn post_act(&mut self, actions: &[Value], fast_batch: bool) -> Result<Value, String> {
        let payload = json!({
            "actions": actions,
            "fastBatch": fast_batch,
            "verbose": false,
        })
        .to_string();
        let (status, body) = http_request(&self.url, &self.token, "POST", "/act", Some(&payload))?;
        if status >= 400 {
            return Err(format!("HTTP {status}: {}", truncate(&body, 300)));
        }
        serde_json::from_str(&body).map_err(|e| format!("Invalid /act response: {e}"))
    }
}

fn act_code(value: &Value, ok: bool, error: Option<&str>) -> String {
    if let Some(code) = value
        .get("outcomes")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|o| o.get("ok").and_then(Value::as_bool) != Some(true)).or_else(|| arr.last()))
        .and_then(|o| o.get("code"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return code.to_string();
    }
    if ok {
        return "ok".to_string();
    }
    let e = error.unwrap_or("").to_lowercase();
    if e.contains("scroll_failed") {
        "scroll_failed".to_string()
    } else if e.contains("not found") {
        "not_found".to_string()
    } else if e.contains("timed out") {
        "timeout".to_string()
    } else if e.contains("scope") || e.contains("safety confirmation") {
        "security_blocked".to_string()
    } else {
        "device_error".to_string()
    }
}

impl AgentBackend for LiveBackend {
    fn observe(&mut self) -> Result<ScreenState, String> {
        let state = ui::fetch_state_opts(&self.url, &self.token, false)?;
        if !state.nodes.is_empty() {
            self.empty_observations = 0;
            return Ok(state);
        }
        self.empty_observations = self.empty_observations.saturating_add(1);
        if self.empty_observations >= 3 {
            if let Ok(tier2) = ui::fetch_state_opts(&self.url, &self.token, true) {
                if !tier2.nodes.is_empty() {
                    return Ok(tier2);
                }
            }
        }
        Ok(state)
    }

    fn observe_text(&mut self, needle: &str) -> Result<Option<ScreenState>, String> {
        let needle_lower = needle.to_lowercase();
        let filtered = ui::fetch_state_filtered(&self.url, &self.token, needle)?;
        if !filtered
            .nodes
            .iter()
            .any(|n| ui::node_matches_text(n, &needle_lower))
        {
            return Ok(None);
        }
        let full = self.observe()?;
        if full
            .nodes
            .iter()
            .any(|n| ui::node_matches_text(n, &needle_lower))
        {
            Ok(Some(full))
        } else {
            Ok(Some(filtered))
        }
    }

    fn act(&mut self, action: &Value) -> Result<Value, String> {
        let value = self.post_act(std::slice::from_ref(action), false)?;
        let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let error = act_error(&value);
        let code = act_code(&value, ok, error.as_deref());
        let diff = value.get("diffText").and_then(Value::as_str).unwrap_or("");
        Ok(json!({
            "ok": ok,
            "code": code,
            "error": error,
            "diffText": truncate(diff, 600),
        }))
    }

    fn act_batch(&mut self, actions: &[Value], fast_batch: bool) -> Result<Value, String> {
        let value = self.post_act(actions, fast_batch)?;
        let mut outcomes = Vec::new();
        if let Some(raw) = value.get("outcomes").and_then(Value::as_array) {
            for outcome in raw {
                outcomes.push(compact_outcome(outcome));
            }
        }
        let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let error = act_error(&value);
        let failed_index = match act_failed_index(&value) {
            Some(index) => json!(index),
            None => Value::Null,
        };
        let diff = value.get("diffText").and_then(Value::as_str).unwrap_or("");
        Ok(json!({
            "ok": ok,
            "error": error,
            "outcomes": outcomes,
            "failedIndex": failed_index,
            "diffText": truncate(diff, 600),
        }))
    }
}
