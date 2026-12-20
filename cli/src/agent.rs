// LLM-driven mobile agent loop, persisted task/trajectory store, and CLI commands.
//
// The agent observes a fresh indexed accessibility tree each step and asks an
// OpenAI-compatible chat model to pick one tool call (click/fill/tap/swipe/...).
// It deliberately does not rely on fuzzy selectors or spatial heuristics; exact
// node indices come from the latest observation.
use crate::codemode;
use crate::devices;
use crate::http::{http_request, http_request_raw};
use crate::timing;
use crate::ui::{self, ScreenState, UiNode};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static TASK_COUNTER: AtomicU64 = AtomicU64::new(1);

pub const DEFAULT_MAX_STEPS: u32 = 50;
pub const DEFAULT_OBSERVATION_NODE_CAP: usize = 60;
pub const DEFAULT_KEEP_OBSERVATIONS: usize = 2;
pub const DEFAULT_KEEP_EXCHANGES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryConfig {
    pub keep_observations: usize,
    pub keep_exchanges: usize,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            keep_observations: DEFAULT_KEEP_OBSERVATIONS,
            keep_exchanges: DEFAULT_KEEP_EXCHANGES,
        }
    }
}

pub const DEFAULT_BLOCK_ACTIONS: u32 = 20;
pub const DEFAULT_BLOCK_OBSERVATIONS: u32 = codemode::MAX_OBSERVATIONS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunConfig {
    pub show_timing: bool,
    pub batch: bool,
    pub history: HistoryConfig,
    pub block_actions: u32,
    pub block_observations: u32,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            show_timing: false,
            batch: false,
            history: HistoryConfig::default(),
            block_actions: DEFAULT_BLOCK_ACTIONS,
            block_observations: DEFAULT_BLOCK_OBSERVATIONS,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrajectoryEvent {
    pub seq: u64,
    pub ts_ms: u64,
    pub kind: String,
    #[serde(default)]
    pub data: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRecord {
    pub id: String,
    #[serde(default)]
    pub device: String,
    pub task: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub max_steps: u32,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub succeeded: Option<bool>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub steps: u32,
    #[serde(default)]
    pub actions: u32,
    #[serde(default)]
    pub llm_ms: u64,
    #[serde(default)]
    pub usage: TaskUsage,
    #[serde(default)]
    pub timing: timing::TaskTiming,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub started_at_ms: Option<u64>,
    #[serde(default)]
    pub finished_at_ms: Option<u64>,
    #[serde(default)]
    pub cancel_requested: bool,
    #[serde(default)]
    pub events: Vec<TrajectoryEvent>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn tasks_dir() -> PathBuf {
    if let Some(custom) = env::var_os("OCTODROID_TASKS_DIR") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".octodroid_tasks")
}

fn valid_task_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn task_file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

fn cancel_file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.cancel"))
}

fn messages_file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.messages.jsonl"))
}

pub fn save_task_at(dir: &Path, task: &TaskRecord) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("Could not create tasks dir: {e}"))?;
    let path = task_file(dir, &task.id);
    let tmp = dir.join(format!("{}.json.tmp", task.id));
    let raw = serde_json::to_string_pretty(task).map_err(|e| e.to_string())?;
    fs::write(&tmp, raw).map_err(|e| format!("Could not write task: {e}"))?;
    if fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&path);
        fs::rename(&tmp, &path).map_err(|e| format!("Could not save task: {e}"))?;
    }
    Ok(())
}

pub fn load_task_at(dir: &Path, id: &str) -> Result<TaskRecord, String> {
    if !valid_task_id(id) {
        return Err(format!("Invalid task id '{id}'"));
    }
    let raw = fs::read_to_string(task_file(dir, id))
        .map_err(|_| format!("Task '{id}' not found"))?;
    serde_json::from_str(&raw).map_err(|e| format!("Corrupt task '{id}': {e}"))
}

pub fn list_tasks_at(dir: &Path) -> Result<Vec<TaskRecord>, String> {
    let mut tasks: Vec<TaskRecord> = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(tasks);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(task) = serde_json::from_str::<TaskRecord>(&raw) {
                tasks.push(task);
            }
        }
    }
    tasks.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms).then_with(|| b.id.cmp(&a.id)));
    Ok(tasks)
}

fn push_event(task: &mut TaskRecord, kind: &str, data: Value) {
    let seq = task.events.len() as u64 + 1;
    task.events.push(TrajectoryEvent {
        seq,
        ts_ms: now_ms(),
        kind: kind.to_string(),
        data,
    });
}

pub fn new_task_id() -> String {
    let n = TASK_COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("task-{:x}-{:x}", now_ms(), n)
}

pub fn create_task_record(
    task: String,
    device: String,
    model: String,
    vision: bool,
    max_steps: u32,
) -> TaskRecord {
    TaskRecord {
        id: new_task_id(),
        device,
        task,
        model,
        vision,
        max_steps: if max_steps == 0 {
            DEFAULT_MAX_STEPS
        } else {
            max_steps
        },
        status: "queued".to_string(),
        succeeded: None,
        message: String::new(),
        error: None,
        steps: 0,
        actions: 0,
        llm_ms: 0,
        usage: TaskUsage::default(),
        timing: timing::TaskTiming::default(),
        created_at_ms: now_ms(),
        started_at_ms: None,
        finished_at_ms: None,
        cancel_requested: false,
        events: Vec::new(),
    }
}

pub fn terminal(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "cancelled")
}

pub fn task_status_json(task: &TaskRecord) -> Value {
    let wall_ms = match (task.started_at_ms, task.finished_at_ms) {
        (Some(start), Some(end)) if end >= start => end - start,
        (Some(start), None) => now_ms().saturating_sub(start),
        _ => 0,
    };
    let llm_ms = task.llm_ms.min(wall_ms);
    let device_ms = wall_ms.saturating_sub(llm_ms);
    json!({
        "taskId": task.id,
        "id": task.id,
        "device": task.device,
        "model": task.model,
        "vision": task.vision,
        "maxSteps": task.max_steps,
        "status": task.status,
        "terminal": terminal(&task.status),
        "succeeded": task.succeeded,
        "message": task.message,
        "error": task.error,
        "steps": task.steps,
        "actions": task.actions,
        "wallMs": wall_ms,
        "llmMs": llm_ms,
        "deviceMs": device_ms,
        "usage": task.usage,
        "timing": task.timing,
        "createdAtMs": task.created_at_ms,
        "startedAtMs": task.started_at_ms,
        "finishedAtMs": task.finished_at_ms,
        "cancelRequested": task.cancel_requested,
    })
}

/// Full task record minus trajectory events.
pub fn task_summary_json(task: &TaskRecord) -> Value {
    let mut v = task_status_json(task);
    if let Some(obj) = v.as_object_mut() {
        obj.insert("task".to_string(), json!(task.task));
        obj.insert(
            "trajectoryEvents".to_string(),
            json!(task.events.len()),
        );
    }
    v
}

pub fn task_trajectory_json(task: &TaskRecord) -> Value {
    json!({
        "taskId": task.id,
        "status": task.status,
        "steps": task.steps,
        "events": task.events,
    })
}

pub fn is_cancel_requested(dir: Option<&Path>, id: &str) -> bool {
    dir.map(|d| cancel_file(d, id).exists()).unwrap_or(false)
}

