//! Phone bridge backend: observation, batched actions and screenshot capture.

use super::http::{http_request, http_request_raw};
use super::timing::BackendTiming;
use super::ui::{self, ScreenState};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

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
    let mut obj = serde_json::Map::new();
    obj.insert("ok".to_string(), json!(ok));
    obj.insert("error".to_string(), json!(error));
    obj.insert("diffText".to_string(), json!(truncate(diff, 300)));
    if let Some(status) = value
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "success")
    {
        obj.insert("status".to_string(), json!(status));
    }
    if let Some(code) = value
        .get("code")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "ok")
    {
        obj.insert("code".to_string(), json!(code));
    }
    if let Some(settled) = value
        .get("settledBy")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        obj.insert("settledBy".to_string(), json!(settled));
    }
    if let Some(used) = value
        .get("usedSelector")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        obj.insert("usedSelector".to_string(), json!(used));
    }
    if let Some(attempts) = value.get("attempts").and_then(Value::as_u64).filter(|n| *n > 1) {
        obj.insert("attempts".to_string(), json!(attempts));
    }
    if let Some(auto) = value
        .get("autoDismissed")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
    {
        obj.insert("autoDismissed".to_string(), Value::Array(auto.clone()));
    }
    Value::Object(obj)
}

fn field_u64(value: &Value, camel: &str, snake: &str) -> Option<u64> {
    value
        .get(camel)
        .and_then(Value::as_u64)
        .or_else(|| value.get(snake).and_then(Value::as_u64))
}

fn act_timings(value: &Value) -> (u64, u64) {
    let mut settle = field_u64(value, "settleMs", "settle_ms");
    let mut diff = field_u64(value, "diffMs", "diff_ms");
    if let Some(timings) = value.get("timings") {
        if settle.is_none() {
            settle = field_u64(timings, "settleMs", "settle_ms");
        }
        if diff.is_none() {
            diff = field_u64(timings, "diffMs", "diff_ms");
        }
    }
    if settle.is_none() || diff.is_none() {
        let mut total_settle = 0u64;
        let mut total_diff = 0u64;
        if let Some(outcomes) = value.get("outcomes").and_then(Value::as_array) {
            for outcome in outcomes {
                if let Some(timings) = outcome.get("timings") {
                    if let Some(ms) = field_u64(timings, "settleMs", "settle_ms") {
                        total_settle = total_settle.saturating_add(ms);
                    }
                    if let Some(ms) = field_u64(timings, "diffMs", "diff_ms") {
                        total_diff = total_diff.saturating_add(ms);
                    }
                }
            }
        }
        if settle.is_none() {
            settle = Some(total_settle);
        }
        if diff.is_none() {
            diff = Some(total_diff);
        }
    }
    (settle.unwrap_or(0), diff.unwrap_or(0))
}

fn act_code(value: &Value, ok: bool, error: Option<&str>) -> String {
    if let Some(code) = value
        .get("outcomes")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|o| o.get("ok").and_then(Value::as_bool) != Some(true))
                .or_else(|| arr.last())
        })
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

