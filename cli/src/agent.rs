// LLM-driven mobile agent loop, persisted task/trajectory store, and CLI commands.
//
// The agent observes a fresh indexed accessibility tree each step and asks an
// OpenAI-compatible chat model to pick one tool call (click/fill/tap/swipe/...).
// It deliberately does not rely on fuzzy selectors or spatial heuristics; exact
// node indices come from the latest observation.
use crate::codemode;
use crate::compile;
use crate::devices;
use crate::plan;
use crate::http::{http_request, http_request_raw};
use crate::ui::{self, ScreenState, UiNode};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static TASK_COUNTER: AtomicU64 = AtomicU64::new(1);

pub const DEFAULT_MAX_STEPS: u32 = 50;
pub const DEFAULT_OBSERVATION_NODE_CAP: usize = 60;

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
    pub skill: String,
    #[serde(default)]
    pub usage: TaskUsage,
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
        skill: String::new(),
        usage: TaskUsage::default(),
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
        "skill": task.skill,
        "usage": task.usage,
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
    fn act(&mut self, action: &Value) -> Result<Value, String>;
    fn screenshot(&mut self) -> Result<Vec<u8>, String> {
        Err("screenshots are not supported by this backend".to_string())
    }
    fn sleep_ms(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

pub struct LiveBackend {
    pub url: String,
    pub token: String,
}

impl AgentBackend for LiveBackend {
    fn observe(&mut self) -> Result<ScreenState, String> {
        let state = ui::fetch_state_opts(&self.url, &self.token, false)?;
        if state.nodes.is_empty() {
            if let Ok(tier2) = ui::fetch_state_opts(&self.url, &self.token, true) {
                if !tier2.nodes.is_empty() {
                    return Ok(tier2);
                }
            }
        }
        Ok(state)
    }

    fn act(&mut self, action: &Value) -> Result<Value, String> {
        let payload = json!({
            "actions": [action],
            "fastBatch": false,
            "verbose": false,
        })
        .to_string();
        let (status, body) =
            http_request(&self.url, &self.token, "POST", "/act", Some(&payload))?;
        if status >= 400 {
            return Err(format!(
                "HTTP {status}: {}",
                body.chars().take(300).collect::<String>()
            ));
        }
        let v: Value =
            serde_json::from_str(&body).map_err(|e| format!("Invalid /act response: {e}"))?;
        let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let mut error = v
            .get("error")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if error.is_none() {
            if let Some(outcomes) = v.get("outcomes").and_then(Value::as_array) {
                for outcome in outcomes {
                    if outcome.get("ok").and_then(Value::as_bool) == Some(false) {
                        error = outcome
                            .get("error")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        break;
                    }
                }
            }
        }
        let diff = v.get("diffText").and_then(Value::as_str).unwrap_or("");
        Ok(json!({
            "ok": ok,
            "error": error,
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

/// Compact fresh UI state for the LLM. Every line starts with the node index
/// that the model must pass back to click/fill.
pub fn format_observation(state: &ScreenState) -> String {
    format_observation_with_cap(state, DEFAULT_OBSERVATION_NODE_CAP)
}

pub fn format_observation_with_cap(state: &ScreenState, cap: usize) -> String {
    let mut out = format!(
        "Current screen: package={} size={}x{} visibleNodes={}\n",
        if state.package_name.is_empty() {
            "unknown"
        } else {
            &state.package_name
        },
        state.screen_width,
        state.screen_height,
        state.nodes.len()
    );
    let mut shown = 0usize;
    for node in &state.nodes {
        if shown >= cap {
            out.push_str(&format!(
                "... ({} more nodes not shown)\n",
                state.nodes.len().saturating_sub(shown)
            ));
            break;
        }
        let label = node.combined_label();
        let is_interactive = node.is_interactive();
        if label.trim().is_empty() && !is_interactive {
            continue;
        }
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
        let res = if node.res_id.is_empty() {
            String::new()
        } else {
            format!(" id={}", node.res_id)
        };
        out.push_str(&format!(
            "[{}] {} \"{}\"{}{}\n",
            node.id,
            node.short_class(),
            one_line(&label, 70).replace('"', "'"),
            res,
            if flags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", flags.join(","))
            }
        ));
        shown += 1;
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
            if matches!(node.cls.as_str(), "OCR" | "VisualBox" | "Template") {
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
    })
}

const SYSTEM_PROMPT: &str = "You control an Android phone through Octodroid.\n\
Work in CODE MODE: on each turn call run_code with a small JavaScript-like OctoScript program that performs as much of the task as possible in one batch using observations, loops and conditionals. Do not split obvious flows into one action per turn.\n\
\n\
Available builtins inside run_code:\n\
- ui() (or observe()) -> refreshes the screen and returns {package, width, height, count, nodes:[{index,label,desc,id,class,clickable,editable,scrollable,focused,checked,x,y}]}. Nodes include all snapshot nodes (up to 200) and each node's .index is its node index; always pass node.index to click/fill, not the loop counter.\n\
- find(text) -> first node index whose label/desc/id contains text (case-insensitive), or -1; prefer non-editable results so a search-box query doesn't match the input itself. find_all(text) -> array of indices. lower(s), upper(s), contains(a,b), len(x).\n\
- click(index) / long_click(index) / fill(index, text) -> bool (true on success). Actions update the screen; before the next index action, ui()/find()/actions automatically refresh the tree.\n\
- tap(x,y), tap_pct(x,y), drag(x1,y1,x2,y2,ms?), scroll(\"up\"|\"down\") (up reveals higher content, down reveals lower), swipe(same as scroll or drag), launch(app), open_url(url), press(\"back\"|\"home\"|\"recents\"|\"enter\"|\"hide_keyboard\") -> bool.\n\
- wait(ms), wait_for_text(text, timeoutMs?) -> bool, ask_human(reason) (blocks for on-phone Resume), log(value), complete(success, message).\n\
\n\
Language: let/const, =, +=, -=, ++, --, if/else, for (let i = 0; i < n; i++), while, break/continue, return, arrays, [] indexing, .length, property access, + - * / %, == != < <= > >= && || !, ternary ?:. String plus checks (e.g. i < nodes.length) work.\n\
Rules:\n\
- Use indices from the latest ui()/find() only; never invent an index. Use lower()/contains() or find() instead of guessing.\n\
- Popups/permission dialogs: choose the safe option; never confirm payments, purchases, sending messages, installs, or account changes without asking the user. Use ask_human when blocked or unsure.\n\
- Call complete(true, \"concise result\") as soon as the goal is achieved, or complete(false, \"reason\") if impossible. Check booleans when an action matters and break/return early if it fails.\n\
- Each run_code block allows a bounded number of device actions and observations; keep programs focused. A fresh UI observation is also sent at the start of every turn.\n\
- Keep log() output concise (short summaries/results), never dump every UI node unless strictly needed.";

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

fn is_observation_message(msg: &Value) -> bool {
    if msg.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    match msg.get("content") {
        Some(Value::String(s)) => s.starts_with("Step ") && s.contains("UI state:"),
        Some(Value::Array(parts)) => parts.iter().any(|p| {
            p.get("text")
                .and_then(Value::as_str)
                .map(|s| s.starts_with("Step ") && s.contains("UI state:"))
                .unwrap_or(false)
        }),
        _ => false,
    }
}

/// Keep the full task goal plus only the most recent UI observations/tool
/// exchanges so prompt tokens don't grow linearly with task length.
fn prune_agent_messages(messages: &mut Vec<Value>, keep_observations: usize) {
    let obs_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| is_observation_message(m))
        .map(|(i, _)| i)
        .collect();
    if obs_indices.len() <= keep_observations || messages.len() < 2 {
        return;
    }
    let start = obs_indices[obs_indices.len() - keep_observations];
    let mut pruned = Vec::with_capacity(messages.len() - start + 2);
    pruned.push(messages[0].clone());
    pruned.push(messages[1].clone());
    pruned.extend(messages[start..].iter().cloned());
    *messages = pruned;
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

/// Run the observe -> model -> act loop until completion, failure, cancellation,
/// or max steps.
pub fn run_agent(
    task: &mut TaskRecord,
    backend: &mut dyn AgentBackend,
    llm: &mut dyn LlmClient,
    store_dir: Option<&Path>,
) {
    run_agent_with_context(task, backend, llm, store_dir, None);
}

pub fn run_agent_with_context(
    task: &mut TaskRecord,
    backend: &mut dyn AgentBackend,
    llm: &mut dyn LlmClient,
    store_dir: Option<&Path>,
    context: Option<&str>,
) {
    task.status = "running".to_string();
    task.started_at_ms = Some(now_ms());
    task.succeeded = None;
    task.error = None;
    task.message.clear();
    task.steps = 0;
    task.actions = 0;
    task.llm_ms = 0;
    task.usage = TaskUsage::default();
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

        let state = match backend.observe() {
            Ok(s) => s,
            Err(e) => {
                mark_failed(task, format!("Observation failed: {e}"));
                task.finished_at_ms = Some(now_ms());
                push_event(task, "task_failed", json!({ "error": task.error }));
                break;
            }
        };
        let observation = format_observation(&state);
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
        messages.push(observation_message(task.steps + 1, &observation, vision_image));
        prune_agent_messages(&mut messages, 2);

        let body = json!({
            "model": task.model,
            "messages": messages,
            "tools": tools,
            "tool_choice": "auto",
            "temperature": 0,
        });
        let llm_started = Instant::now();
        let response_result = llm.chat(&body);
        let llm_elapsed_ms = llm_started.elapsed().as_millis() as u64;
        task.llm_ms = task.llm_ms.saturating_add(llm_elapsed_ms);
        let response = match response_result {
            Ok(r) => r,
            Err(e) => {
                mark_failed(task, format!("LLM request failed: {e}"));
                task.finished_at_ms = Some(now_ms());
                push_event(
                    task,
                    "task_failed",
                    json!({ "error": task.error, "llmMs": llm_elapsed_ms }),
                );
                break;
            }
        };
        let reply = match parse_model_reply(&response) {
            Ok(r) => r,
            Err(e) => {
                mark_failed(task, e);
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
                if let Some(dir) = store_dir {
                    let _ = save_task_at(dir, task);
                }
                continue;
            }
            let total_cap = task.max_steps.max(1).saturating_mul(15);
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
                if let Some(dir) = store_dir {
                    let _ = save_task_at(dir, task);
                }
                break;
            }
            let remaining = total_cap - task.actions;
            let exec_started = Instant::now();
            let outcome = codemode::execute_code(backend, &state, &code, remaining.min(20));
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
                    "logs": outcome.logs,
                    "actions": outcome.actions.len(),
                    "observations": outcome.observations,
                    "execMs": exec_ms,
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
                if let Some(dir) = store_dir {
                    let _ = save_task_at(dir, task);
                }
                break;
            }
            let result = json!({
                "ok": outcome.ok,
                "error": outcome.error,
                "logs": outcome.logs,
                "actions": outcome.actions.len(),
                "observations": outcome.observations,
            });
            messages.push(json!({
                "role": "tool",
                "tool_call_id": reply.tool_call_id,
                "content": truncate(&result.to_string(), 4000),
            }));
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
    if let Some(dir) = store_dir {
        let _ = save_task_at(dir, task);
    }
}

// ---------------------------------------------------------------------------
// Agent ↔ skill compilation + replay-first
// ---------------------------------------------------------------------------

fn normalize_task_text(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn fnv1a_hex(raw: &str) -> String {
    let mut hash: u32 = 2_166_136_261;
    for byte in raw.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    format!("{hash:08x}")
}

pub(crate) fn task_skill_name(goal: &str) -> String {
    let normalized = normalize_task_text(goal);
    let slug: String = normalized
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(32)
        .collect();
    let slug = if slug.is_empty() {
        "goal".to_string()
    } else {
        slug
    };
    format!("task-{}-{}", slug, &fnv1a_hex(&normalized)[..8])
}

fn skill_path_in(dir: &Path, name: &str, app: &str) -> PathBuf {
    let name_part = compile::sanitize_filename(name);
    let app = app.trim();
    if app.is_empty() {
        dir.join(format!("{name_part}.json"))
    } else {
        dir.join(format!(
            "{}__{}.json",
            compile::sanitize_filename(app),
            name_part
        ))
    }
}

/// Find a saved skill matching the normalized task text (or deterministic name).
pub(crate) fn find_skill_for_task_in(
    goal: &str,
    dir: &Path,
) -> Option<(PathBuf, compile::SkillFile)> {
    let normalized = normalize_task_text(goal);
    let expected_name = task_skill_name(goal);
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<(PathBuf, compile::SkillFile, u64)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(skill) = compile::load_skill(&path) else {
            continue;
        };
        let text_match = !skill.task_text.trim().is_empty()
            && normalize_task_text(&skill.task_text) == normalized;
        if !text_match && skill.name != expected_name {
            continue;
        }
        let newest = skill
            .versions
            .last()
            .map(|v| v.created_ms)
            .unwrap_or(skill.origin.created_ms);
        if best
            .as_ref()
            .map(|(_, _, ts)| newest >= *ts)
            .unwrap_or(true)
        {
            best = Some((path, skill, newest));
        }
    }
    best.map(|(p, s, _)| (p, s))
}

fn add_step_locator(
    step: &mut compile::CompiledStep,
    kind: &str,
    value: String,
    weight: u32,
) {
    let value = value.trim().to_string();
    if value.is_empty()
        || step
            .locators
            .iter()
            .any(|l| l.value.eq_ignore_ascii_case(&value))
    {
        return;
    }
    step.locators.push(compile::Locator {
        kind: kind.to_string(),
        value,
        weight,
    });
}

/// Compile a successful task trajectory into a replayable v2 skill.
/// The last 3 versions are kept, and a skill is keyed by environment + task text.
pub(crate) fn compile_skill_from_task_in(
    task: &TaskRecord,
    dir: &Path,
) -> Result<Option<(String, PathBuf, u32)>, String> {
    let mut actions: Vec<(String, Option<Value>)> = Vec::new();
    for event in &task.events {
        if event.kind != "code_action" {
            continue;
        }
        let ok = event
            .data
            .get("result")
            .and_then(|r| r.get("ok"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !ok {
            continue;
        }
        let Some(dsl) = event.data.get("dsl").and_then(Value::as_str) else {
            continue;
        };
        let dsl = dsl.trim();
        if dsl.is_empty() || plan::parse_statements(&[dsl.to_string()]).is_err() {
            continue;
        }
        actions.push((
            dsl.to_string(),
            event.data.get("target").cloned(),
        ));
    }
    if actions.is_empty() {
        return Ok(None);
    }

    let mut package_counts: BTreeMap<String, u32> = BTreeMap::new();
    let mut dims: Option<(u32, u32)> = None;
    for event in &task.events {
        if event.kind != "observation" {
            continue;
        }
        if let Some(pkg) = event.data.get("packageName").and_then(Value::as_str) {
            let pkg = pkg.trim();
            if !pkg.is_empty() && pkg != "com.octodroid.mobile" {
                *package_counts.entry(pkg.to_string()).or_default() += 1;
            }
        }
        if let (Some(w), Some(h)) = (
            event.data.get("screenWidth").and_then(Value::as_u64),
            event.data.get("screenHeight").and_then(Value::as_u64),
        ) {
            if w > 0 && h > 0 {
                dims = Some((w as u32, h as u32));
            }
        }
    }
    let app = package_counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
        .map(|(pkg, _)| pkg)
        .unwrap_or_default();
    let (screen_class, orientation) = match dims {
        Some((w, h)) => {
            let min_dim = w.min(h);
            let class = if min_dim <= 720 {
                "compact"
            } else if min_dim <= 1080 {
                "regular"
            } else {
                "large"
            };
            let orient = if w > h { "landscape" } else { "portrait" };
            (class.to_string(), orient.to_string())
        }
        None => (String::new(), String::new()),
    };

    let name = task_skill_name(&task.task);
    let statements: Vec<String> = actions.iter().map(|(dsl, _)| dsl.clone()).collect();
    let now = compile::now_ms();
    let mut compiled = compile::compile_skill(&name, &app, &statements, &[], None, None, now)?;
    if let Some(version) = compiled.versions.last_mut() {
        for (idx, (_, target)) in actions.iter().enumerate() {
            let Some(step) = version.steps.get_mut(idx) else {
                continue;
            };
            if step.id.is_empty() {
                step.id = format!("s{}", idx + 1);
            }
            let Some(target) = target else {
                continue;
            };
            step.target = Some(target.clone());
            let res_id = target
                .get("resId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if !res_id.is_empty() && !res_id.contains(['|', '=', '\n', '\r']) {
                add_step_locator(&mut *step, "res_id", format!("id:{res_id}"), 100);
            }
            let raw_label = target
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let raw_desc = target
                .get("desc")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let label = if raw_label.is_empty() {
                raw_desc
            } else {
                raw_label
            };
            if !label.is_empty() && !label.contains(['|', '=', '\n', '\r']) {
                let editable = target
                    .get("editable")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let clickable = target
                    .get("clickable")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let role = if editable {
                    "edit"
                } else if clickable {
                    "btn"
                } else {
                    "exact"
                };
                add_step_locator(&mut *step, "text", format!("{role}:{label}"), 60);
            }
            if let Some(index) = target.get("index").and_then(Value::as_u64) {
                add_step_locator(&mut *step, "index", format!("#{index}"), 10);
            }
            step.locators.sort_by(|a, b| {
                b.weight
                    .cmp(&a.weight)
                    .then_with(|| a.kind.cmp(&b.kind))
                    .then_with(|| a.value.cmp(&b.value))
            });
        }
    }
    compiled.environment = compile::SkillEnvironment {
        package: app.clone(),
        app_version: String::new(),
        locale: String::new(),
        screen_class,
        orientation,
        density_bucket: String::new(),
        android_major: 0,
    };
    compiled.task_text = task.task.clone();
    compiled.origin = compile::SkillOrigin {
        kind: "agent".to_string(),
        task_id: task.id.clone(),
        source_file: String::new(),
        created_ms: now,
    };

    let path = skill_path_in(dir, &name, &app);
    let version = if path.is_file() {
        let mut existing = compile::load_skill(&path)?;
        let active = compiled.active_version(None)?;
        let steps = active.steps.clone();
        let assertions = active.assertions.clone();
        existing.task_text = compiled.task_text.clone();
        existing.environment = compiled.environment.clone();
        existing.origin = compiled.origin.clone();
        let version = existing.add_version_with_assertions(steps, assertions, "agent", now);
        compile::save_skill(&path, &existing)?;
        version
    } else {
        compile::save_skill(&path, &compiled)?;
        compiled.active_version(None)?.version
    };
    Ok(Some((name, path, version)))
}

// ---------------------------------------------------------------------------
// CLI commands
// ---------------------------------------------------------------------------

const TASK_USAGE: &str = "Usage: octodroid task [--model <name>] [--llm-url <url>] [--max-steps N] [--vision] [--no-replay] [--replay-only] [--no-compile] <goal...>";
const TASKS_USAGE: &str = "Usage: octodroid tasks [list | show <id> | trajectory <id> | stop <id> | send <id> <message...>]";

pub fn cmd_task(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    let mut model_override: Option<String> = None;
    let mut url_override: Option<String> = None;
    let mut max_steps = DEFAULT_MAX_STEPS;
    let mut vision = false;
    let mut no_replay = false;
    let mut replay_only = false;
    let mut no_compile = false;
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
            "--no-replay" => no_replay = true,
            "--replay-only" => replay_only = true,
            "--no-compile" => no_compile = true,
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
    let skills_dir = compile::skills_dir();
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

    let mut replay_context: Option<String> = None;
    if !no_replay {
        if let Some((path, mut skill)) = find_skill_for_task_in(&goal, &skills_dir) {
            let skill_name = skill.name.clone();
            task.status = "running".to_string();
            task.started_at_ms = Some(now_ms());
            push_event(
                &mut task,
                "replay_started",
                json!({ "skill": skill_name, "path": path.display().to_string() }),
            );
            let _ = save_task_at(&dir, &task);
            let mut plan_backend = plan::LiveBackend::new(&dev.url, &dev.token, false);
            let mut fallback = compile::NoFallback;
            let report_res = compile::replay_with_backend(
                &mut plan_backend,
                &mut skill,
                &compile::ReplayOptions::default(),
                &mut fallback,
                compile::now_ms(),
            );
            let _ = compile::save_skill(&path, &skill);
            let (replay_ok, replay_report, replay_reason) = match report_res {
                Ok(report) => {
                    let ok = report.get("ok").and_then(Value::as_bool).unwrap_or(false);
                    let reason = report
                        .get("handoffReason")
                        .and_then(Value::as_str)
                        .unwrap_or("replay did not complete")
                        .to_string();
                    push_event(
                        &mut task,
                        "replay_result",
                        json!({
                            "skill": skill_name,
                            "path": path.display().to_string(),
                            "report": report,
                        }),
                    );
                    (ok, report, reason)
                }
                Err(e) => {
                    push_event(
                        &mut task,
                        "replay_error",
                        json!({ "skill": skill_name, "error": e }),
                    );
                    (false, Value::Null, e)
                }
            };
            if replay_ok {
                let completed = replay_report
                    .get("completedCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                task.status = "completed".to_string();
                task.succeeded = Some(true);
                task.steps = 0;
                task.actions = completed;
                task.skill = skill_name.clone();
                let done_message = format!("Replayed skill '{skill_name}' with 0 LLM calls");
                task.message = done_message.clone();
                task.error = None;
                task.finished_at_ms = Some(now_ms());
                push_event(
                    &mut task,
                    "complete",
                    json!({
                        "success": true,
                        "message": done_message,
                        "replayed": true,
                        "skill": skill_name,
                    }),
                );
                let _ = save_task_at(&dir, &task);
                println!(
                    "{}",
                    serde_json::to_string(&task_summary_json(&task))
                        .map_err(|e| e.to_string())?
                );
                return Ok(());
            }
            if replay_only {
                let msg = format!("Replay failed: {replay_reason}");
                mark_failed(&mut task, msg);
                task.finished_at_ms = Some(now_ms());
                let _ = save_task_at(&dir, &task);
                println!(
                    "{}",
                    serde_json::to_string(&task_summary_json(&task))
                        .map_err(|e| e.to_string())?
                );
                return Err(task.error.clone().unwrap_or(replay_reason));
            }
            replay_context = Some(format!(
                "Replay of saved skill '{skill_name}' failed: {replay_reason}. Continue from the current screen and finish the original goal."
            ));
        } else if replay_only {
            let msg = "No saved skill matches this task".to_string();
            mark_failed(&mut task, msg.clone());
            task.finished_at_ms = Some(now_ms());
            let _ = save_task_at(&dir, &task);
            println!(
                "{}",
                serde_json::to_string(&task_summary_json(&task))
                    .map_err(|e| e.to_string())?
            );
            return Err(msg);
        }
    }

    let llm_cfg = match LlmConfig::from_env(model_override.as_deref(), url_override.as_deref()) {
        Ok(cfg) => cfg,
        Err(e) => {
            mark_failed(&mut task, e.clone());
            task.finished_at_ms = Some(now_ms());
            let _ = save_task_at(&dir, &task);
            println!(
                "{}",
                serde_json::to_string(&task_summary_json(&task))
                    .map_err(|e| e.to_string())?
            );
            return Err(e);
        }
    };
    task.model = llm_cfg.model.clone();
    let mut backend = LiveBackend {
        url: dev.url,
        token: dev.token,
    };
    let mut llm = OpenAiLlm::new(llm_cfg);
    if let Some(context) = replay_context.as_deref() {
        run_agent_with_context(
            &mut task,
            &mut backend,
            &mut llm,
            Some(&dir),
            Some(context),
        );
    } else {
        run_agent(&mut task, &mut backend, &mut llm, Some(&dir));
    }
    let _ = save_task_at(&dir, &task);
    if task.status == "completed" && task.succeeded == Some(true) && !no_compile {
        match compile_skill_from_task_in(&task, &skills_dir) {
            Ok(Some((name, path, version))) => {
                task.skill = name.clone();
                push_event(
                    &mut task,
                    "skill_compiled",
                    json!({
                        "skill": name,
                        "path": path.display().to_string(),
                        "version": version,
                    }),
                );
            }
            Ok(None) => {}
            Err(e) => {
                push_event(&mut task, "skill_compile_failed", json!({ "error": e }));
            }
        }
        let _ = save_task_at(&dir, &task);
    }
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

        // A successful Code Mode run compiles into a replayable skill.
        let skill_dir = env::temp_dir().join(format!("octodroid_code_skill_{}", task.id));
        let _ = fs::remove_dir_all(&skill_dir);
        let (name, path, version) = compile_skill_from_task_in(&task, &skill_dir)
            .unwrap()
            .expect("compiled skill");
        assert_eq!(version, 1);
        assert!(name.starts_with("task-"));
        let skill = compile::load_skill(&path).unwrap();
        assert_eq!(skill.origin.kind, "agent");
        assert_eq!(skill.task_text, task.task);
        assert_eq!(skill.active_version(None).unwrap().steps.len(), 2);
        assert!(skill.active_version(None).unwrap().steps[0]
            .locators
            .iter()
            .any(|l| l.kind == "text" && l.value == "btn:Search settings"));
        let _ = fs::remove_dir_all(&skill_dir);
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
    fn compiles_successful_task_into_replayable_v2_skill_and_finds_it() {
        let mut task = create_task_record(
            "Open Settings and search for About phone".into(),
            "emu".into(),
            "mock".into(),
            false,
            5,
        );
        task.status = "completed".into();
        task.succeeded = Some(true);
        task.started_at_ms = Some(1);
        task.finished_at_ms = Some(2);
        push_event(
            &mut task,
            "observation",
            json!({
                "step": 1,
                "packageName": "com.android.settings",
                "screenWidth": 1080,
                "screenHeight": 2400,
                "nodeCount": 5
            }),
        );
        push_event(
            &mut task,
            "code_action",
            json!({
                "tool": "launch",
                "dsl": "launch:com.android.settings",
                "result": { "ok": true }
            }),
        );
        push_event(
            &mut task,
            "code_action",
            json!({
                "tool": "click",
                "dsl": "click:btn:Search settings",
                "target": {
                    "index": 4,
                    "resId": "com.android.settings:id/search_action_bar_title",
                    "label": "Search settings",
                    "desc": "",
                    "clickable": true,
                    "editable": false,
                    "x": 540,
                    "y": 667
                },
                "result": { "ok": true }
            }),
        );
        push_event(
            &mut task,
            "code_action",
            json!({
                "tool": "fill",
                "dsl": "fill:edit:Search settings=About phone",
                "target": {
                    "index": 2,
                    "resId": "com.google.android.settings.intelligence:id/open_search_view_edit_text",
                    "label": "Search settings",
                    "desc": "",
                    "clickable": true,
                    "editable": true,
                    "x": 529,
                    "y": 230
                },
                "result": { "ok": true }
            }),
        );
        // Failed actions must not be compiled into the replay skill.
        push_event(
            &mut task,
            "code_action",
            json!({
                "tool": "click",
                "dsl": "click:btn:Does not exist",
                "result": { "ok": false }
            }),
        );

        let dir = env::temp_dir().join(format!("octodroid_agent_skill_{}", task.id));
        let _ = fs::remove_dir_all(&dir);
        let (name, path, version) = compile_skill_from_task_in(&task, &dir)
            .unwrap()
            .expect("skill compiled");
        assert_eq!(version, 1);
        assert!(name.starts_with("task-"));
        assert!(path.is_file());

        let skill = compile::load_skill(&path).unwrap();
        assert_eq!(skill.format_version, 2);
        assert_eq!(skill.name, name);
        assert_eq!(skill.app, "com.android.settings");
        assert_eq!(skill.task_text, task.task);
        assert_eq!(skill.environment.package, "com.android.settings");
        assert_eq!(skill.environment.screen_class, "regular");
        assert_eq!(skill.environment.orientation, "portrait");
        assert_eq!(skill.origin.kind, "agent");
        assert_eq!(skill.origin.task_id, task.id);
        let active = skill.active_version(None).unwrap();
        assert_eq!(active.steps.len(), 3);
        assert_eq!(active.steps[0].action, "launch:com.android.settings");
        assert_eq!(active.steps[0].id, "step-1");
        assert_eq!(active.steps[1].action, "click:btn:Search settings");
        assert!(active.steps[1]
            .locators
            .iter()
            .any(|l| l.kind == "res_id" && l.value == "id:com.android.settings:id/search_action_bar_title"));
        assert!(active.steps[1]
            .locators
            .iter()
            .any(|l| l.kind == "text" && l.value == "btn:Search settings"));
        assert!(active.steps[1].target.is_some());
        assert_eq!(active.steps[2].action, "fill:edit:Search settings=About phone");
        assert!(active.steps[2]
            .locators
            .iter()
            .any(|l| l.kind == "res_id"));

        // Lookup matches normalized task text (case/whitespace) and ignores others.
        let (found_path, found) =
            find_skill_for_task_in("  open settings and SEARCH for about phone ", &dir).unwrap();
        assert_eq!(found_path, path);
        assert_eq!(found.name, name);
        assert!(find_skill_for_task_in("Do something else entirely", &dir).is_none());

        // Compiling the same task again adds a new version instead of overwriting.
        let (_, _, v2) = compile_skill_from_task_in(&task, &dir).unwrap().unwrap();
        assert_eq!(v2, 2);
        let skill2 = compile::load_skill(&path).unwrap();
        assert_eq!(skill2.versions.len(), 2);
        assert_eq!(skill2.active_version(None).unwrap().source, "agent");
        let _ = fs::remove_dir_all(&dir);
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