pub fn request_cancel(dir: &Path, id: &str) -> Result<(), String> {
    if !valid_task_id(id) {
        return Err(format!("Invalid task id '{id}'"));
    }
    let task = load_task_at(dir, id)?;
    if terminal(&task.status) {
        return Err(format!("Task '{id}' is already {}", task.status));
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    fs::write(cancel_file(dir, id), b"cancel\n").map_err(|e| e.to_string())
}

pub fn queue_task_message(dir: &Path, id: &str, message: &str) -> Result<(), String> {
    if !valid_task_id(id) {
        return Err(format!("Invalid task id '{id}'"));
    }
    let task = load_task_at(dir, id)?;
    if terminal(&task.status) {
        return Err(format!("Task '{id}' is already {}", task.status));
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(messages_file(dir, id))
        .map_err(|e| e.to_string())?;
    writeln!(file, "{}", json!({ "message": message })).map_err(|e| e.to_string())
}

fn drain_messages(dir: Option<&Path>, id: &str) -> Vec<String> {
    let Some(dir) = dir else {
        return Vec::new();
    };
    let path = messages_file(dir, id);
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let _ = fs::remove_file(&path);
    raw.lines()
        .filter_map(|line| {
            let v: Value = serde_json::from_str(line).ok()?;
            v.get("message")
                .and_then(Value::as_str)
                .map(|s| s.to_string())
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Agent backend + LLM clients
// ---------------------------------------------------------------------------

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
    fn screenshot(&mut self) -> Result<Vec<u8>, String> {
        Err("screenshots are not supported by this backend".to_string())
    }
    fn sleep_ms(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    fn take_timing(&mut self) -> timing::BackendTiming {
        timing::BackendTiming::default()
    }
}

pub struct LiveBackend {
    pub url: String,
    pub token: String,
    pending_timing: timing::BackendTiming,
    empty_observations: u32,
}

fn field_u64(value: &Value, camel: &str, snake: &str) -> Option<u64> {
    if let Some(found) = value.get(camel).and_then(Value::as_u64) {
        return Some(found);
    }
    value.get(snake).and_then(Value::as_u64)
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
    if let Some(index) = field_u64(value, "failedIndex", "failed_index") {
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

impl LiveBackend {
    pub fn new(url: String, token: String) -> Self {
        Self {
            url,
            token,
            pending_timing: timing::BackendTiming::default(),
            empty_observations: 0,
        }
    }

    fn observe_untimed(&mut self) -> Result<ScreenState, String> {
        let state = ui::fetch_state_opts(&self.url, &self.token, false)?;
        if !state.nodes.is_empty() {
            self.empty_observations = 0;
            return Ok(state);
        }
        self.empty_observations = self.empty_observations.saturating_add(1);
        if self.empty_observations >= 2 {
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
        let full = self.observe_untimed()?;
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
        let payload = json!({
            "actions": actions,
            "fastBatch": fast_batch,
            "verbose": false,
        })
        .to_string();
        let started = Instant::now();
        let http_result = http_request(&self.url, &self.token, "POST", "/act", Some(&payload));
        let elapsed = started.elapsed().as_millis() as u64;
        self.pending_timing.act_http_ms =
            self.pending_timing.act_http_ms.saturating_add(elapsed);
        self.pending_timing.act_requests = self.pending_timing.act_requests.saturating_add(1);
        let (status, body) = http_result?;
        if status >= 400 {
            return Err(format!(
                "HTTP {status}: {}",
                body.chars().take(300).collect::<String>()
            ));
        }
        let value: Value =
            serde_json::from_str(&body).map_err(|e| format!("Invalid /act response: {e}"))?;
        let (settle_ms, diff_ms) = act_timings(&value);
        self.pending_timing.settle_ms =
            self.pending_timing.settle_ms.saturating_add(settle_ms);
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
        let result = self.observe_untimed();
        let elapsed = started.elapsed().as_millis() as u64;
        self.pending_timing.observe_ms = self.pending_timing.observe_ms.saturating_add(elapsed);
        result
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
        let diff = value.get("diffText").and_then(Value::as_str).unwrap_or("");
        Ok(json!({
            "ok": ok,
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

    fn take_timing(&mut self) -> timing::BackendTiming {
        std::mem::take(&mut self.pending_timing)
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
}

#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

impl LlmConfig {
    pub fn from_env(
        model_override: Option<&str>,
        url_override: Option<&str>,
    ) -> Result<Self, String> {
        let base_url = url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                env::var("OCTODROID_LLM_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                env::var("OPENAI_BASE_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
        let api_key = env::var("OCTODROID_LLM_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| env::var("OPENAI_API_KEY").ok().filter(|s| !s.trim().is_empty()))
            .ok_or_else(|| {
                "Missing LLM API key. Set OCTODROID_LLM_KEY (or OPENAI_API_KEY).".to_string()
            })?;
        let model = model_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                env::var("OCTODROID_LLM_MODEL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| env::var("OPENAI_MODEL").ok().filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| "gpt-4o-mini".to_string());
        Ok(Self {
            base_url: base_url.trim().trim_end_matches('/').to_string(),
            api_key: api_key.trim().to_string(),
            model,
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

pub trait LlmClient {
    fn chat(&mut self, body: &Value) -> Result<Value, String>;

    fn chat_stream(
        &mut self,
        body: &Value,
        on_code: &mut dyn FnMut(&str) -> bool,
    ) -> Result<ModelReply, String> {
        let response = self.chat(body)?;
        let mut reply = parse_model_reply(&response)?;
        if reply.tool_name == "run_code" {
            let code = reply
                .tool_args
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if !code.is_empty() && !on_code(&code) {
                reply.stream_stopped = true;
            }
        }
        Ok(reply)
    }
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

pub struct OpenAiLlm {
    pub cfg: LlmConfig,
    agent: ureq::Agent,
}

impl OpenAiLlm {
    pub fn new(cfg: LlmConfig) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(180))
            .timeout_write(Duration::from_secs(30))
            .build();
        Self { cfg, agent }
    }
}

impl LlmClient for OpenAiLlm {
    fn chat(&mut self, body: &Value) -> Result<Value, String> {
        let endpoint = self.cfg.endpoint();
        let payload = serde_json::to_string(body).map_err(|e| e.to_string())?;
        let resp = self
            .agent
            .post(&endpoint)
            .set("Authorization", &format!("Bearer {}", self.cfg.api_key))
            .set("Content-Type", "application/json")
            .send_string(&payload);
        let response = match resp {
            Ok(r) => r,
            Err(ureq::Error::Status(_code, r)) => r,
            Err(ureq::Error::Transport(e)) => {
                return Err(format!("LLM request failed: {e}"));
            }
        };
        let status = response.status();
        let text = response
            .into_string()
            .map_err(|e| format!("Failed reading LLM response: {e}"))?;
        if status >= 400 {
            return Err(format!(
                "LLM HTTP {status}: {}",
                truncate(&text, 400)
            ));
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| format!("Invalid LLM JSON response: {e}"))?;
        if let Some(err) = value.get("error") {
            return Err(format!("LLM error: {}", truncate(&err.to_string(), 400)));
        }
        Ok(value)
    }

    fn chat_stream(
        &mut self,
        body: &Value,
        on_code: &mut dyn FnMut(&str) -> bool,
    ) -> Result<ModelReply, String> {
        let endpoint = self.cfg.endpoint();
        let mut stream_body = body.clone();
        if let Some(obj) = stream_body.as_object_mut() {
            obj.insert("stream".to_string(), json!(true));
        }
        let payload = serde_json::to_string(&stream_body).map_err(|e| e.to_string())?;
        let resp = self
            .agent
            .post(&endpoint)
            .set("Authorization", &format!("Bearer {}", self.cfg.api_key))
            .set("Content-Type", "application/json")
            .set("Accept", "text/event-stream")
            .send_string(&payload);
        let response = match resp {
            Ok(r) => r,
            Err(ureq::Error::Status(_code, r)) => r,
            Err(ureq::Error::Transport(e)) => {
                return Err(format!("LLM request failed: {e}"));
            }
        };
        let status = response.status();
        if status >= 400 {
            let text = response.into_string().unwrap_or_default();
            return Err(format!("LLM HTTP {status}: {}", truncate(&text, 400)));
        }
        let mut reader = BufReader::new(response.into_reader());
        let mut content = String::new();
        let mut tool_id = String::new();
        let mut tool_name = String::new();
        let mut raw_args = String::new();
        let mut prompt_tokens = 0u64;
        let mut completion_tokens = 0u64;
        let mut code_seen = 0usize;
        let mut stopped = false;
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
                return Err(format!("LLM error: {}", truncate(&err.to_string(), 400)));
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
            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                content.push_str(text);
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    if call.get("index").and_then(Value::as_u64).unwrap_or(0) != 0 {
                        continue;
                    }
                    if let Some(id) = call.get("id").and_then(Value::as_str) {
                        tool_id.push_str(id);
                    }
                    let Some(function) = call.get("function") else {
                        continue;
                    };
                    if let Some(name) = function.get("name").and_then(Value::as_str) {
                        tool_name.push_str(name);
                    }
                    if let Some(fragment) = function.get("arguments").and_then(Value::as_str) {
                        raw_args.push_str(fragment);
                        if tool_name.is_empty() || tool_name == "run_code" {
                            let prefix = extract_stream_code_prefix(&raw_args);
                            let total_chars = prefix.chars().count();
                            if total_chars > code_seen {
                                let delta_text: String =
                                    prefix.chars().skip(code_seen).collect();
                                code_seen = total_chars;
                                if !on_code(&delta_text) {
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
        let message = json!({
            "role": "assistant",
            "content": content,
            "tool_calls": [{
                "id": tool_call_id,
                "type": "function",
                "function": {
                    "name": call_name,
                    "arguments": tool_args.to_string(),
                }
            }]
        });
        let response = json!({
            "choices": [{ "message": message }],
            "usage": {
                "prompt_tokens": prompt_tokens,
                "completion_tokens": completion_tokens,
            }
        });
        let mut reply = parse_model_reply(&response)?;
        reply.stream_stopped = stopped;
        Ok(reply)
    }
}

// ---------------------------------------------------------------------------
// Observation + tool definitions + tool execution
// ---------------------------------------------------------------------------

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

/// Compact fresh UI state for the LLM. Every line starts with the node index
/// that the model must pass back to click/fill.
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
    let mut prev_ids: BTreeMap<u32, bool> = BTreeMap::new();
    for node in &prev.nodes {
        prev_by_id.insert(node.id, node);
        prev_ids.insert(node.id, true);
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

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "run_code",
                "description": "Run a Code Mode program (small JavaScript-like script) that can observe the phone UI, call device actions, loop and branch, and optionally call complete(success, message). Prefer one run_code call that does as much of the task as possible instead of one action per turn.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "code": {
                            "type": "string",
                            "description": "OctoScript program using the documented builtins: ui(), find(), click(), fill(), tap(), swipe(), launch(), wait_for_text(), log(), complete(), etc."
                        }
                    },
                    "required": ["code"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "complete",
                "description": "Finish the task if you are not calling complete(...) from inside run_code.",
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

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn arg_f64(args: &Value, key: &str) -> Option<f64> {
    args.get(key).and_then(|v| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
    })
}

fn arg_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
    })
}

fn arg_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(|v| {
        v.as_bool()
            .or_else(|| v.as_str().map(|s| s.eq_ignore_ascii_case("true")))
    })
}

fn find_node<'a>(state: &'a ScreenState, index: u64) -> Result<&'a UiNode, String> {
    state
        .nodes
        .iter()
        .find(|n| u64::from(n.id) == index)
        .ok_or_else(|| {
            format!(
                "Index {index} is not present in the latest UI state. Pick an index from the current screen."
            )
        })
}

/// Convert a model tool call into a phone bridge action JSON (or wait/complete).
pub enum ToolOutcome {
    Action(Value),
    Wait(u64),
    Complete { success: bool, message: String },
}

pub fn tool_call_to_outcome(
    name: &str,
    args: &Value,
    state: &ScreenState,
) -> Result<ToolOutcome, String> {
    let action = match name {
        "click" => {
            let idx = arg_u64(args, "index")
                .ok_or_else(|| "click requires integer 'index'".to_string())?;
            let node = find_node(state, idx)?;
            if matches!(node.cls.as_str(), "OCR" | "VisualBox" | "Template" | "Icon") {
                json!({
                    "type": "tap",
                    "x": node.bounds.center_x(),
                    "y": node.bounds.center_y()
                })
            } else {
                json!({ "type": "click", "selector": format!("#{}", node.id) })
            }
        }
        "fill" => {
            let idx = arg_u64(args, "index")
                .ok_or_else(|| "fill requires integer 'index'".to_string())?;
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| "fill requires string 'text'".to_string())?;
            let node = find_node(state, idx)?;
            json!({ "type": "fill", "selector": format!("#{}", node.id), "text": text })
        }
        "tap" => {
            let x = arg_f64(args, "x").ok_or_else(|| "tap requires number 'x'".to_string())?;
            let y = arg_f64(args, "y").ok_or_else(|| "tap requires number 'y'".to_string())?;
            json!({ "type": "tap", "x": x, "y": y })
        }
        "swipe" => {
            let coords = (
                arg_f64(args, "x1"),
                arg_f64(args, "y1"),
                arg_f64(args, "x2"),
                arg_f64(args, "y2"),
            );
            if let (Some(x1), Some(y1), Some(x2), Some(y2)) = coords {
                let duration = arg_u64(args, "durationMs").unwrap_or(300).clamp(50, 10_000);
                json!({
                    "type": "drag",
                    "path": format!("{x1},{y1};{x2},{y2}"),
                    "durationMs": duration
                })
            } else if let Some(dir) = arg_str(args, "direction") {
                let d = dir.to_lowercase();
                if d != "up" && d != "down" {
                    return Err("swipe direction must be 'up' or 'down', or provide x1,y1,x2,y2".into());
                }
                json!({ "type": "scroll", "direction": d })
            } else {
                return Err("swipe requires direction or x1,y1,x2,y2".to_string());
            }
        }
        "launch" => {
            let app = arg_str(args, "app").ok_or_else(|| "launch requires 'app'".to_string())?;
            json!({ "type": "launch", "selector": app })
        }
        "open_url" => {
            let url = arg_str(args, "url").ok_or_else(|| "open_url requires 'url'".to_string())?;
            json!({ "type": "open_url", "selector": url })
        }
        "press_key" => {
            let key = arg_str(args, "key").ok_or_else(|| "press_key requires 'key'".to_string())?;
            let kind = match key.to_lowercase().as_str() {
                "back" => "back",
                "home" => "home",
                "recents" => "recents",
                "enter" => "press_enter",
                "hide_keyboard" => "hide_keyboard",
                other => return Err(format!("Unsupported key '{other}'")),
            };
            json!({ "type": kind })
        }
        "wait" => {
            let ms = arg_u64(args, "ms").unwrap_or(1000).clamp(100, 10_000);
            return Ok(ToolOutcome::Wait(ms));
        }
        "ask_human" => {
            let reason = arg_str(args, "reason").unwrap_or_else(|| "Needs human input".to_string());
            json!({ "type": "hitl", "selector": reason })
        }
        "complete" => {
            let success = arg_bool(args, "success").unwrap_or(false);
            let message = args
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            return Ok(ToolOutcome::Complete { success, message });
        }
        other => return Err(format!("Unknown tool '{other}'")),
    };
    Ok(ToolOutcome::Action(action))
}

// ---------------------------------------------------------------------------
// Model response parsing + task loop
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ModelReply {
    pub thought: String,
    pub tool_name: String,
    pub tool_args: Value,
    pub args_error: Option<String>,
    pub tool_call_id: String,
    pub assistant_message: Value,
    pub usage: TaskUsage,
    pub stream_stopped: bool,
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
        return Err(format!("LLM error: {}", truncate(&err.to_string(), 400)));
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
    })
}

const SYSTEM_PROMPT: &str = "You control an Android phone via Octodroid Code Mode. Each turn call run_code with 1-5 steps toward the next visible goal (not the whole task, not one click). Use find/wait_for_text/expect-style checks inside the program so it stops if the screen is not what you expected.\n\
Builtins:\n\
- ui()/observe() -> {package,width,height,count,nodes:[{index,label,desc,id,class,clickable,editable,scrollable,focused,checked,x,y}]}; node.index is the node id for click/fill.\n\
- find(text)/find_all(text) -> node index(es) matching label/desc/id case-insensitively; lower(s), upper(s), contains(a,b), len(x).\n\
- click(index), long_click(index), fill(index,text) -> bool; actions auto-refresh before the next indexed action.\n\
- tap(x,y), tap_pct(x,y), drag(x1,y1,x2,y2,ms?), scroll(\"up\"|\"down\"), swipe(...), launch(app), open_url(url), press(\"back\"|\"home\"|\"recents\"|\"enter\"|\"hide_keyboard\") -> bool.\n\
- wait(ms), wait_for_text(text, timeoutMs?) -> bool, ask_human(reason), log(value), complete(success, message).\n\
Syntax: let/const, assignments, ++/--, if/else, for, while, break/continue, return, arrays, indexing, .length, arithmetic, comparisons, && || !, ternary ?:.\n\
Rules:\n\
- Use indices from the latest ui()/find() only; call ui()/find() when the screen changes.\n\
- Choose safe options in permission/popup dialogs; never confirm payments, sends, installs, or account changes without asking via ask_human.\n\
- Call complete(true,\"concise result\") when done, or complete(false,\"reason\") if blocked. Check action booleans and break early on failure.\n\
- Keep log() concise; never dump every UI node.";

fn build_goal_message(task: &str, context: Option<&str>) -> Value {
    let mut content = format!(
        "Task goal:\n{task}\n\nWork step by step using the tools. When finished, call complete(success, message)."
    );
    if let Some(ctx) = context.map(str::trim).filter(|c| !c.is_empty()) {
        content.push_str("\n\nPrevious attempt context:\n");
        content.push_str(ctx);
    }
    json!({
        "role": "user",
        "content": content
    })
}

fn message_text(msg: &Value) -> String {
    match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => {
            let mut out = Vec::new();
            for part in parts {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    out.push(text);
                }
            }
            out.join("\n")
        }
        _ => String::new(),
    }
}

fn is_summary_message(msg: &Value) -> bool {
    msg.get("role").and_then(Value::as_str) == Some("user")
        && message_text(msg).starts_with("Earlier steps:")
}

fn is_observation_message(msg: &Value) -> bool {
    if msg.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    let text = message_text(msg);
    (text.starts_with("Step ") && text.contains("UI state:"))
        || text.starts_with("[older screen omitted]")
}

fn summarize_tool_text(content: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(content) else {
        return one_line(content, 100);
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(ok) = value.get("ok").and_then(Value::as_bool) {
        parts.push(if ok { "ok".to_string() } else { "failed".to_string() });
    }
    if let Some(success) = value.get("success").and_then(Value::as_bool) {
        parts.push(
            if success {
                "success".to_string()
            } else {
                "failure".to_string()
            },
        );
    }
    if let Some(error) = value
        .get("error")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        parts.push(one_line(error, 80));
    }
    if let Some(actions) = value.get("actions").and_then(Value::as_u64) {
        parts.push(format!("actions={actions}"));
    }
    if parts.is_empty() {
        one_line(content, 100)
    } else {
        parts.join(", ")
    }
}

fn summarize_assistant_tool(assistant: &Value, tool: Option<&Value>) -> String {
    let calls = assistant
        .get("tool_calls")
        .and_then(Value::as_array);
    let mut line = String::new();
    if let Some(call) = calls.and_then(|items| items.first()) {
        let name = call
            .get("function")
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("tool");
        let raw_args = call
            .get("function")
            .and_then(|f| f.get("arguments"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let desc = match serde_json::from_str::<Value>(raw_args) {
            Ok(args) => match args.get("code").and_then(Value::as_str) {
                Some(code) => one_line(code, 80),
                None => one_line(&args.to_string(), 80),
            },
            Err(_) => one_line(raw_args, 80),
        };
        line.push_str(name);
        if !desc.is_empty() {
            line.push('(');
            line.push_str(&desc);
            line.push(')');
        }
    } else {
        line.push_str("step");
    }
    if let Some(tool_msg) = tool {
        let content = message_text(tool_msg);
        line.push_str(" -> ");
        line.push_str(&summarize_tool_text(&content));
    }
    line
}

fn prune_agent_messages(messages: &mut Vec<Value>, config: HistoryConfig) {
    if messages.len() < 2 {
        return;
    }
    let keep_observations = config.keep_observations.max(1);
    let keep_exchanges = config.keep_exchanges.max(1);
    let mut summary_lines: Vec<String> = Vec::new();
    let summary_index = messages.iter().position(is_summary_message);
    if let Some(index) = summary_index {
        let text = message_text(&messages[index]);
        for line in text.lines().skip(1) {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                summary_lines.push(trimmed.to_string());
            }
        }
    }
    let mut assistant_indices: Vec<usize> = Vec::new();
    for (index, msg) in messages.iter().enumerate() {
        if msg.get("role").and_then(Value::as_str) == Some("assistant") {
            assistant_indices.push(index);
        }
    }
    let mut cutoff = if assistant_indices.len() > keep_exchanges {
        assistant_indices[assistant_indices.len() - keep_exchanges]
    } else {
        2
    };
    if cutoff > 2 && is_observation_message(&messages[cutoff - 1]) {
        cutoff -= 1;
    }
    let mut pending_assistant: Option<&Value> = None;
    let scan_start = 2;
    for msg in &messages[scan_start..cutoff.min(messages.len())] {
        if is_summary_message(msg) {
            continue;
        }
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "assistant" {
            if let Some(previous) = pending_assistant.take() {
                summary_lines.push(summarize_assistant_tool(previous, None));
            }
            pending_assistant = Some(msg);
        } else if role == "tool" {
            if let Some(previous) = pending_assistant.take() {
                summary_lines.push(summarize_assistant_tool(previous, Some(msg)));
            }
        }
    }
    if let Some(previous) = pending_assistant.take() {
        summary_lines.push(summarize_assistant_tool(previous, None));
    }
    let obs_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, msg)| is_observation_message(msg))
        .map(|(index, _)| index)
        .collect();
    let full_from = if obs_indices.len() > keep_observations {
        obs_indices[obs_indices.len() - keep_observations]
    } else {
        0
    };
    let mut kept: Vec<Value> = Vec::new();
    kept.push(messages[0].clone());
    kept.push(messages[1].clone());
    for (index, msg) in messages.iter().enumerate() {
        if index >= cutoff {
            break;
        }
        if is_observation_message(msg) && index >= full_from {
            kept.push(msg.clone());
        }
    }
    if !summary_lines.is_empty() {
        kept.push(json!({
            "role": "user",
            "content": format!("Earlier steps:\n{}", summary_lines.join("\n")),
        }));
    }
    for (index, msg) in messages.iter().enumerate().skip(cutoff) {
        if is_summary_message(msg) {
            continue;
        }
        if is_observation_message(msg) {
            if index >= full_from {
                kept.push(msg.clone());
            } else {
                kept.push(json!({
                    "role": "user",
                    "content": "[older screen omitted]",
                }));
            }
        } else {
            kept.push(msg.clone());
        }
    }
    *messages = kept;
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

fn mark_failed(task: &mut TaskRecord, message: String) {
    task.status = "failed".to_string();
    task.succeeded = Some(false);
    if task.message.is_empty() {
        task.message = message.clone();
    }
    task.error = Some(message);
}

fn run_tool(
    backend: &mut dyn AgentBackend,
    name: &str,
    args: &Value,
    args_error: Option<&str>,
    state: &ScreenState,
) -> Value {
    if let Some(err) = args_error {
        return json!({ "ok": false, "error": err });
    }
    let outcome = match tool_call_to_outcome(name, args, state) {
        Ok(o) => o,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    match outcome {
        ToolOutcome::Wait(ms) => {
            backend.sleep_ms(ms);
            json!({ "ok": true, "waitedMs": ms })
        }
        ToolOutcome::Complete { success, message } => {
            json!({ "ok": true, "success": success, "message": message })
        }
        ToolOutcome::Action(action) => {
            match backend.act(&action) {
                Ok(result) => result,
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
    }
}

fn record_step_timing(
    task: &mut TaskRecord,
    backend: &mut dyn AgentBackend,
    step_started: Instant,
    llm_ms: u64,
    tokens_in: u64,
    tokens_out: u64,
    est_prompt_tokens: u64,
    show_timing: bool,
) {
    let pending = backend.take_timing();
    let sample = timing::StepTiming {
        step: task.steps,
        observe_ms: pending.observe_ms,
        act_http_ms: pending.act_http_ms,
        settle_ms: pending.settle_ms,
        diff_ms: pending.diff_ms,
        llm_ms,
        total_ms: step_started.elapsed().as_millis() as u64,
        tokens_in,
        tokens_out,
        actions: pending.actions,
        act_requests: pending.act_requests,
        est_prompt_tokens,
    };
    if show_timing {
        eprintln!("{}", timing::step_line(&sample));
    }
    task.timing.push(sample);
}

/// Run the observe -> model -> act loop until completion, failure, cancellation,
/// or max steps.
#[cfg(test)]
pub fn run_agent(
    task: &mut TaskRecord,
    backend: &mut dyn AgentBackend,
    llm: &mut dyn LlmClient,
    store_dir: Option<&Path>,
) {
    run_agent_with_context(task, backend, llm, store_dir, None);
}

#[cfg(test)]
pub fn run_agent_with_context(
    task: &mut TaskRecord,
    backend: &mut dyn AgentBackend,
    llm: &mut dyn LlmClient,
    store_dir: Option<&Path>,
    context: Option<&str>,
) {
    run_agent_with_options(task, backend, llm, store_dir, context, RunConfig::default());
}

pub fn run_agent_with_options(
    task: &mut TaskRecord,
    backend: &mut dyn AgentBackend,
    llm: &mut dyn LlmClient,
    store_dir: Option<&Path>,
    context: Option<&str>,
    config: RunConfig,
) {
    let show_timing = config.show_timing;
    let batch = config.batch;
    let history = config.history;
    let block_actions = config.block_actions.max(1);
    let block_observations = config.block_observations.max(1);
    task.status = "running".to_string();
    task.started_at_ms = Some(now_ms());
    task.succeeded = None;
    task.error = None;
    task.message.clear();
    task.steps = 0;
    task.actions = 0;
    task.llm_ms = 0;
    task.usage = TaskUsage::default();
    task.timing = timing::TaskTiming::default();
    task.finished_at_ms = None;
    push_event(
        task,
        "task_started",
        json!({
            "task": task.task,
            "device": task.device,
            "model": task.model,
            "vision": task.vision,
            "maxSteps": task.max_steps,
        }),
    );
    if let Some(dir) = store_dir {
        let _ = save_task_at(dir, task);
    }

    let tools = tool_definitions();
    let mut messages = vec![
        json!({ "role": "system", "content": SYSTEM_PROMPT }),
        build_goal_message(&task.task, context),
    ];
    let mut prev_state: Option<ScreenState> = None;
    let mut pending_state: Option<ScreenState> = None;
    let mut pending_observation: Option<String> = None;

    loop {
        if task.cancel_requested || is_cancel_requested(store_dir, &task.id) {
            task.status = "cancelled".to_string();
            task.succeeded = Some(false);
            task.message = "Task cancelled".to_string();
            task.finished_at_ms = Some(now_ms());
            push_event(task, "task_cancelled", json!({ "steps": task.steps }));
            break;
        }
        if task.max_steps > 0 && task.steps >= task.max_steps {
            let msg = format!("Maximum steps reached ({})", task.max_steps);
            mark_failed(task, msg.clone());
            task.message = msg;
            task.finished_at_ms = Some(now_ms());
            push_event(
                task,
                "task_failed",
                json!({ "error": task.error, "steps": task.steps }),
            );
            break;
        }
        for msg in drain_messages(store_dir, &task.id) {
            messages.push(json!({
                "role": "user",
                "content": format!("User clarification: {msg}")
            }));
            push_event(task, "user_message", json!({ "message": msg }));
        }

        let step_started = Instant::now();
        let _ = backend.take_timing();
        let state = if let Some(cached) = pending_state.take() {
            cached
        } else {
            match backend.observe() {
                Ok(s) => s,
                Err(e) => {
                    mark_failed(task, format!("Observation failed: {e}"));
                    task.finished_at_ms = Some(now_ms());
                    push_event(task, "task_failed", json!({ "error": task.error }));
                    break;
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
        push_event(
            task,
            "observation",
            json!({
                "step": task.steps + 1,
                "packageName": state.package_name,
                "nodeCount": state.nodes.len(),
                "truncated": state.truncated_count,
                "screenWidth": state.screen_width,
                "screenHeight": state.screen_height,
                "formatted": observation,
            }),
        );

        let mut screenshot_error: Option<String> = None;
        let vision_image = if task.vision {
            match backend.screenshot() {
                Ok(bytes) => {
                    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    Some(format!("data:image/jpeg;base64,{encoded}"))
                }
                Err(e) => {
                    screenshot_error = Some(e);
                    None
                }
            }
        } else {
            None
        };
        if let Some(e) = &screenshot_error {
            push_event(task, "screenshot_failed", json!({ "error": e }));
        }
        if carried_observation.is_none() {
            messages.push(observation_message(task.steps + 1, &observation, vision_image));
        }
        prune_agent_messages(&mut messages, history);

        let body = json!({
            "model": task.model,
            "messages": messages,
            "tools": tools,
            "tool_choice": "auto",
            "temperature": 0,
        });
        let request_chars = serde_json::to_string(&body)
            .map(|s| s.chars().count())
            .unwrap_or(0);
        let est_prompt_tokens = (request_chars / 4) as u64;
        let total_cap = task.max_steps.max(1).saturating_mul(15);
        let remaining = total_cap.saturating_sub(task.actions);
        let llm_started = Instant::now();
        let mut streamed_outcome: Option<codemode::CodeOutcome> = None;
        let mut stream_partial_code: Option<String> = None;
        let mut stream_stopped = false;
        let reply_result: Result<ModelReply, (bool, String)> = {
            let mut splitter = codemode::StatementSplitter::new();
            let mut session = codemode::CodeSession::new(
                backend,
                &state,
                remaining.min(block_actions),
                block_observations,
                batch,
            );
            let mut buffered: Vec<String> = Vec::new();
            let mut early: Option<(String, Option<String>)> = None;
            let mut saw_action = false;
            let mut partial_code = String::new();
            let result = llm.chat_stream(&body, &mut |delta: &str| -> bool {
                if early.is_some() {
                    return false;
                }
                partial_code.push_str(delta);
                let statements = splitter.push(delta);
                for statement in statements {
                    if early.is_some() {
                        break;
                    }
                    if !saw_action && codemode::is_side_effect_free_statement(&statement) {
                        match session.exec_stream_statement(&statement) {
                            Ok(true) => {}
                            Ok(false) => {
                                let err = format!("Check failed: {}", one_line(&statement, 120));
                                session.fail(err.clone(), Some(statement.clone()));
                                early = Some((err, Some(statement)));
                                break;
                            }
                            Err(err) => {
                                early = Some((err, Some(statement)));
                                break;
                            }
                        }
                        if session.is_completed() {
                            break;
                        }
                    } else {
                        saw_action = true;
                        buffered.push(statement);
                    }
                }
                early.is_none()
            });
            match result {
                Ok(reply) => {
                    let mut early_error = early.as_ref().map(|item| item.0.clone());
                    let stopped = reply.stream_stopped || early.is_some();
                    if !stopped {
                        let tail = splitter.finish();
                        for statement in tail {
                            if early_error.is_some() || session.is_completed() {
                                break;
                            }
                            if !saw_action && codemode::is_side_effect_free_statement(&statement) {
                                match session.exec_stream_statement(&statement) {
                                    Ok(true) => {}
                                    Ok(false) => {
                                        let err = format!("Check failed: {}", one_line(&statement, 120));
                                        session.fail(err.clone(), Some(statement.clone()));
                                        early_error = Some(err);
                                        break;
                                    }
                                    Err(err) => {
                                        early_error = Some(err);
                                        break;
                                    }
                                }
                            } else {
                                saw_action = true;
                                buffered.push(statement);
                            }
                        }
                    }
                    if early_error.is_none() && !stopped && !buffered.is_empty() && !session.is_completed() {
                        let buffered_code = buffered.join("\n");
                        match session.exec_stream_statement(&buffered_code) {
                            Ok(true) => {}
                            Ok(false) => {
                                let err = format!("Check failed: {}", one_line(&buffered_code, 120));
                                session.fail(err.clone(), None);
                                early_error = Some(err);
                            }
                            Err(err) => early_error = Some(err),
                        }
                    }
                    if let Some(err) = &early_error {
                        if let Some((_, statement)) = &early {
                            session.fail(err.clone(), statement.clone());
                        } else {
                            session.fail(err.clone(), None);
                        }
                    }
                    let stopped_early = stopped || early_error.is_some();
                    if stopped_early {
                        let reply_code = reply
                            .tool_args
                            .get("code")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let partial = if !reply_code.is_empty() {
                            reply_code
                        } else {
                            partial_code.clone()
                        };
                        stream_partial_code = Some(partial);
                        stream_stopped = true;
                    }
                    streamed_outcome = Some(session.finish());
                    Ok(reply)
                }
                Err(err) => Err((true, err)),
            }
        };
        let llm_elapsed_ms = llm_started.elapsed().as_millis() as u64;
        task.llm_ms = task.llm_ms.saturating_add(llm_elapsed_ms);
        let reply = match reply_result {
            Ok(reply) => reply,
            Err((request_failed, err)) => {
                let message = if request_failed {
                    format!("LLM request failed: {err}")
                } else {
                    err
                };
                mark_failed(task, message);
                task.finished_at_ms = Some(now_ms());
                push_event(
                    task,
                    "task_failed",
                    json!({ "error": task.error, "llmMs": llm_elapsed_ms }),
                );
                break;
            }
        };
        task.steps += 1;
        task.usage.add(&reply.usage);
        push_event(
            task,
            "model_response",
            json!({
                "step": task.steps,
                "thought": reply.thought,
                "tool": reply.tool_name,
                "arguments": reply.tool_args,
                "argsError": reply.args_error,
                "usage": reply.usage,
                "llmMs": llm_elapsed_ms,
            }),
        );
        messages.push(reply.assistant_message.clone());

        if reply.tool_name == "run_code" {
            let code = reply
                .tool_args
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let streamed = streamed_outcome.is_some();
            if !streamed {
            if let Some(err) = &reply.args_error {
                let result = json!({ "ok": false, "error": err });
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": reply.tool_call_id,
                    "content": result.to_string(),
                }));
                push_event(
                    task,
                    "tool_result",
                    json!({ "step": task.steps, "tool": "run_code", "ok": false, "error": err }),
                );
                record_step_timing(
                    task,
                    backend,
                    step_started,
                    llm_elapsed_ms,
                    reply.usage.prompt_tokens,
                    reply.usage.completion_tokens,
                    est_prompt_tokens,
                    show_timing,
                );
                if let Some(dir) = store_dir {
                    let _ = save_task_at(dir, task);
                }
                continue;
            }
            if code.trim().is_empty() {
                let err = "run_code requires non-empty 'code'";
                let result = json!({ "ok": false, "error": err });
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": reply.tool_call_id,
                    "content": result.to_string(),
                }));
                push_event(
                    task,
                    "tool_result",
                    json!({ "step": task.steps, "tool": "run_code", "ok": false, "error": err }),
                );
                record_step_timing(
                    task,
                    backend,
                    step_started,
                    llm_elapsed_ms,
                    reply.usage.prompt_tokens,
                    reply.usage.completion_tokens,
                    est_prompt_tokens,
                    show_timing,
                );
                if let Some(dir) = store_dir {
                    let _ = save_task_at(dir, task);
                }
                continue;
            }
            }
            if task.actions >= total_cap {
                let msg = format!("Action budget reached ({total_cap})");
                mark_failed(task, msg.clone());
                task.message = msg;
                task.finished_at_ms = Some(now_ms());
                push_event(
                    task,
                    "task_failed",
                    json!({ "error": task.error, "steps": task.steps, "actions": task.actions }),
                );
                record_step_timing(
                    task,
                    backend,
                    step_started,
                    llm_elapsed_ms,
                    reply.usage.prompt_tokens,
                    reply.usage.completion_tokens,
                    est_prompt_tokens,
                    show_timing,
                );
                if let Some(dir) = store_dir {
                    let _ = save_task_at(dir, task);
                }
                break;
            }
            let exec_started = Instant::now();
            let outcome = match streamed_outcome.take() {
                Some(outcome) => outcome,
                None => codemode::execute_code_with_limits(
                    backend,
                    &state,
                    &code,
                    remaining.min(block_actions),
                    block_observations,
                    batch,
                ),
            };
            let exec_ms = exec_started.elapsed().as_millis() as u64;
            task.actions = task.actions.saturating_add(outcome.actions.len() as u32);
            for rec in &outcome.actions {
                push_event(
                    task,
                    "code_action",
                    json!({
                        "step": task.steps,
                        "tool": rec.tool,
                        "action": rec.action,
                        "dsl": rec.step,
                        "target": rec.target,
                        "result": rec.result,
                    }),
                );
            }
            push_event(
                task,
                "code_result",
                json!({
                    "step": task.steps,
                    "code": code,
                    "ok": outcome.ok,
                    "error": outcome.error,
                    "failedStatement": outcome.failed_statement,
                    "logs": outcome.logs,
                    "actions": outcome.actions.len(),
                    "observations": outcome.observations,
                    "execMs": exec_ms,
                    "streamed": streamed,
                    "streamStopped": stream_stopped,
                    "partialCode": stream_partial_code,
                    "completed": outcome.completed.as_ref().map(|(success, message)| json!({
                        "success": success,
                        "message": message,
                    })),
                }),
            );
            if let Some((success, message)) = outcome.completed.clone() {
                task.succeeded = Some(success);
                task.message = message.clone();
                if success {
                    task.status = "completed".to_string();
                    task.error = None;
                } else {
                    task.status = "failed".to_string();
                    task.error = Some(if message.is_empty() {
                        "Task code reported failure".to_string()
                    } else {
                        message.clone()
                    });
                }
                task.finished_at_ms = Some(now_ms());
                push_event(
                    task,
                    "complete",
                    json!({
                        "success": success,
                        "message": message,
                        "steps": task.steps,
                        "actions": task.actions,
                    }),
                );
                record_step_timing(
                    task,
                    backend,
                    step_started,
                    llm_elapsed_ms,
                    reply.usage.prompt_tokens,
                    reply.usage.completion_tokens,
                    est_prompt_tokens,
                    show_timing,
                );
                if let Some(dir) = store_dir {
                    let _ = save_task_at(dir, task);
                }
                break;
            }
            let after_result = backend.observe();
            let screen_text = match after_result {
                Ok(after) => {
                    let diff = format_diff(&state, &after);
                    pending_state = Some(after);
                    pending_observation = Some(diff.clone());
                    diff
                }
                Err(e) => {
                    push_event(
                        task,
                        "observation_failed",
                        json!({ "step": task.steps, "error": e }),
                    );
                    format!("<observation failed: {e}>")
                }
            };
            let mut result = json!({
                "ok": outcome.ok,
                "error": outcome.error,
                "failedStatement": outcome.failed_statement,
                "logs": outcome.logs,
                "actions": outcome.actions.len(),
                "observations": outcome.observations,
                "screen": screen_text,
            });
            if let Some(partial) = &stream_partial_code {
                result["partialCode"] = json!(partial);
            }
            if stream_stopped {
                result["streamStopped"] = json!(true);
            }
            messages.push(json!({
                "role": "tool",
                "tool_call_id": reply.tool_call_id,
                "content": truncate(&result.to_string(), 4000),
            }));
            record_step_timing(
                task,
                backend,
                step_started,
                llm_elapsed_ms,
                reply.usage.prompt_tokens,
                reply.usage.completion_tokens,
                est_prompt_tokens,
                show_timing,
            );
            if let Some(dir) = store_dir {
                let _ = save_task_at(dir, task);
            }
            continue;
        }

        if reply.tool_name == "complete" {
            if let Some(err) = &reply.args_error {
                let result = json!({ "ok": false, "error": err });
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": reply.tool_call_id,
                    "content": result.to_string(),
                }));
                push_event(
                    task,
                    "tool_result",
                    json!({ "step": task.steps, "tool": "complete", "ok": false, "error": err }),
                );
                record_step_timing(
                    task,
                    backend,
                    step_started,
                    llm_elapsed_ms,
                    reply.usage.prompt_tokens,
                    reply.usage.completion_tokens,
                    est_prompt_tokens,
                    show_timing,
                );
                if let Some(dir) = store_dir {
                    let _ = save_task_at(dir, task);
                }
                if task.steps >= task.max_steps {
                    let msg = format!("Maximum steps reached ({})", task.max_steps);
                    mark_failed(task, msg.clone());
                    task.message = msg;
                    task.finished_at_ms = Some(now_ms());
                    break;
                }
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
            task.succeeded = Some(success);
            task.message = message.clone();
            if success {
                task.status = "completed".to_string();
                task.error = None;
            } else {
                task.status = "failed".to_string();
                task.error = Some(if message.is_empty() {
                    "Task reported failure".to_string()
                } else {
                    message.clone()
                });
            }
            task.finished_at_ms = Some(now_ms());
            push_event(
                task,
                "complete",
                json!({ "success": success, "message": message, "steps": task.steps }),
            );
            record_step_timing(
                task,
                backend,
                step_started,
                llm_elapsed_ms,
                reply.usage.prompt_tokens,
                reply.usage.completion_tokens,
                est_prompt_tokens,
                show_timing,
            );
            if let Some(dir) = store_dir {
                let _ = save_task_at(dir, task);
            }
            break;
        }

        let result = run_tool(
            backend,
            &reply.tool_name,
            &reply.tool_args,
            reply.args_error.as_deref(),
            &state,
        );
        push_event(
            task,
            "tool_result",
            json!({
                "step": task.steps,
                "tool": reply.tool_name,
                "arguments": reply.tool_args,
                "result": result,
            }),
        );
        let result_text = truncate(&result.to_string(), 2000);
        messages.push(json!({
            "role": "tool",
            "tool_call_id": reply.tool_call_id,
            "content": result_text,
        }));
        record_step_timing(
            task,
            backend,
            step_started,
            llm_elapsed_ms,
            reply.usage.prompt_tokens,
            reply.usage.completion_tokens,
            est_prompt_tokens,
            show_timing,
        );
        if let Some(dir) = store_dir {
            let _ = save_task_at(dir, task);
        }
    }

    if task.finished_at_ms.is_none() {
        task.finished_at_ms = Some(now_ms());
    }
    task.usage.total_tokens = task
        .usage
        .prompt_tokens
        .saturating_add(task.usage.completion_tokens);
    if show_timing {
        eprintln!("{}", timing::summary_table(&task.timing));
    }
    if let Some(dir) = store_dir {
        let _ = save_task_at(dir, task);
    }
}

// ---------------------------------------------------------------------------
// CLI commands
// ---------------------------------------------------------------------------

const TASK_USAGE: &str = "Usage: octodroid task [--model <name>] [--llm-url <url>] [--max-steps N] [--vision] [--timing] [--batch] [--keep-observations N] [--keep-exchanges N] [--actions-per-block N] [--observations-per-block N] <goal...>";
const TASKS_USAGE: &str = "Usage: octodroid tasks [list | show <id> | trajectory <id> | stop <id> | send <id> <message...>]";

pub fn cmd_task(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    let mut model_override: Option<String> = None;
    let mut url_override: Option<String> = None;
    let mut max_steps = DEFAULT_MAX_STEPS;
    let mut vision = false;
    let mut show_timing = false;
    let mut batch = false;
    let mut history = HistoryConfig::default();
    let mut block_actions = DEFAULT_BLOCK_ACTIONS;
    let mut block_observations = DEFAULT_BLOCK_OBSERVATIONS;
    let mut goal_parts: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--model" => {
                i += 1;
                model_override = Some(
                    args.get(i)
                        .ok_or_else(|| "--model requires a value".to_string())?
                        .clone(),
                );
            }
            "--llm-url" => {
                i += 1;
                url_override = Some(
                    args.get(i)
                        .ok_or_else(|| "--llm-url requires a value".to_string())?
                        .clone(),
                );
            }
            "--max-steps" => {
                i += 1;
                max_steps = args
                    .get(i)
                    .ok_or_else(|| "--max-steps requires a number".to_string())?
                    .parse::<u32>()
                    .map_err(|_| "--max-steps expects a number".to_string())?
                    .clamp(1, 200);
            }
            "--vision" => vision = true,
            "--timing" => show_timing = true,
            "--batch" => batch = true,
            "--keep-observations" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--keep-observations requires a number".to_string())?;
                history.keep_observations = raw
                    .parse::<usize>()
                    .map_err(|_| "--keep-observations must be a positive number".to_string())?
                    .clamp(1, 50);
            }
            "--keep-exchanges" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--keep-exchanges requires a number".to_string())?;
                history.keep_exchanges = raw
                    .parse::<usize>()
                    .map_err(|_| "--keep-exchanges must be a positive number".to_string())?
                    .clamp(1, 50);
            }
            "--actions-per-block" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--actions-per-block requires a number".to_string())?;
                block_actions = raw
                    .parse::<u32>()
                    .map_err(|_| "--actions-per-block must be a positive number".to_string())?
                    .clamp(1, 100);
            }
            "--observations-per-block" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--observations-per-block requires a number".to_string())?;
                block_observations = raw
                    .parse::<u32>()
                    .map_err(|_| "--observations-per-block must be a positive number".to_string())?
                    .clamp(1, 200);
            }
            "-h" | "--help" => {
                println!("{TASK_USAGE}");
                return Ok(());
            }
            other if other.starts_with("--") => {
                return Err(format!("Unknown task flag: {other}. {TASK_USAGE}"));
            }
            other => goal_parts.push(other.to_string()),
        }
        i += 1;
    }
    let goal = goal_parts.join(" ").trim().to_string();
    if goal.is_empty() {
        return Err(TASK_USAGE.to_string());
    }
    let dev = devices::resolve_device(device_override)?;
    let dir = tasks_dir();
    let initial_model = model_override
        .clone()
        .or_else(|| env::var("OCTODROID_LLM_MODEL").ok())
        .or_else(|| env::var("OPENAI_MODEL").ok())
        .unwrap_or_else(|| "gpt-4o-mini".to_string());
    let mut task = create_task_record(
        goal.clone(),
        dev.name.clone(),
        initial_model,
        vision,
        max_steps,
    );
    save_task_at(&dir, &task)?;

    let llm_cfg = match LlmConfig::from_env(model_override.as_deref(), url_override.as_deref()) {
        Ok(cfg) => cfg,
        Err(e) => {
            mark_failed(&mut task, e.clone());
            task.finished_at_ms = Some(now_ms());
            let _ = save_task_at(&dir, &task);
            if show_timing {
                eprintln!("{}", timing::summary_table(&task.timing));
            }
            println!(
                "{}",
                serde_json::to_string(&task_summary_json(&task))
                    .map_err(|e| e.to_string())?
            );
            return Err(e);
        }
    };
    task.model = llm_cfg.model.clone();
    let mut backend = LiveBackend::new(dev.url, dev.token);
    let mut llm = OpenAiLlm::new(llm_cfg);
    let config = RunConfig {
        show_timing,
        batch,
        history,
        block_actions,
        block_observations,
    };
    run_agent_with_options(
        &mut task,
        &mut backend,
        &mut llm,
        Some(&dir),
        None,
        config,
    );
    let _ = save_task_at(&dir, &task);
    println!(
        "{}",
        serde_json::to_string(&task_summary_json(&task)).map_err(|e| e.to_string())?
    );
    if task.status == "completed" && task.succeeded == Some(true) {
        Ok(())
    } else {
        Err(task
            .error
            .clone()
            .unwrap_or_else(|| task.message.clone()))
    }
}

pub fn cmd_tasks(args: &[String]) -> Result<(), String> {
    let dir = tasks_dir();
    let sub = args.first().map(|s| s.as_str()).unwrap_or("list");
    match sub {
        "list" | "ls" => {
            let mut limit = 20usize;
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--limit" => {
                        i += 1;
                        limit = args
                            .get(i)
                            .ok_or_else(|| "--limit requires a number".to_string())?
                            .parse::<usize>()
                            .map_err(|_| "--limit expects a number".to_string())?
                            .clamp(1, 200);
                    }
                    other => return Err(format!("Unknown tasks flag: {other}. {TASKS_USAGE}")),
                }
                i += 1;
            }
            let all = list_tasks_at(&dir)?;
            let summaries: Vec<Value> = all
                .iter()
                .take(limit)
                .map(task_status_json)
                .collect();
            println!(
                "{}",
                json!({ "ok": true, "count": all.len(), "tasks": summaries, "tasksDir": dir.display().to_string() })
            );
        }
        "show" | "status" => {
            let id = args
                .get(1)
                .ok_or_else(|| "Usage: octodroid tasks show <id>".to_string())?;
            let task = load_task_at(&dir, id)?;
            println!("{}", task_summary_json(&task));
        }
        "trajectory" | "trace" => {
            let id = args
                .get(1)
                .ok_or_else(|| "Usage: octodroid tasks trajectory <id>".to_string())?;
            let task = load_task_at(&dir, id)?;
            println!("{}", task_trajectory_json(&task));
        }
        "stop" | "cancel" => {
            let id = args
                .get(1)
                .ok_or_else(|| "Usage: octodroid tasks stop <id>".to_string())?;
            request_cancel(&dir, id)?;
            if let Ok(mut task) = load_task_at(&dir, id) {
                task.cancel_requested = true;
                let _ = save_task_at(&dir, &task);
            }
            println!("{}", json!({ "ok": true, "taskId": id, "cancelRequested": true }));
        }
        "send" | "message" => {
            let id = args
                .get(1)
                .ok_or_else(|| "Usage: octodroid tasks send <id> <message>".to_string())?;
            let message = args[2..].join(" ");
            if message.trim().is_empty() {
                return Err("Usage: octodroid tasks send <id> <message>".to_string());
            }
            queue_task_message(&dir, id, message.trim())?;
            println!("{}", json!({ "ok": true, "taskId": id, "queued": true }));
        }
        "-h" | "--help" => println!("{TASKS_USAGE}"),
        other => return Err(format!("Unknown tasks subcommand '{other}'. {TASKS_USAGE}")),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::NodeBounds;
    use std::collections::VecDeque;

    fn node(id: u32, cls: &str, label: &str, clickable: bool) -> UiNode {
        UiNode {
            id,
            cls: cls.to_string(),
            label: label.to_string(),
            bounds: NodeBounds {
                left: id as i32 * 100,
                top: 100,
                right: id as i32 * 100 + 80,
                bottom: 180,
            },
            clickable,
            editable: cls.contains("EditText"),
            ..Default::default()
        }
    }

    fn screen(pkg: &str, nodes: Vec<UiNode>) -> ScreenState {
        ScreenState {
            package_name: pkg.to_string(),
            screen_width: 1080,
            screen_height: 2400,
            nodes,
            truncated_count: 0,
        }
    }

    struct FakeBackend {
        states: VecDeque<ScreenState>,
        actions: Vec<Value>,
        waits: Vec<u64>,
    }

    impl FakeBackend {
        fn new(states: Vec<ScreenState>) -> Self {
            Self {
                states: states.into(),
                actions: Vec::new(),
                waits: Vec::new(),
            }
        }
    }

    impl AgentBackend for FakeBackend {
        fn observe(&mut self) -> Result<ScreenState, String> {
            if self.states.len() > 1 {
                Ok(self.states.pop_front().unwrap())
            } else {
                self.states
                    .front()
                    .cloned()
                    .ok_or_else(|| "no states".to_string())
            }
        }
        fn act(&mut self, action: &Value) -> Result<Value, String> {
            self.actions.push(action.clone());
            Ok(json!({ "ok": true, "error": null, "diffText": "changed" }))
        }
        fn sleep_ms(&mut self, ms: u64) {
            self.waits.push(ms);
        }
    }

    struct FakeLlm {
        replies: VecDeque<Value>,
        requests: Vec<Value>,
        fail_after: Option<usize>,
    }

    impl FakeLlm {
        fn new(replies: Vec<Value>) -> Self {
            Self {
                replies: replies.into(),
                requests: Vec::new(),
                fail_after: None,
            }
        }
    }

    impl LlmClient for FakeLlm {
        fn chat(&mut self, body: &Value) -> Result<Value, String> {
            self.requests.push(body.clone());
            if let Some(limit) = self.fail_after {
                if self.requests.len() > limit {
                    return Err("boom".to_string());
                }
            }
            self.replies
                .pop_front()
                .ok_or_else(|| "no more scripted replies".to_string())
        }
    }

    fn tool_reply(name: &str, args: Value, prompt: u64, completion: u64) -> Value {
        json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": format!("thinking about {name}"),
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": args.to_string()
                        }
                    }]
                }
            }],
            "usage": {
                "prompt_tokens": prompt,
                "completion_tokens": completion,
                "total_tokens": prompt + completion
            }
        })
    }

    #[test]
    fn formats_fresh_indexed_observation_for_the_model() {
        let st = screen(
            "com.android.settings",
            vec![
                node(1, "android.widget.EditText", "Search settings", false),
                node(2, "android.widget.TextView", "Wi-Fi", true),
                UiNode {
                    id: 3,
                    cls: "android.view.View".into(),
                    ..Default::default()
                },
            ],
        );
        let text = format_observation(&st);
        assert!(text.contains("package=com.android.settings"));
        assert!(text.contains("[1] EditText \"Search settings\""));
        assert!(text.contains("[editable"));
        assert!(text.contains("[2] TextView \"Wi-Fi\""));
        assert!(text.contains("[clickable"));
        assert!(!text.contains("[3]"));
    }

    #[test]
    fn formats_modal_subtree_collapses_repeats_and_caps_labels() {
        let long_label = "A".repeat(100);
        let mut nodes = vec![
            UiNode {
                id: 1,
                cls: "androidx.appcompat.app.AlertDialog".into(),
                label: "".into(),
                bounds: NodeBounds {
                    left: 0,
                    top: 100,
                    right: 1000,
                    bottom: 900,
                },
                ..Default::default()
            },
            node(2, "android.widget.TextView", &long_label, false),
        ];
        for id in 3..6 {
            nodes.push(node(id, "android.widget.Button", "Repeat", true));
        }
        nodes.push(UiNode {
            id: 9,
            cls: "android.widget.Button".into(),
            label: "Behind".into(),
            bounds: NodeBounds {
                left: 0,
                top: 1500,
                right: 100,
                bottom: 1600,
            },
            clickable: true,
            ..Default::default()
        });
        let text = format_observation(&screen("com.app", nodes));
        assert!(!text.contains("Behind"));
        assert!(!text.contains("center="));
        assert!(text.contains(&"A".repeat(60)));
        assert!(!text.contains(&"A".repeat(61)));
        assert!(text.contains("Repeat"));
        assert!(text.contains("... x 3"));
    }

    #[test]
    fn formats_synthetic_vision_nodes_with_source_and_confidence() {
        let st = screen(
            "com.game",
            vec![
                UiNode {
                    id: 1,
                    cls: "OCR".into(),
                    label: "Play".into(),
                    bounds: NodeBounds {
                        left: 10,
                        top: 20,
                        right: 200,
                        bottom: 80,
                    },
                    clickable: true,
                    source: "ocr".into(),
                    confidence: Some(0.87),
                    ..Default::default()
                },
                UiNode {
                    id: 2,
                    cls: "Icon".into(),
                    desc: "UI icon (85%)".into(),
                    bounds: NodeBounds {
                        left: 300,
                        top: 20,
                        right: 380,
                        bottom: 100,
                    },
                    clickable: true,
                    source: "detector".into(),
                    confidence: Some(0.85),
                    ..Default::default()
                },
            ],
        );
        let text = format_observation(&st);
        assert!(text.contains("[1] OCR \"Play\""));
        assert!(text.contains("[ocr 0.87]"));
        assert!(text.contains("[2] Icon \"UI icon (85%)\""));
        assert!(text.contains("[detector 0.85]"));
    }

    #[test]
    fn format_diff_reports_changes_and_falls_back_for_large_changes() {
        let prev = screen(
            "com.app",
            vec![
                node(1, "android.widget.TextView", "Same 1", false),
                node(2, "android.widget.TextView", "Same 2", false),
                node(3, "android.widget.TextView", "Same 3", false),
                node(4, "android.widget.TextView", "Same 4", false),
                node(5, "android.widget.TextView", "Gone", false),
                node(6, "android.widget.TextView", "Old", false),
            ],
        );
        let curr = screen(
            "com.app",
            vec![
                node(1, "android.widget.TextView", "Same 1", false),
                node(2, "android.widget.TextView", "Same 2", false),
                node(3, "android.widget.TextView", "Same 3", false),
                node(4, "android.widget.TextView", "Same 4", false),
                node(6, "android.widget.TextView", "New", false),
                node(7, "android.widget.TextView", "Added", false),
            ],
        );
        let diff = format_diff(&prev, &curr);
        assert!(diff.starts_with("Screen diff: package=com.app"), "{diff}");
        assert!(diff.contains("added=1 removed=1 changed=1 unchanged=4"));
        assert!(diff.contains("+ [7] TextView \"Added\""));
        assert!(diff.contains("- [5] TextView \"Gone\""));
        assert!(diff.contains("~ [6] TextView \"New\""));
        assert!(!diff.contains("[1] TextView"));

        let prev_many = screen(
            "com.app",
            (1..=5)
                .map(|id| node(id, "android.widget.TextView", &format!("Old {id}"), false))
                .collect(),
        );
        let curr_many = screen(
            "com.app",
            (1..=5)
                .map(|id| node(id, "android.widget.TextView", &format!("New {id}"), false))
                .collect(),
        );
        let full = format_diff(&prev_many, &curr_many);
        assert_eq!(full, format_observation(&curr_many));
    }

    #[test]
    fn prune_keeps_recent_history_and_summarizes_older_steps() {
        let mut messages = vec![
            json!({ "role": "system", "content": SYSTEM_PROMPT }),
            json!({ "role": "user", "content": "Task goal:\nOpen app" }),
        ];
        for step in 1..=7 {
            messages.push(json!({
                "role": "user",
                "content": format!("Step {step} UI state:\nCurrent screen: package=com.app visibleNodes=1")
            }));
            messages.push(json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": format!("call_{step}"),
                    "type": "function",
                    "function": {
                        "name": "run_code",
                        "arguments": json!({ "code": format!("log({step})") }).to_string()
                    }
                }]
            }));
            messages.push(json!({
                "role": "tool",
                "tool_call_id": format!("call_{step}"),
                "content": json!({ "ok": true, "error": null, "actions": 1 }).to_string()
            }));
        }
        prune_agent_messages(
            &mut messages,
            HistoryConfig {
                keep_observations: 2,
                keep_exchanges: 4,
            },
        );
        assert_eq!(messages[0]["role"], "system");
        assert!(messages[0]["content"].as_str().unwrap().starts_with("You control an Android phone"));
        assert_eq!(messages[1]["content"], "Task goal:\nOpen app");
        assert!(messages[2]["content"]
            .as_str()
            .unwrap()
            .starts_with("Earlier steps:"));
        assert!(messages[2]["content"]
            .as_str()
            .unwrap()
            .contains("run_code(log(1)) -> ok, actions=1"));
        let placeholders = messages
            .iter()
            .filter(|m| message_text(m) == "[older screen omitted]")
            .count();
        assert_eq!(placeholders, 2);
        let text = serde_json::to_string(&messages).unwrap();
        assert!(text.contains("Step 7 UI state"));
        assert!(!text.contains("Step 1 UI state"));
        let kept_assistants = messages
            .iter()
            .filter(|m| m["role"] == "assistant")
            .count();
        let kept_tools = messages.iter().filter(|m| m["role"] == "tool").count();
        assert_eq!(kept_assistants, 4);
        assert_eq!(kept_tools, 4);

        let mut custom = vec![
            json!({ "role": "system", "content": SYSTEM_PROMPT }),
            json!({ "role": "user", "content": "Task goal:\nx" }),
        ];
        for step in 1..=5 {
            custom.push(json!({
                "role": "user",
                "content": format!("Step {step} UI state:\nbody")
            }));
            custom.push(json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": format!("call_{step}"),
                    "type": "function",
                    "function": { "name": "run_code", "arguments": "{\"code\":\"log(1)\"}" }
                }]
            }));
            custom.push(json!({
                "role": "tool",
                "tool_call_id": format!("call_{step}"),
                "content": json!({ "ok": true }).to_string()
            }));
        }
        prune_agent_messages(
            &mut custom,
            HistoryConfig {
                keep_observations: 1,
                keep_exchanges: 2,
            },
        );
        assert_eq!(
            custom.iter().filter(|m| m["role"] == "assistant").count(),
            2
        );
        assert_eq!(
            custom
                .iter()
                .filter(|m| message_text(m) == "[older screen omitted]")
                .count(),
            1
        );
        assert!(message_text(&custom[2]).lines().count() >= 4);
    }

    #[test]
    fn ten_turn_task_keeps_prompt_estimate_flat() {
        let states: Vec<ScreenState> = (0..10)
            .map(|step| {
                let mut st = screen(
                    "com.app",
                    (1..=8)
                        .map(|id| {
                            node(
                                id,
                                "android.widget.TextView",
                                &format!("Row {id}"),
                                id == 1,
                            )
                        })
                        .collect(),
                );
                st.nodes[0].label = format!("Row {step}");
                st
            })
            .collect();
        let mut backend = FakeBackend::new(states);
        let mut replies = Vec::new();
        for step in 0..9 {
            replies.push(tool_reply(
                "run_code",
                json!({ "code": format!("log({step});") }),
                100,
                20,
            ));
        }
        replies.push(tool_reply(
            "complete",
            json!({ "success": true, "message": "done" }),
            100,
            20,
        ));
        let mut llm = FakeLlm::new(replies);
        let mut task = create_task_record("ten turns".into(), "emu".into(), "m".into(), false, 20);
        run_agent(&mut task, &mut backend, &mut llm, None);
        assert_eq!(task.status, "completed");
        assert_eq!(task.steps, 10);
        assert_eq!(llm.requests.len(), 10);
        let estimates: Vec<u64> = task
            .timing
            .steps
            .iter()
            .map(|step| step.est_prompt_tokens)
            .collect();
        assert!(estimates[0] > 0);
        assert!(
            estimates[9] <= estimates[4] + 180,
            "prompt estimate kept growing: {:?}",
            estimates
        );
        assert!(
            estimates[9] < estimates[0] * 2,
            "prompt estimate doubled: {:?}",
            estimates
        );
        let first_system = llm.requests[0]["messages"][0]["content"].as_str().unwrap();
        let last_system = llm.requests[9]["messages"][0]["content"].as_str().unwrap();
        assert_eq!(first_system, last_system);
        let last_messages = llm.requests[9]["messages"].as_array().unwrap();
        assert!(last_messages.iter().any(|m| message_text(m).starts_with("Earlier steps:")));
        assert!(last_messages.iter().any(|m| {
            m["role"] == "tool" && message_text(m).contains("Screen diff:")
        }));
        assert!(last_messages.len() < 25);
    }

    #[test]
    fn converts_tools_to_bridge_actions_without_fuzzy_matching() {
        let st = screen(
            "com.app",
            vec![
                node(1, "android.widget.Button", "Login", true),
                node(2, "android.widget.EditText", "Email", false),
            ],
        );
        match tool_call_to_outcome("click", &json!({ "index": 1 }), &st).unwrap() {
            ToolOutcome::Action(a) => {
                assert_eq!(a["type"], "click");
                assert_eq!(a["selector"], "#1");
            }
            _ => panic!("expected action"),
        }
        // Missing index is rejected, never fuzzy-matched by label.
        let err = tool_call_to_outcome("click", &json!({ "index": 99 }), &st)
            .err()
            .unwrap();
        assert!(err.contains("Index 99"));
        match tool_call_to_outcome("fill", &json!({ "index": 2, "text": "a=b" }), &st).unwrap() {
            ToolOutcome::Action(a) => {
                assert_eq!(a["type"], "fill");
                assert_eq!(a["selector"], "#2");
                assert_eq!(a["text"], "a=b");
            }
            _ => panic!("expected action"),
        }
        match tool_call_to_outcome("press_key", &json!({ "key": "enter" }), &st).unwrap() {
            ToolOutcome::Action(a) => assert_eq!(a["type"], "press_enter"),
            _ => panic!("expected action"),
        }
        match tool_call_to_outcome("swipe", &json!({ "direction": "up" }), &st).unwrap() {
            ToolOutcome::Action(a) => {
                assert_eq!(a["type"], "scroll");
                assert_eq!(a["direction"], "up");
            }
            _ => panic!("expected action"),
        }
        // Explicit coordinates win even when the model also sent a direction.
        match tool_call_to_outcome(
            "swipe",
            &json!({ "direction": "up", "x1": 100, "y1": 2000, "x2": 100, "y2": 800, "durationMs": 500 }),
            &st,
        )
        .unwrap()
        {
            ToolOutcome::Action(a) => {
                assert_eq!(a["type"], "drag");
                assert_eq!(a["path"], "100,2000;100,800");
                assert_eq!(a["durationMs"], 500);
            }
            _ => panic!("expected action"),
        }
        match tool_call_to_outcome("complete", &json!({ "success": true, "message": "Done" }), &st)
            .unwrap()
        {
            ToolOutcome::Complete { success, message } => {
                assert!(success);
                assert_eq!(message, "Done");
            }
            _ => panic!("expected complete"),
        }
        assert!(tool_call_to_outcome("click", &json!({ "index": "bad" }), &st).is_err());
        assert!(tool_call_to_outcome("unknown", &json!({}), &st).is_err());
    }

    #[test]
    fn code_mode_runs_multiple_actions_and_completes_in_one_model_call() {
        let initial = screen(
            "com.android.settings",
            vec![
                node(1, "android.widget.TextView", "Settings", true),
                node(2, "android.widget.TextView", "Search settings", true),
            ],
        );
        let next = screen(
            "com.android.settings",
            vec![
                node(1, "android.widget.EditText", "Email", false),
                node(2, "android.widget.EditText", "Password", false),
            ],
        );
        let mut backend = FakeBackend::new(vec![initial, next]);
        let code = r#"
            let idx = find("search");
            if (idx >= 0) { click(idx); }
            let nodes = ui().nodes;
            for (let i = 0; i < nodes.length; i++) {
                if (contains(nodes[i].label, "pass")) {
                    fill(nodes[i].index, "secret");
                }
            }
            complete(true, "done " + nodes.length);
        "#;
        let mut llm = FakeLlm::new(vec![tool_reply("run_code", json!({ "code": code }), 100, 50)]);
        let mut task = create_task_record(
            "Fill the form".into(),
            "emu".into(),
            "mock-model".into(),
            false,
            5,
        );
        run_agent(&mut task, &mut backend, &mut llm, None);

        assert_eq!(task.status, "completed");
        assert_eq!(task.succeeded, Some(true));
        assert_eq!(task.message, "done 2");
        assert_eq!(task.steps, 1, "one model turn");
        assert_eq!(task.actions, 2, "two device actions executed in code");
        assert_eq!(task.usage.requests, 1);
        assert_eq!(task.usage.total_tokens, 150);
        assert_eq!(backend.actions.len(), 2);
        assert_eq!(backend.actions[0]["type"], "click");
        assert_eq!(backend.actions[0]["selector"], "btn:Search settings");
        assert_eq!(backend.actions[1]["type"], "fill");
        assert_eq!(backend.actions[1]["selector"], "edit:Password");
        assert_eq!(backend.actions[1]["text"], "secret");
        assert!(task.events.iter().any(|e| e.kind == "code_result"));
        assert_eq!(
            task.events
                .iter()
                .filter(|e| e.kind == "code_action")
                .count(),
            2
        );
        assert!(task.events.iter().any(|e| e.kind == "complete"));
        // Only one model call was made; the tool schema is Code Mode only.
        assert!(llm.requests[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "run_code"));
        assert!(!llm.requests[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "click"));

    }

    #[test]
    fn code_mode_error_is_returned_to_model_for_retry() {
        let st = screen(
            "com.app",
            vec![node(1, "android.widget.Button", "Go", true)],
        );
        let mut backend = FakeBackend::new(vec![st]);
        let mut llm = FakeLlm::new(vec![
            tool_reply("run_code", json!({ "code": "let x = ;" }), 20, 5),
            tool_reply(
                "run_code",
                json!({ "code": "click(1); complete(true, \"retried\");" }),
                25,
                5,
            ),
        ]);
        let mut task = create_task_record("x".into(), "emu".into(), "m".into(), false, 5);
        run_agent(&mut task, &mut backend, &mut llm, None);
        assert_eq!(task.status, "completed");
        assert_eq!(task.message, "retried");
        assert_eq!(task.steps, 2);
        assert_eq!(task.actions, 1);
        assert_eq!(backend.actions.len(), 1);
        let messages = llm.requests[1]["messages"].as_array().unwrap();
        let tool_msg = messages
            .iter()
            .find(|m| m["role"] == "tool")
            .expect("script error tool result");
        assert!(tool_msg["content"].as_str().unwrap().contains("Syntax error"));
    }

    #[test]
    fn parses_openai_tool_call_usage_and_args_errors() {
        let resp = tool_reply("click", json!({ "index": 4 }), 123, 45);
        let reply = parse_model_reply(&resp).unwrap();
        assert_eq!(reply.tool_name, "click");
        assert_eq!(reply.tool_args["index"], 4);
        assert!(reply.args_error.is_none());
        assert_eq!(reply.usage.prompt_tokens, 123);
        assert_eq!(reply.usage.completion_tokens, 45);
        assert_eq!(reply.usage.total_tokens, 168);
        assert_eq!(reply.usage.requests, 1);
        assert!(reply.thought.contains("thinking about click"));

        let mut bad = tool_reply("click", json!({}), 0, 0);
        bad["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] =
            json!("{not-json");
        let reply = parse_model_reply(&bad).unwrap();
        assert!(reply.args_error.as_deref().unwrap().contains("Invalid tool arguments"));
        assert!(parse_model_reply(&json!({ "choices": [{ "message": { "content": "hi" } }] })).is_err());
    }

    #[test]
    fn runs_observe_model_act_loop_and_persists_trajectory() {
        let st = screen(
            "com.android.settings",
            vec![node(2, "android.widget.TextView", "Settings", true)],
        );
        let mut backend = FakeBackend::new(vec![st]);
        let mut llm = FakeLlm::new(vec![
            tool_reply("click", json!({ "index": 2 }), 100, 20),
            tool_reply("complete", json!({ "success": true, "message": "Opened Settings" }), 150, 10),
        ]);
        let mut task = create_task_record(
            "Open Settings".into(),
            "emu".into(),
            "mock-model".into(),
            false,
            5,
        );
        let dir = env::temp_dir().join(format!("octodroid_agent_test_{}", task.id));
        let _ = fs::remove_dir_all(&dir);
        run_agent(&mut task, &mut backend, &mut llm, Some(&dir));

        assert_eq!(task.status, "completed");
        assert_eq!(task.succeeded, Some(true));
        assert_eq!(task.message, "Opened Settings");
        assert_eq!(task.steps, 2);
        assert_eq!(task.usage.requests, 2);
        assert_eq!(task.usage.prompt_tokens, 250);
        assert_eq!(task.usage.completion_tokens, 30);
        assert_eq!(task.usage.total_tokens, 280);
        assert_eq!(backend.actions.len(), 1);
        assert_eq!(backend.actions[0]["type"], "click");
        assert_eq!(backend.actions[0]["selector"], "#2");
        assert_eq!(llm.requests.len(), 2);
        // The second request carries the tool result and the fresh observation.
        let messages = llm.requests[1]["messages"].as_array().unwrap();
        assert!(messages.iter().any(|m| m["role"] == "tool"));
        assert!(messages
            .iter()
            .any(|m| m["content"].as_str().unwrap_or("").contains("Step 2 UI state")));

        let loaded = load_task_at(&dir, &task.id).unwrap();
        assert_eq!(loaded.status, "completed");
        assert!(loaded.events.iter().any(|e| e.kind == "model_response"));
        assert!(loaded.events.iter().any(|e| e.kind == "tool_result"));
        assert!(loaded.events.iter().any(|e| e.kind == "complete"));
        assert!(list_tasks_at(&dir).unwrap().iter().any(|t| t.id == task.id));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn handles_invalid_index_as_tool_error_then_retries_and_max_steps() {
        let st = screen(
            "com.app",
            vec![node(1, "android.widget.Button", "Save", true)],
        );
        let mut backend = FakeBackend::new(vec![st]);
        let mut llm = FakeLlm::new(vec![
            tool_reply("click", json!({ "index": 99 }), 10, 5),
            tool_reply("click", json!({ "index": 1 }), 10, 5),
            tool_reply("complete", json!({ "success": true, "message": "ok" }), 10, 5),
        ]);
        let mut task = create_task_record("x".into(), "emu".into(), "m".into(), false, 2);
        run_agent(&mut task, &mut backend, &mut llm, None);
        assert_eq!(task.status, "failed");
        assert!(task.message.contains("Maximum steps reached"));
        // The invalid index was rejected as a tool error; only the valid click ran.
        assert_eq!(backend.actions.len(), 1);
        assert_eq!(backend.actions[0]["selector"], "#1");
        let tool_events: Vec<_> = task
            .events
            .iter()
            .filter(|e| e.kind == "tool_result")
            .collect();
        assert_eq!(tool_events.len(), 2);
        assert_eq!(tool_events[0].data["result"]["ok"], false);
        assert!(task.error.as_deref().unwrap().contains("Maximum steps"));
    }

    #[test]
    fn cancels_running_task_from_marker_file() {
        let st = screen("com.app", vec![node(1, "android.widget.Button", "Go", true)]);
        let mut backend = FakeBackend::new(vec![st]);
        let mut llm = FakeLlm::new(vec![tool_reply("click", json!({ "index": 1 }), 1, 1)]);
        let mut task = create_task_record("x".into(), "emu".into(), "m".into(), false, 5);
        let dir = env::temp_dir().join(format!("octodroid_agent_cancel_{}", task.id));
        let _ = fs::remove_dir_all(&dir);
        create_task_record("x".into(), "emu".into(), "m".into(), false, 1); // keep counter moving
        let _ = fs::create_dir_all(&dir);
        let _ = fs::write(dir.join(format!("{}.cancel", task.id)), b"1");
        run_agent(&mut task, &mut backend, &mut llm, Some(&dir));
        assert_eq!(task.status, "cancelled");
        assert_eq!(task.succeeded, Some(false));
        assert!(llm.requests.is_empty());
        assert!(backend.actions.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn openai_client_posts_chat_completions_to_configured_endpoint() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        req.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&req);
                        if let Some(header_end) = text.find("\r\n\r\n") {
                            let len = text[..header_end]
                                .lines()
                                .find_map(|l| {
                                    let lower = l.to_lowercase();
                                    lower
                                        .strip_prefix("content-length:")
                                        .and_then(|v| v.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if req.len() >= header_end + 4 + len {
                                break;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            let request_text = String::from_utf8_lossy(&req).to_string();
            let body = tool_reply("complete", json!({"success": true, "message": "ok"}), 12, 3)
                .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.flush().unwrap();
            request_text
        });

        let cfg = LlmConfig {
            base_url: format!("http://{addr}/v1"),
            api_key: "test-key".into(),
            model: "mock-model".into(),
        };
        assert_eq!(cfg.endpoint(), format!("http://{addr}/v1/chat/completions"));
        let mut llm = OpenAiLlm::new(cfg);
        let resp = llm
            .chat(&json!({"model": "mock-model", "messages": []}))
            .unwrap();
        let reply = parse_model_reply(&resp).unwrap();
        assert_eq!(reply.tool_name, "complete");
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /v1/chat/completions "));
        assert!(request.to_lowercase().contains("authorization: bearer test-key"));
    }

    #[test]
    fn task_status_separates_llm_wait_from_device_time() {
        let mut task = create_task_record("g".into(), "emu".into(), "m".into(), false, 3);
        task.started_at_ms = Some(1_000);
        task.finished_at_ms = Some(4_000);
        task.llm_ms = 2_500;
        let status = task_status_json(&task);
        assert_eq!(status["wallMs"], 3000);
        assert_eq!(status["llmMs"], 2500);
        assert_eq!(status["deviceMs"], 500);
        task.llm_ms = 99_999;
        let clamped = task_status_json(&task);
        assert_eq!(clamped["llmMs"], 3000);
        assert_eq!(clamped["deviceMs"], 0);
    }

    #[test]
    fn act_timings_reads_response_and_outcome_timings() {
        let top = json!({ "ok": true, "settleMs": 120, "diffMs": 45, "outcomes": [] });
        assert_eq!(act_timings(&top), (120, 45));
        let outcomes = json!({
            "ok": true,
            "outcomes": [
                { "ok": true, "timings": { "settleMs": 100, "diffMs": 20 } },
                { "ok": true, "timings": { "settleMs": 50, "diffMs": 10 } }
            ]
        });
        assert_eq!(act_timings(&outcomes), (150, 30));
        let compact = json!({
            "ok": true,
            "outcomes": [{ "ok": true, "timings": { "resolveMs": 1, "dispatchMs": 2, "settleMs": 80, "diffMs": 5, "totalMs": 90 } }]
        });
        assert_eq!(act_timings(&compact), (80, 5));
        assert_eq!(act_timings(&json!({ "ok": true })), (0, 0));
    }

    struct BatchTimingBackend {
        state: ScreenState,
        batches: usize,
        pending: timing::BackendTiming,
    }

    impl AgentBackend for BatchTimingBackend {
        fn observe(&mut self) -> Result<ScreenState, String> {
            Ok(self.state.clone())
        }

        fn act(&mut self, _action: &Value) -> Result<Value, String> {
            self.pending.actions += 1;
            self.pending.act_requests += 1;
            Ok(json!({ "ok": true, "error": null, "diffText": "" }))
        }

        fn act_batch(&mut self, actions: &[Value], _fast_batch: bool) -> Result<Value, String> {
            self.batches += 1;
            self.pending.act_requests += 1;
            self.pending.actions += actions.len() as u32;
            let mut outcomes = Vec::new();
            for _ in actions {
                outcomes.push(json!({ "ok": true, "error": null, "diffText": "" }));
            }
            Ok(json!({
                "ok": true,
                "error": null,
                "outcomes": outcomes,
                "failedIndex": null,
                "diffText": "",
            }))
        }

        fn take_timing(&mut self) -> timing::BackendTiming {
            std::mem::take(&mut self.pending)
        }
    }

    #[test]
    fn batch_task_records_one_act_request_in_timing() {
        let st = screen(
            "com.app",
            vec![node(1, "android.widget.Button", "Go", true)],
        );
        let mut backend = BatchTimingBackend {
            state: st,
            batches: 0,
            pending: timing::BackendTiming::default(),
        };
        let code = "tap(1, 1); tap(2, 2); tap(3, 3); tap(4, 4); tap(5, 5); tap(6, 6); tap(7, 7); tap(8, 8); tap(9, 9); tap(10, 10); complete(true, \"done\");";
        let mut llm = FakeLlm::new(vec![tool_reply("run_code", json!({ "code": code }), 10, 5)]);
        let mut task = create_task_record("batch".into(), "emu".into(), "m".into(), false, 3);
        run_agent_with_options(
            &mut task,
            &mut backend,
            &mut llm,
            None,
            None,
            RunConfig {
                show_timing: true,
                batch: true,
                ..RunConfig::default()
            },
        );
        assert_eq!(task.status, "completed");
        assert_eq!(backend.batches, 1);
        assert_eq!(task.timing.steps.len(), 1);
        assert_eq!(task.timing.steps[0].actions, 10);
        assert_eq!(task.timing.steps[0].act_requests, 1);
        assert_eq!(task.timing.summary.act_requests.sum, 1);
    }

    struct StreamFakeLlm {
        calls: VecDeque<Vec<String>>,
        delivered: Vec<usize>,
    }

    impl LlmClient for StreamFakeLlm {
        fn chat(&mut self, _body: &Value) -> Result<Value, String> {
            Err("chat() should not be called in stream mode".to_string())
        }

        fn chat_stream(
            &mut self,
            _body: &Value,
            on_code: &mut dyn FnMut(&str) -> bool,
        ) -> Result<ModelReply, String> {
            let chunks = self.calls.pop_front().unwrap_or_default();
            let mut delivered = String::new();
            let mut count = 0usize;
            let mut stopped = false;
            for chunk in chunks {
                delivered.push_str(&chunk);
                count += 1;
                if !on_code(&chunk) {
                    stopped = true;
                    break;
                }
            }
            self.delivered.push(count);
            let (tool_name, tool_args) = if delivered.is_empty() {
                ("complete".to_string(), json!({ "success": true, "message": "done" }))
            } else {
                ("run_code".to_string(), json!({ "code": delivered }))
            };
            let id = "call_stream".to_string();
            let assistant_message = json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": tool_name,
                        "arguments": tool_args.to_string(),
                    }
                }]
            });
            Ok(ModelReply {
                thought: String::new(),
                tool_name,
                tool_args,
                args_error: None,
                tool_call_id: id,
                assistant_message,
                usage: TaskUsage {
                    requests: 1,
                    prompt_tokens: 10,
                    completion_tokens: 5,
                    total_tokens: 15,
                },
                stream_stopped: stopped,
            })
        }
    }

    #[test]
    fn stream_mode_stops_on_safe_statement_error_and_sends_partial_code() {
        let st = screen(
            "com.app",
            vec![node(1, "android.widget.Button", "Go", true)],
        );
        let mut backend = FakeBackend::new(vec![st]);
        let mut llm = StreamFakeLlm {
            calls: VecDeque::from(vec![
                vec![
                    "let x = unknown; ".to_string(),
                    "click(1); ".to_string(),
                    "complete(true, \"done\");".to_string(),
                ],
                Vec::new(),
            ]),
            delivered: Vec::new(),
        };
        let mut task = create_task_record("stream".into(), "emu".into(), "m".into(), false, 5);
        run_agent_with_options(
            &mut task,
            &mut backend,
            &mut llm,
            None,
            None,
            RunConfig::default(),
        );
        assert_eq!(task.status, "completed");
        assert_eq!(task.steps, 2);
        assert_eq!(llm.delivered[0], 1, "stream should stop after first chunk");
        assert_eq!(backend.actions.len(), 0, "buffered click must not run");
        let events = task
            .events
            .iter()
            .filter(|e| e.kind == "code_result")
            .collect::<Vec<_>>();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data["streamStopped"], true);
        assert!(events[0].data["error"]
            .as_str()
            .unwrap_or("")
            .contains("Unknown variable"));
        assert!(events[0].data["partialCode"]
            .as_str()
            .unwrap_or("")
            .contains("let x = unknown;"));
    }

    #[test]
    fn stream_mode_runs_safe_prefix_and_then_buffered_actions_in_order() {
        let initial = screen(
            "com.app",
            vec![node(1, "android.widget.Button", "Go", true)],
        );
        let mut backend = FakeBackend::new(vec![initial]);
        let mut llm = StreamFakeLlm {
            calls: VecDeque::from(vec![vec![
                "let idx = find(\"go\"); ".to_string(),
                "click(idx); ".to_string(),
                "complete(true, \"done\");".to_string(),
            ]]),
            delivered: Vec::new(),
        };
        let mut task = create_task_record("stream".into(), "emu".into(), "m".into(), false, 5);
        run_agent_with_options(
            &mut task,
            &mut backend,
            &mut llm,
            None,
            None,
            RunConfig::default(),
        );
        assert_eq!(task.status, "completed");
        assert_eq!(task.actions, 1);
        assert_eq!(backend.actions.len(), 1);
        assert_eq!(backend.actions[0]["selector"], "btn:Go");
        assert_eq!(llm.delivered[0], 3);
    }

    #[test]
    fn openai_client_streams_sse_tool_call_arguments() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let lines = [
                json!({"choices":[{"delta":{"content":"hi"}}]}).to_string(),
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"run_code","arguments":"{\"code\":\"let x = 1;\\n"}}]}}]}).to_string(),
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"log(x);\"}"}}]}}]}).to_string(),
                json!({"usage":{"prompt_tokens":11,"completion_tokens":7}}).to_string(),
            ];
            let mut response = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
            for line in lines {
                response.push_str("data: ");
                response.push_str(&line);
                response.push_str("\n\n");
            }
            response.push_str("data: [DONE]\n\n");
            let _ = stream.write_all(response.as_bytes());
        });
        let cfg = LlmConfig {
            base_url: format!("http://{addr}"),
            api_key: "test".into(),
            model: "m".into(),
        };
        let mut client = OpenAiLlm::new(cfg);
        let mut deltas = String::new();
        let mut collect = |chunk: &str| -> bool {
            deltas.push_str(chunk);
            true
        };
        let reply = client
            .chat_stream(&json!({"model":"m","messages":[]}), &mut collect)
            .unwrap();
        server.join().unwrap();
        assert_eq!(reply.tool_name, "run_code");
        assert_eq!(reply.tool_call_id, "call_1");
        assert_eq!(reply.tool_args["code"], "let x = 1;\nlog(x);");
        assert_eq!(deltas, "let x = 1;\nlog(x);");
        assert_eq!(reply.usage.prompt_tokens, 11);
        assert_eq!(reply.usage.completion_tokens, 7);
        assert!(!reply.stream_stopped);
    }

    #[test]
    fn openai_client_stream_early_stop_returns_partial_code() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let first = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_2","type":"function","function":{"name":"run_code","arguments":"{\"code\":\"let x = unknown; "}}]}}]}).to_string();
            let second = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"click(1);\"}"}}]}}]}).to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {first}\n\ndata: {second}\n\ndata: [DONE]\n\n"
            );
            let _ = stream.write_all(response.as_bytes());
        });
        let cfg = LlmConfig {
            base_url: format!("http://{addr}"),
            api_key: "test".into(),
            model: "m".into(),
        };
        let mut client = OpenAiLlm::new(cfg);
        let mut received = Vec::new();
        let mut stop = |chunk: &str| -> bool {
            received.push(chunk.to_string());
            false
        };
        let reply = client
            .chat_stream(&json!({"model":"m","messages":[]}), &mut stop)
            .unwrap();
        server.join().unwrap();
        assert!(reply.stream_stopped);
        assert_eq!(received, vec!["let x = unknown; ".to_string()]);
        assert_eq!(reply.tool_args["code"], "let x = unknown; ");
    }

    #[test]
    fn failing_code_block_returns_statement_error_and_screen() {
        let initial = screen(
            "com.app",
            vec![node(1, "android.widget.Button", "Start", true)],
        );
        let after = screen(
            "com.app",
            vec![
                node(1, "android.widget.Button", "Start", true),
                node(2, "android.widget.TextView", "Ready", false),
            ],
        );
        let mut backend = FakeBackend::new(vec![initial, after]);
        let mut llm = FakeLlm::new(vec![
            tool_reply(
                "run_code",
                json!({ "code": "click(1); let x = unknown;" }),
                100,
                20,
            ),
            tool_reply(
                "complete",
                json!({ "success": true, "message": "recovered" }),
                100,
                20,
            ),
        ]);
        let mut task = create_task_record("bad block".into(), "emu".into(), "m".into(), false, 5);
        run_agent(&mut task, &mut backend, &mut llm, None);
        assert_eq!(task.status, "completed");
        assert_eq!(task.steps, 2);
        assert_eq!(task.actions, 1);
        let messages = llm.requests[1]["messages"].as_array().unwrap();
        let tool = messages
            .iter()
            .find(|m| m["role"] == "tool")
            .expect("tool result");
        let content: Value = serde_json::from_str(tool["content"].as_str().unwrap()).unwrap();
        assert_eq!(content["ok"], false);
        assert!(content["error"].as_str().unwrap().contains("Unknown variable"));
        assert!(content["failedStatement"]
            .as_str()
            .unwrap()
            .contains("let x = unknown"));
        let screen = content["screen"].as_str().unwrap();
        assert!(screen.contains("Screen diff: package=com.app"));
        assert!(screen.contains("Ready"));
    }

    #[test]
    fn block_limits_are_configurable_through_run_config() {
        let st = screen(
            "com.app",
            vec![node(1, "android.widget.Button", "Go", true)],
        );
        let mut backend = FakeBackend::new(vec![st]);
        let mut llm = FakeLlm::new(vec![
            tool_reply(
                "run_code",
                json!({ "code": "click(1); click(1); complete(true, \"done\");" }),
                100,
                20,
            ),
            tool_reply(
                "complete",
                json!({ "success": true, "message": "done" }),
                100,
                20,
            ),
        ]);
        let mut task = create_task_record("limits".into(), "emu".into(), "m".into(), false, 5);
        run_agent_with_options(
            &mut task,
            &mut backend,
            &mut llm,
            None,
            None,
            RunConfig {
                block_actions: 1,
                ..RunConfig::default()
            },
        );
        let messages = llm.requests[1]["messages"].as_array().unwrap();
        let tool = messages
            .iter()
            .find(|m| m["role"] == "tool")
            .expect("tool result");
        let content: Value = serde_json::from_str(tool["content"].as_str().unwrap()).unwrap();
        assert!(content["error"]
            .as_str()
            .unwrap()
            .contains("Action limit reached (1)"));
        assert!(content["failedStatement"]
            .as_str()
            .unwrap()
            .contains("click(1)"));
    }

    #[test]
    fn records_step_timing_in_task_json() {
        let st = screen(
            "com.app",
            vec![node(1, "android.widget.Button", "Go", true)],
        );
        let mut backend = FakeBackend::new(vec![st]);
        let mut llm = FakeLlm::new(vec![
            tool_reply("run_code", json!({ "code": "click(1); complete(true, \"done\");" }), 100, 20),
        ]);
        let mut task = create_task_record("x".into(), "emu".into(), "m".into(), false, 3);
        run_agent(&mut task, &mut backend, &mut llm, None);
        assert_eq!(task.timing.steps.len(), 1);
        let step = &task.timing.steps[0];
        assert_eq!(step.step, 1);
        assert_eq!(step.tokens_in, 100);
        assert_eq!(step.tokens_out, 20);
        assert_eq!(task.timing.summary.steps, 1);
        assert_eq!(task.timing.summary.tokens_in.sum, 100);
        let saved = task_summary_json(&task);
        assert_eq!(saved["timing"]["steps"][0]["tokensIn"], 100);
    }

    #[test]
    fn task_commands_parse_and_report_store() {
        let mut task = create_task_record("g".into(), "emu".into(), "m".into(), false, 3);
        let dir = env::temp_dir().join(format!("octodroid_task_cmd_{}", task.id));
        let _ = fs::remove_dir_all(&dir);
        save_task_at(&dir, &task).unwrap();
        queue_task_message(&dir, &task.id, "speed up").unwrap();
        assert!(messages_file(&dir, &task.id).exists());
        task.status = "running".into();
        save_task_at(&dir, &task).unwrap();
        request_cancel(&dir, &task.id).unwrap();
        assert!(is_cancel_requested(Some(&dir), &task.id));
        task.status = "completed".into();
        save_task_at(&dir, &task).unwrap();
        assert!(request_cancel(&dir, &task.id).is_err());
        assert!(load_task_at(&dir, "../escape").is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