pub trait AgentBackend {
    fn observe(&mut self) -> Result<ScreenState, String>;
    fn observe_ocr(&mut self) -> Result<ScreenState, String> {
        self.observe()
    }
    fn observe_snapshot(&mut self, force_ocr: bool) -> Result<(ScreenState, Vec<u8>), String> {
        let state = if force_ocr {
            self.observe_ocr()?
        } else {
            self.observe()?
        };
        let bytes = self.screenshot().unwrap_or_default();
        Ok((state, bytes))
    }
    /// Fetch nodes + the current screenshot in one round trip. `som` asks the phone
    /// to draw numbered Set-of-Mark badges matching node ids onto the image.
    fn observe_fresh(
        &mut self,
        force_ocr: bool,
        som: bool,
    ) -> Result<(ScreenState, Vec<u8>), String> {
        if som {
            let state = if force_ocr {
                self.observe_ocr()?
            } else {
                self.observe()?
            };
            let bytes = self.screenshot_som().unwrap_or_default();
            Ok((state, bytes))
        } else {
            self.observe_snapshot(force_ocr)
        }
    }
    fn screenshot_som(&mut self) -> Result<Vec<u8>, String> {
        self.screenshot()
    }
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
    fn screenshot(&mut self) -> Result<Vec<u8>, String> {
        Err("screenshots are not supported by this backend".to_string())
    }
    fn sleep_ms(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    fn take_timing(&mut self) -> BackendTiming {
        BackendTiming::default()
    }
    /// Return a structured screen state already produced by the preceding `act` / `act_batch`
    /// call so the agent loop avoids a redundant post-action observation round-trip.
    fn take_last_state(&mut self) -> Option<ScreenState> {
        None
    }
}

fn screen_has_opaque_surface(state: &ScreenState) -> bool {
    let pkg = state.package_name.to_lowercase();
    if pkg.contains("webview") || pkg.contains("chromium") || pkg.contains("browser") {
        return true;
    }
    state.nodes.iter().any(|node| {
        let cls = node.cls.to_lowercase();
        cls.contains("webview")
            || cls.contains("chromium")
            || cls.contains("surfaceview")
            || cls.contains("glsurfaceview")
            || cls.contains("textureview")
            || cls.contains("flutterview")
            || cls.contains("unityplayer")
            || cls.contains("canvas")
    })
}

fn screen_needs_ocr_fallback(state: &ScreenState) -> bool {
    if state.nodes.is_empty() {
        return true;
    }
    let meaningful = state
        .nodes
        .iter()
        .filter(|node| {
            let labeled = !node.label.trim().is_empty() || !node.desc.trim().is_empty();
            labeled || node.clickable || node.editable
        })
        .count();
    if meaningful < 4 {
        return true;
    }
    screen_has_opaque_surface(state) && meaningful < 12
}

pub struct LiveBackend {
    pub url: String,
    pub token: String,
    empty_observations: u32,
    pending_timing: BackendTiming,
    last_act_state: Option<ScreenState>,
}

impl LiveBackend {
    pub fn new(url: String, token: String) -> Self {
        Self {
            url,
            token,
            empty_observations: 0,
            pending_timing: BackendTiming::default(),
            last_act_state: None,
        }
    }

    fn observe_untimed(&mut self, force_ocr: bool) -> Result<ScreenState, String> {
        let state = ui::fetch_state_opts(&self.url, &self.token, force_ocr)?;
        if force_ocr {
            self.empty_observations = 0;
            return Ok(state);
        }
        if !screen_needs_ocr_fallback(&state) {
            self.empty_observations = 0;
            return Ok(state);
        }
        self.empty_observations = self.empty_observations.saturating_add(1);
        // Canvas/WebView/Flutter/SurfaceView apps often expose only a handful of
        // unlabeled wrapper nodes. Merge on-device OCR immediately for those
        // opaque surfaces instead of failing with an unusable tree.
        if screen_has_opaque_surface(&state) || self.empty_observations >= 2 {
            if let Ok(tier2) = ui::fetch_state_opts(&self.url, &self.token, true) {
                if !tier2.nodes.is_empty() {
                    return Ok(tier2);
                }
            }
        }
        Ok(state)
    }

    fn observe_text_untimed(&mut self, needle: &str) -> Result<Option<ScreenState>, String> {
        let needle_lower = needle.to_lowercase();
        let filtered = ui::fetch_state_filtered(&self.url, &self.token, needle)?;
        if !filtered
            .nodes
            .iter()
            .any(|n| ui::node_matches_text(n, &needle_lower))
        {
            return Ok(None);
        }
        let full = self.observe_untimed(false)?;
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

    fn post_act(&mut self, actions: &[Value], fast_batch: bool) -> Result<Value, String> {
        let deadline_ms: u64 = std::env::var("OCTODROID_ACT_DEADLINE_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(30_000)
            .clamp(500, 60_000);
        let payload = json!({
            "actions": actions,
            "fastBatch": fast_batch,
            "verbose": false,
            "deadlineMs": deadline_ms,
        })
        .to_string();
        let started = Instant::now();
        let http_result = http_request(&self.url, &self.token, "POST", "/act", Some(&payload));
        let elapsed = started.elapsed().as_millis() as u64;
        self.pending_timing.act_http_ms = self.pending_timing.act_http_ms.saturating_add(elapsed);
        self.pending_timing.act_requests = self.pending_timing.act_requests.saturating_add(1);
        let (status, body) = http_result?;
        if status >= 400 {
            return Err(format!("HTTP {status}: {}", truncate(&body, 300)));
        }
        let value: Value =
            serde_json::from_str(&body).map_err(|e| format!("Invalid /act response: {e}"))?;
        let (settle_ms, diff_ms) = act_timings(&value);
        self.pending_timing.settle_ms = self.pending_timing.settle_ms.saturating_add(settle_ms);
        self.pending_timing.diff_ms = self.pending_timing.diff_ms.saturating_add(diff_ms);
        let executed = value
            .get("outcomes")
            .and_then(Value::as_array)
            .map(|outcomes| outcomes.len() as u32)
            .unwrap_or(actions.len() as u32);
        self.pending_timing.actions = self.pending_timing.actions.saturating_add(executed);
        Ok(value)
    }
}

impl AgentBackend for LiveBackend {
    fn observe(&mut self) -> Result<ScreenState, String> {
        let started = Instant::now();
        let result = self.observe_untimed(false);
        let elapsed = started.elapsed().as_millis() as u64;
        self.pending_timing.observe_ms = self.pending_timing.observe_ms.saturating_add(elapsed);
        result
    }

    fn observe_ocr(&mut self) -> Result<ScreenState, String> {
        let started = Instant::now();
        let result = self.observe_untimed(true);
        let elapsed = started.elapsed().as_millis() as u64;
        self.pending_timing.observe_ms = self.pending_timing.observe_ms.saturating_add(elapsed);
        result
    }

    fn observe_snapshot(&mut self, force_ocr: bool) -> Result<(ScreenState, Vec<u8>), String> {
        let started = Instant::now();
        let result = fetch_snapshot_tier2(&self.url, &self.token, false, false, force_ocr)
            .map(|(state, _tier, bytes)| (state, bytes));
        let elapsed = started.elapsed().as_millis() as u64;
        self.pending_timing.observe_ms = self.pending_timing.observe_ms.saturating_add(elapsed);
        if let Ok((ref state, _)) = result {
            if state.nodes.is_empty() {
                self.empty_observations = self.empty_observations.saturating_add(1);
            } else {
                self.empty_observations = 0;
            }
        }
        result
    }

    fn observe_fresh(
        &mut self,
        force_ocr: bool,
        som: bool,
    ) -> Result<(ScreenState, Vec<u8>), String> {
        let started = Instant::now();
        let result = fetch_snapshot_tier2(&self.url, &self.token, false, som, force_ocr)
            .map(|(state, _tier, bytes)| (state, bytes));
        let elapsed = started.elapsed().as_millis() as u64;
        self.pending_timing.observe_ms = self.pending_timing.observe_ms.saturating_add(elapsed);
        if let Ok((ref state, _)) = result {
            if state.nodes.is_empty() {
                self.empty_observations = self.empty_observations.saturating_add(1);
            } else {
                self.empty_observations = 0;
            }
        }
        result
    }

    fn screenshot_som(&mut self) -> Result<Vec<u8>, String> {
        let (status, _w, _h, bytes) =
            http_request_raw(&self.url, &self.token, "GET", "/screenshot?som=1", None)?;
        if status >= 400 {
            return Err(format!(
                "Screenshot failed (HTTP {status}): {}",
                truncate(&String::from_utf8_lossy(&bytes), 200)
            ));
        }
        Ok(bytes)
    }

    fn observe_text(&mut self, needle: &str) -> Result<Option<ScreenState>, String> {
        let started = Instant::now();
        let result = self.observe_text_untimed(needle);
        let elapsed = started.elapsed().as_millis() as u64;
        self.pending_timing.observe_ms = self.pending_timing.observe_ms.saturating_add(elapsed);
        result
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
        self.last_act_state = None;
        let value = self.post_act(actions, fast_batch)?;
        if let Some(final_state) = value.get("finalState").filter(|v| v.is_object()) {
            if let Ok(raw_state) = serde_json::to_string(final_state) {
                if let Ok(parsed) = ui::parse_nodes_response(&raw_state) {
                    self.last_act_state = Some(parsed);
                }
            }
        }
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

    fn screenshot(&mut self) -> Result<Vec<u8>, String> {
        let (status, _w, _h, bytes) =
            http_request_raw(&self.url, &self.token, "GET", "/screenshot?grid=1", None)?;
        if status >= 400 {
            return Err(format!(
                "Screenshot failed (HTTP {status}): {}",
                truncate(&String::from_utf8_lossy(&bytes), 200)
            ));
        }
        Ok(bytes)
    }

    fn take_timing(&mut self) -> BackendTiming {
        std::mem::take(&mut self.pending_timing)
    }

    fn take_last_state(&mut self) -> Option<ScreenState> {
        self.last_act_state.take()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct PendingApproval {
    pub id: String,
    pub prompt: String,
    pub category: String,
    pub reason: String,
    pub action: String,
    pub package_name: String,
    pub created_at: u64,
}

/// Fetch the oldest pending HITL approval from the phone bridge, if the agent is paused on one.
pub fn fetch_pending_approval(url: &str, token: &str) -> Result<Option<PendingApproval>, String> {
    let (status, body) = http_request(url, token, "GET", "/approvals/pending", None)?;
    if status >= 400 {
        return Err(format!("HTTP {status}: {}", truncate(&body, 200)));
    }
    let value: Value =
        serde_json::from_str(&body).map_err(|e| format!("Invalid /approvals/pending response: {e}"))?;
    let first = value
        .get("pending")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .cloned();
    match first {
        Some(item) => serde_json::from_value::<PendingApproval>(item)
            .map(Some)
            .map_err(|e| format!("Invalid pending approval: {e}")),
        None => Ok(None),
    }
}

/// Send the desktop Approve/Reject decision for a pending HITL approval.
pub fn send_approval_decision(
    url: &str,
    token: &str,
    id: &str,
    approve: bool,
) -> Result<(), String> {
    let payload = json!({ "id": id, "approve": approve }).to_string();
    let (status, body) = http_request(url, token, "POST", "/approvals/decision", Some(&payload))?;
    if status >= 400 {
        return Err(format!("HTTP {status}: {}", truncate(&body, 220)));
    }
    let value: Value =
        serde_json::from_str(&body).map_err(|e| format!("Invalid approval response: {e}"))?;
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        return Err(value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Approval could not be resolved")
            .to_string());
    }
    if value.get("resolved").and_then(Value::as_bool) == Some(false) {
        return Err("Approval expired or was already resolved".to_string());
    }
    Ok(())
}

    /// Best-effort cancel of the phone's currently running `/act` batch or HITL wait.
pub fn cancel_actions(url: &str, token: &str) -> Result<(), String> {
    let (status, body) = http_request(url, token, "POST", "/cancel", Some("{}"))?;
    if status >= 400 {
        return Err(format!("HTTP {status}: {}", truncate(&body, 200)));
    }
    Ok(())
}

/// Check `/health` for a paired device and return the raw health payload.
pub fn check_health(url: &str, token: &str) -> Result<Value, String> {
    let (status, body) = http_request(url, token, "GET", "/health", None)?;
    if status >= 400 {
        return Err(format!("HTTP {status}: {}", truncate(&body, 200)));
    }
    serde_json::from_str(&body).map_err(|e| format!("Invalid /health response: {e}"))
}

/// Fetch a fresh `/snapshot` (nodes + screenshot bytes). When `force_tier2` is set, the
/// phone's on-device ML Kit OCR is merged into the accessibility tree in the same round trip.
pub fn fetch_snapshot_tier2(
    url: &str,
    token: &str,
    grid: bool,
    som: bool,
    force_tier2: bool,
) -> Result<(ScreenState, u64, Vec<u8>), String> {
    use base64::Engine as _;
    let mut qp = Vec::new();
    if grid {
        qp.push("grid=1");
    }
    if som {
        qp.push("som=1");
    }
    if force_tier2 {
        qp.push("tier2=1");
    }
    let endpoint = if qp.is_empty() {
        "/snapshot".to_string()
    } else {
        format!("/snapshot?{}", qp.join("&"))
    };
    let (status, body) = http_request(url, token, "GET", &endpoint, None)?;
    if status >= 400 {
        return Err(format!("Snapshot failed (HTTP {status}): {body}"));
    }
    let v: Value =
        serde_json::from_str(&body).map_err(|e| format!("Invalid /snapshot JSON from phone: {e}"))?;
    let state = ui::parse_nodes_response(&body)?;
    let tier = v.get("tier").and_then(Value::as_u64).unwrap_or(1);
    let b64 = v
        .get("screenshotBase64")
        .and_then(Value::as_str)
        .unwrap_or("");
    let bytes = if b64.is_empty() {
        Vec::new()
    } else {
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| format!("Invalid screenshotBase64 in /snapshot response: {e}"))?
    };
    Ok((state, tier, bytes))
}

/// Fetch a fresh `/snapshot` (nodes + screenshot bytes).
pub fn fetch_snapshot(
    url: &str,
    token: &str,
    grid: bool,
    som: bool,
) -> Result<(ScreenState, u64, Vec<u8>), String> {
    fetch_snapshot_tier2(url, token, grid, som, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_sparse_canvas_and_webview_for_tier2_ocr_fallback() {
        use crate::core::ui::UiNode;
        let mut state = ScreenState {
            package_name: "org.chromium.webview_shell".to_string(),
            screen_width: 720,
            screen_height: 1280,
            nodes: vec![UiNode {
                id: 1,
                cls: "android.webkit.WebView".to_string(),
                ..Default::default()
            }],
            truncated_count: 0,
            snapshot_id: String::new(),
        };
        assert!(screen_has_opaque_surface(&state));
        assert!(screen_needs_ocr_fallback(&state));
        for id in 2..16 {
            state.nodes.push(UiNode {
                id,
                cls: "android.widget.Button".to_string(),
                label: format!("Button {id}"),
                clickable: true,
                ..Default::default()
            });
        }
        assert!(!screen_needs_ocr_fallback(&state));
        state.package_name = "com.android.settings".to_string();
        state.nodes.clear();
        state.nodes.push(UiNode {
            id: 1,
            cls: "android.widget.TextView".to_string(),
            label: "Battery".to_string(),
            ..Default::default()
        });
        assert!(screen_needs_ocr_fallback(&state));
    }

    #[test]
    fn compact_outcome_preserves_non_default_trace_fields() {
        let raw = json!({
            "ok": false,
            "status": "uncertain",
            "code": "postcondition_uncertain",
            "error": "Container not visible",
            "settledBy": "deadline_after:CONTENT_CHANGED",
            "usedSelector": "Continue",
            "attempts": 2,
            "autoDismissed": ["Allow"],
            "diffText": "some diff",
        });
        let compact = compact_outcome(&raw);
        assert_eq!(compact["ok"], false);
        assert_eq!(compact["status"], "uncertain");
        assert_eq!(compact["code"], "postcondition_uncertain");
        assert_eq!(compact["usedSelector"], "Continue");
        assert_eq!(compact["attempts"], 2);
        assert_eq!(compact["autoDismissed"][0], "Allow");
    }

    #[test]
    fn compact_outcome_omits_default_success_metadata() {
        let raw = json!({
            "ok": true,
            "status": "success",
            "code": "ok",
            "attempts": 1,
            "autoDismissed": [],
            "diffText": "",
        });
        let compact = compact_outcome(&raw);
        assert_eq!(compact["ok"], true);
        assert!(compact.get("status").is_none());
        assert!(compact.get("code").is_none());
        assert!(compact.get("attempts").is_none());
        assert!(compact.get("autoDismissed").is_none());
    }
}
