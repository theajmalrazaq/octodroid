// Phase 5: fixed-task benchmark runner with per-task LLM calls, tokens,
// steps, wall-clock and success, plus before/after comparison reports.
use crate::plan::{self, LiveBackend, PlanOptions, UnexpectedPolicy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_SUITE_JSON: &str = include_str!("../../benchmarks/settings_tasks.json");

fn default_success() -> bool {
    false
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchSuite {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tasks: Vec<BenchTask>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchTask {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub package: Option<String>,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default)]
    pub expect: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RawOutcome {
    #[serde(default = "default_success")]
    pub success: bool,
    #[serde(default)]
    pub llm_calls: u64,
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub steps: u64,
    /// Time spent waiting on LLM provider responses (0 for deterministic runs).
    #[serde(default)]
    pub llm_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskResult {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub llm_calls: u64,
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub steps: u64,
    #[serde(default)]
    pub wall_ms: u64,
    /// Time spent waiting on LLM provider responses.
    #[serde(default)]
    pub llm_ms: u64,
    /// Wall-clock minus LLM wait: actual device/CLI execution time.
    #[serde(default)]
    pub device_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BenchSummary {
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub passed: u64,
    #[serde(default)]
    pub failed: u64,
    #[serde(default)]
    pub success_rate: f64,
    #[serde(default)]
    pub llm_calls: u64,
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub steps: u64,
    #[serde(default)]
    pub wall_ms: u64,
    #[serde(default)]
    pub llm_ms: u64,
    #[serde(default)]
    pub device_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SummaryDelta {
    #[serde(default)]
    pub success_rate: f64,
    #[serde(default)]
    pub passed: i64,
    #[serde(default)]
    pub llm_calls: i64,
    #[serde(default)]
    pub prompt_tokens: i64,
    #[serde(default)]
    pub completion_tokens: i64,
    #[serde(default)]
    pub tokens: i64,
    #[serde(default)]
    pub steps: i64,
    #[serde(default)]
    pub wall_ms: i64,
    #[serde(default)]
    pub llm_ms: i64,
    #[serde(default)]
    pub device_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDelta {
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// same | improved | regressed | new | removed
    pub success: String,
    #[serde(default)]
    pub llm_calls: Option<i64>,
    #[serde(default)]
    pub prompt_tokens: Option<i64>,
    #[serde(default)]
    pub completion_tokens: Option<i64>,
    #[serde(default)]
    pub tokens: Option<i64>,
    #[serde(default)]
    pub steps: Option<i64>,
    #[serde(default)]
    pub wall_ms: Option<i64>,
    #[serde(default)]
    pub llm_ms: Option<i64>,
    #[serde(default)]
    pub device_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    #[serde(default)]
    pub baseline_label: String,
    #[serde(default)]
    pub baseline_suite: String,
    pub summary: SummaryDelta,
    #[serde(default)]
    pub tasks: Vec<TaskDelta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchReport {
    #[serde(default)]
    pub suite: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub timestamp_ms: u64,
    #[serde(default)]
    pub tasks: Vec<TaskResult>,
    #[serde(default)]
    pub summary: BenchSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<Comparison>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn validate_suite(mut suite: BenchSuite) -> Result<BenchSuite, String> {
    if suite.name.trim().is_empty() {
        suite.name = "benchmark".to_string();
    }
    if suite.tasks.is_empty() {
        return Err("Benchmark suite must contain at least one task".to_string());
    }
    let mut seen: HashSet<String> = HashSet::new();
    for task in &mut suite.tasks {
        task.id = task.id.trim().to_string();
        if task.id.is_empty() {
            return Err("Benchmark task id is required".to_string());
        }
        if !seen.insert(task.id.clone()) {
            return Err(format!("Duplicate benchmark task id '{}'", task.id));
        }
        if task.name.trim().is_empty() {
            task.name = task.id.clone();
        }
        if task.steps.is_empty() {
            return Err(format!("Benchmark task '{}' has no steps", task.id));
        }
        plan::parse_statements(&task.steps)
            .map_err(|e| format!("Benchmark task '{}' has invalid steps: {e}", task.id))?;
        if let Some(expect) = task.expect.as_deref() {
            if expect.trim().is_empty() {
                return Err(format!(
                    "Benchmark task '{}' has an empty expect condition",
                    task.id
                ));
            }
            plan::parse_condition(expect)
                .map_err(|e| format!("Benchmark task '{}' has invalid expect: {e}", task.id))?;
        }
        if let Some(pkg) = task.package.as_deref() {
            if pkg.trim().is_empty() {
                task.package = None;
            }
        }
    }
    Ok(suite)
}

pub fn default_suite() -> Result<BenchSuite, String> {
    let suite: BenchSuite = serde_json::from_str(DEFAULT_SUITE_JSON)
        .map_err(|e| format!("Invalid built-in benchmark suite: {e}"))?;
    validate_suite(suite)
}

pub fn load_suite(path: &str) -> Result<BenchSuite, String> {
    let raw =
        fs::read_to_string(path).map_err(|e| format!("Could not read tasks '{}': {e}", path))?;
    let suite: BenchSuite =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid tasks JSON '{}': {e}", path))?;
    validate_suite(suite)
}

pub trait BenchExecutor {
    fn execute(&mut self, task: &BenchTask) -> Result<RawOutcome, String>;
}

pub fn count_executed_steps(response: &Value, fallback_count: usize) -> u64 {
    match response.get("checkpoints").and_then(Value::as_array) {
        Some(checkpoints) => checkpoints
            .iter()
            .filter(|cp| cp.get("detail").and_then(Value::as_str) != Some("skipped"))
            .count() as u64,
        None => fallback_count as u64,
    }
}

fn response_error(response: &Value) -> String {
    if let Some(err) = response.get("error").and_then(Value::as_str) {
        if !err.is_empty() {
            return err.to_string();
        }
    }
    if let Some(outcomes) = response.get("outcomes").and_then(Value::as_array) {
        for outcome in outcomes.iter().rev() {
            if outcome.get("ok").and_then(Value::as_bool) != Some(true) {
                if let Some(err) = outcome.get("error").and_then(Value::as_str) {
                    if !err.is_empty() {
                        return err.to_string();
                    }
                }
            }
        }
    }
    "task failed".to_string()
}

pub struct LiveBenchExecutor<'a> {
    url: &'a str,
    token: &'a str,
    options: PlanOptions,
}

impl<'a> LiveBenchExecutor<'a> {
    pub fn new(url: &'a str, token: &'a str, options: PlanOptions) -> Self {
        Self {
            url,
            token,
            options,
        }
    }
}

impl<'a> BenchExecutor for LiveBenchExecutor<'a> {
    fn execute(&mut self, task: &BenchTask) -> Result<RawOutcome, String> {
        let parsed = plan::parse_statements(&task.steps)?;
        let (mut ok, response) = plan::execute_live(self.url, self.token, &parsed, &self.options)?;
        let steps = count_executed_steps(&response, parsed.len());
        let mut error = if ok {
            None
        } else {
            Some(response_error(&response))
        };
        if ok {
            if let Some(expect_raw) = task.expect.as_deref() {
                let cond = plan::parse_condition(expect_raw)?;
                let mut backend = LiveBackend::new(self.url, self.token, false);
                let vars = std::collections::HashMap::new();
                let matched = plan::eval_condition_with_backend(&mut backend, &cond, &vars)?;
                if !matched {
                    ok = false;
                    error = Some(format!("expectation failed: {expect_raw}"));
                }
            }
        }
        Ok(RawOutcome {
            success: ok,
            llm_calls: 0,
            prompt_tokens: 0,
            completion_tokens: 0,
            steps,
            llm_ms: 0,
            error,
        })
    }
}

pub struct AgentBenchExecutor {
    pub command: String,
}

pub fn parse_agent_outcome(value: &Value) -> Result<RawOutcome, String> {
    let success = value
        .get("success")
        .or_else(|| value.get("ok"))
        .or_else(|| value.get("succeeded"))
        .and_then(Value::as_bool)
        .ok_or_else(|| "agent command output requires boolean 'success'".to_string())?;
    let error = value
        .get("error")
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty())
        .map(str::to_string)
        .or_else(|| {
            if success {
                None
            } else {
                Some("agent reported failure".to_string())
            }
        });
    let usage = value.get("usage");
    let top = |camel: &str, snake: &str| -> Option<u64> {
        value
            .get(camel)
            .or_else(|| value.get(snake))
            .and_then(Value::as_u64)
    };
    let from_usage = |camel: &str, snake: &str| -> Option<u64> {
        usage
            .and_then(|u| u.get(camel).or_else(|| u.get(snake)))
            .and_then(Value::as_u64)
    };
    let llm_ms = top("llmMs", "llm_ms").unwrap_or_else(|| {
        let wall = top("wallMs", "wall_ms").unwrap_or(0);
        let device = top("deviceMs", "device_ms").unwrap_or(0);
        if wall > 0 && device > 0 {
            wall.saturating_sub(device)
        } else {
            0
        }
    });
    Ok(RawOutcome {
        success,
        llm_calls: top("llmCalls", "llm_calls")
            .or_else(|| from_usage("requests", "requests"))
            .unwrap_or(0),
        prompt_tokens: top("promptTokens", "prompt_tokens")
            .or_else(|| from_usage("promptTokens", "prompt_tokens"))
            .unwrap_or(0),
        completion_tokens: top("completionTokens", "completion_tokens")
            .or_else(|| from_usage("completionTokens", "completion_tokens"))
            .unwrap_or(0),
        steps: top("steps", "steps").unwrap_or(0),
        llm_ms,
        error,
    })
}

impl BenchExecutor for AgentBenchExecutor {
    fn execute(&mut self, task: &BenchTask) -> Result<RawOutcome, String> {
        let payload = serde_json::to_string(task).map_err(|e| e.to_string())?;
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(&self.command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Could not start agent command: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(payload.as_bytes());
        }
        let output = child
            .wait_with_output()
            .map_err(|e| format!("Agent command failed: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "Agent command exited {}: {}",
                output.status,
                stderr.chars().take(300).collect::<String>()
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let trimmed = stdout.trim();
        if trimmed.is_empty() {
            return Err("Agent command returned empty output".to_string());
        }
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|e| format!("Agent command returned invalid JSON: {e}"))?;
        parse_agent_outcome(&value)
    }
}

pub fn summarize(tasks: &[TaskResult]) -> BenchSummary {
    let total = tasks.len() as u64;
    let passed = tasks.iter().filter(|t| t.success).count() as u64;
    let failed = total - passed;
    let llm_calls: u64 = tasks.iter().map(|t| t.llm_calls).sum();
    let prompt_tokens: u64 = tasks.iter().map(|t| t.prompt_tokens).sum();
    let completion_tokens: u64 = tasks.iter().map(|t| t.completion_tokens).sum();
    let tokens: u64 = tasks.iter().map(|t| t.tokens).sum();
    let steps: u64 = tasks.iter().map(|t| t.steps).sum();
    let wall_ms: u64 = tasks.iter().map(|t| t.wall_ms).sum();
    let llm_ms: u64 = tasks.iter().map(|t| t.llm_ms).sum();
    let device_ms: u64 = tasks.iter().map(effective_device_ms).sum();
    let success_rate = if total == 0 {
        0.0
    } else {
        (passed as f64) / (total as f64)
    };
    BenchSummary {
        total,
        passed,
        failed,
        success_rate: (success_rate * 10000.0).round() / 10000.0,
        llm_calls,
        prompt_tokens,
        completion_tokens,
        tokens,
        steps,
        wall_ms,
        llm_ms,
        device_ms,
    }
}

fn effective_device_ms(task: &TaskResult) -> u64 {
    if task.device_ms == 0 && task.llm_ms == 0 && task.wall_ms > 0 {
        task.wall_ms
    } else {
        task.device_ms
    }
}

fn effective_summary_device_ms(summary: &BenchSummary) -> u64 {
    if summary.device_ms == 0 && summary.llm_ms == 0 && summary.wall_ms > 0 {
        summary.wall_ms
    } else {
        summary.device_ms
    }
}

pub fn run_suite(
    executor: &mut dyn BenchExecutor,
    suite: &BenchSuite,
    label: &str,
    timestamp_ms: u64,
) -> BenchReport {
    let mut tasks = Vec::with_capacity(suite.tasks.len());
    for task in &suite.tasks {
        let start = Instant::now();
        let outcome = executor.execute(task);
        let wall_ms = start.elapsed().as_millis() as u64;
        let result = match outcome {
            Ok(raw) => {
                let llm_ms = raw.llm_ms.min(wall_ms);
                let device_ms = wall_ms.saturating_sub(llm_ms);
                TaskResult {
                    id: task.id.clone(),
                    name: task.name.clone(),
                    package: task.package.clone(),
                    success: raw.success,
                    llm_calls: raw.llm_calls,
                    prompt_tokens: raw.prompt_tokens,
                    completion_tokens: raw.completion_tokens,
                    tokens: raw
                        .prompt_tokens
                        .saturating_add(raw.completion_tokens),
                    steps: raw.steps,
                    wall_ms,
                    llm_ms,
                    device_ms,
                    error: raw.error,
                }
            }
            Err(err) => TaskResult {
                id: task.id.clone(),
                name: task.name.clone(),
                package: task.package.clone(),
                success: false,
                llm_calls: 0,
                prompt_tokens: 0,
                completion_tokens: 0,
                tokens: 0,
                steps: 0,
                wall_ms,
                llm_ms: 0,
                device_ms: wall_ms,
                error: Some(err),
            },
        };
        tasks.push(result);
    }
    let summary = summarize(&tasks);
    BenchReport {
        suite: suite.name.clone(),
        label: label.to_string(),
        timestamp_ms,
        tasks,
        summary,
        comparison: None,
    }
}

fn success_status(current: bool, baseline: bool) -> String {
    match (current, baseline) {
        (true, false) => "improved".to_string(),
        (false, true) => "regressed".to_string(),
        _ => "same".to_string(),
    }
}

pub fn compare_reports(current: &BenchReport, baseline: &BenchReport) -> Comparison {
    let cs = &current.summary;
    let bs = &baseline.summary;
    let summary = SummaryDelta {
        success_rate: ((cs.success_rate - bs.success_rate) * 10000.0).round() / 10000.0,
        passed: cs.passed as i64 - bs.passed as i64,
        llm_calls: cs.llm_calls as i64 - bs.llm_calls as i64,
        prompt_tokens: cs.prompt_tokens as i64 - bs.prompt_tokens as i64,
        completion_tokens: cs.completion_tokens as i64 - bs.completion_tokens as i64,
        tokens: cs.tokens as i64 - bs.tokens as i64,
        steps: cs.steps as i64 - bs.steps as i64,
        wall_ms: cs.wall_ms as i64 - bs.wall_ms as i64,
        llm_ms: cs.llm_ms as i64 - bs.llm_ms as i64,
        device_ms: effective_summary_device_ms(cs) as i64
            - effective_summary_device_ms(bs) as i64,
    };
    let baseline_by_id: BTreeMap<&str, &TaskResult> =
        baseline.tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let current_by_id: BTreeMap<&str, &TaskResult> =
        current.tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut tasks = Vec::new();
    for c in &current.tasks {
        if let Some(b) = baseline_by_id.get(c.id.as_str()) {
            tasks.push(TaskDelta {
                id: c.id.clone(),
                name: c.name.clone(),
                success: success_status(c.success, b.success),
                llm_calls: Some(c.llm_calls as i64 - b.llm_calls as i64),
                prompt_tokens: Some(c.prompt_tokens as i64 - b.prompt_tokens as i64),
                completion_tokens: Some(c.completion_tokens as i64 - b.completion_tokens as i64),
                tokens: Some(c.tokens as i64 - b.tokens as i64),
                steps: Some(c.steps as i64 - b.steps as i64),
                wall_ms: Some(c.wall_ms as i64 - b.wall_ms as i64),
                llm_ms: Some(c.llm_ms as i64 - b.llm_ms as i64),
                device_ms: Some(effective_device_ms(c) as i64 - effective_device_ms(b) as i64),
            });
        } else {
            tasks.push(TaskDelta {
                id: c.id.clone(),
                name: c.name.clone(),
                success: "new".to_string(),
                llm_calls: None,
                prompt_tokens: None,
                completion_tokens: None,
                tokens: None,
                steps: None,
                wall_ms: None,
                llm_ms: None,
                device_ms: None,
            });
        }
    }
    for b in &baseline.tasks {
        if !current_by_id.contains_key(b.id.as_str()) {
            tasks.push(TaskDelta {
                id: b.id.clone(),
                name: b.name.clone(),
                success: "removed".to_string(),
                llm_calls: None,
                prompt_tokens: None,
                completion_tokens: None,
                tokens: None,
                steps: None,
                wall_ms: None,
                llm_ms: None,
                device_ms: None,
            });
        }
    }
    Comparison {
        baseline_label: if baseline.label.trim().is_empty() {
            "baseline".to_string()
        } else {
            baseline.label.clone()
        },
        baseline_suite: baseline.suite.clone(),
        summary,
        tasks,
    }
}

fn clean_error(error: Option<&str>) -> String {
    error
        .unwrap_or("")
        .replace('\n', " ")
        .replace('\r', " ")
        .replace('\t', " ")
}

fn format_signed(value: i64) -> String {
    if value > 0 {
        format!("+{value}")
    } else {
        value.to_string()
    }
}

fn format_opt_signed(value: Option<i64>) -> String {
    value
        .map(format_signed)
        .unwrap_or_else(|| "n/a".to_string())
}

fn format_rate(rate: f64) -> String {
    format!("{:.1}%", rate * 100.0)
}

pub fn render_table(report: &BenchReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "suite={} label={} tasks={} passed={} failed={} successRate={} llmCalls={} tokens={} steps={} wallMs={} llmMs={} deviceMs={}\n",
        report.suite,
        report.label,
        report.summary.total,
        report.summary.passed,
        report.summary.failed,
        format_rate(report.summary.success_rate),
        report.summary.llm_calls,
        report.summary.tokens,
        report.summary.steps,
        report.summary.wall_ms,
        report.summary.llm_ms,
        report.summary.device_ms
    ));
    out.push_str(
        "task\tok\tllmCalls\tpromptTokens\tcompletionTokens\ttokens\tsteps\twallMs\tllmMs\tdeviceMs\terror\n",
    );
    for t in &report.tasks {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            t.id,
            if t.success { "yes" } else { "no" },
            t.llm_calls,
            t.prompt_tokens,
            t.completion_tokens,
            t.tokens,
            t.steps,
            t.wall_ms,
            t.llm_ms,
            t.device_ms,
            clean_error(t.error.as_deref())
        ));
    }
    if let Some(cmp) = &report.comparison {
        out.push_str(&format!(
            "\ncomparison vs {} (current - baseline)\n",
            cmp.baseline_label
        ));
        out.push_str("task\tsuccess\tllmCalls\ttokens\tsteps\twallMs\tllmMs\tdeviceMs\n");
        for t in &cmp.tasks {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                t.id,
                t.success,
                format_opt_signed(t.llm_calls),
                format_opt_signed(t.tokens),
                format_opt_signed(t.steps),
                format_opt_signed(t.wall_ms),
                format_opt_signed(t.llm_ms),
                format_opt_signed(t.device_ms)
            ));
        }
        out.push_str(&format!(
            "TOTAL\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            format_signed(cmp.summary.passed),
            format_signed(cmp.summary.llm_calls),
            format_signed(cmp.summary.tokens),
            format_signed(cmp.summary.steps),
            format_signed(cmp.summary.wall_ms),
            format_signed(cmp.summary.llm_ms),
            format_signed(cmp.summary.device_ms)
        ));
    }
    out
}

pub fn render_markdown(report: &BenchReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Benchmark `{}` ({}): {}/{} passed ({:.1}%), LLM calls {}, tokens {}, steps {}, wall-clock {} ms (LLM wait {} ms, device {} ms).\n\n",
        report.suite,
        report.label,
        report.summary.passed,
        report.summary.total,
        report.summary.success_rate * 100.0,
        report.summary.llm_calls,
        report.summary.tokens,
        report.summary.steps,
        report.summary.wall_ms,
        report.summary.llm_ms,
        report.summary.device_ms
    ));
    out.push_str("| Task | Success | LLM calls | Tokens | Steps | Wall-clock (ms) | LLM wait (ms) | Device (ms) | Error |\n");
    out.push_str("|---|---:|---:|---:|---:|---:|---:|---:|---|\n");
    for t in &report.tasks {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            t.id,
            if t.success { "pass" } else { "fail" },
            t.llm_calls,
            t.tokens,
            t.steps,
            t.wall_ms,
            t.llm_ms,
            t.device_ms,
            clean_error(t.error.as_deref()).replace('|', "\\|")
        ));
    }
    out.push_str(&format!(
        "| **Total** | **{}/{}** | **{}** | **{}** | **{}** | **{}** | **{}** | **{}** | |\n",
        report.summary.passed,
        report.summary.total,
        report.summary.llm_calls,
        report.summary.tokens,
        report.summary.steps,
        report.summary.wall_ms,
        report.summary.llm_ms,
        report.summary.device_ms
    ));
    if let Some(cmp) = &report.comparison {
        out.push_str(&format!(
            "\n### Comparison vs `{}` (current - baseline)\n\n",
            cmp.baseline_label
        ));
        out.push_str("| Task | Success | ΔLLM calls | ΔTokens | ΔSteps | ΔWall-clock (ms) | ΔLLM wait (ms) | ΔDevice (ms) |\n");
        out.push_str("|---|---:|---:|---:|---:|---:|---:|---:|\n");
        for t in &cmp.tasks {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
                t.id,
                t.success,
                format_opt_signed(t.llm_calls),
                format_opt_signed(t.tokens),
                format_opt_signed(t.steps),
                format_opt_signed(t.wall_ms),
                format_opt_signed(t.llm_ms),
                format_opt_signed(t.device_ms)
            ));
        }
        out.push_str(&format!(
            "| **Total** | | **{}** | **{}** | **{}** | **{}** | **{}** | **{}** |\n",
            format_signed(cmp.summary.llm_calls),
            format_signed(cmp.summary.tokens),
            format_signed(cmp.summary.steps),
            format_signed(cmp.summary.wall_ms),
            format_signed(cmp.summary.llm_ms),
            format_signed(cmp.summary.device_ms)
        ));
    }
    out
}

// ------------------------- CLI command -------------------------

fn usage() -> String {
    "Usage: octodroid bench [--tasks <file>] [--label <name>] [--format json|table|markdown]\n\
     \x20                  [--save report.json] [--compare baseline.json] [--agent-cmd <cmd>]\n\
     \x20                  [--fast] [--recover] [--until-surprise] [--on-unexpected stop|dismiss|ask]\n\
     \x20                  [--list]\n\
     Runs fixed tasks and reports per-task LLM calls, tokens, steps, wall-clock,\n\
     LLM response wait, device time (wall-clock minus LLM wait) and success.\n\
     Without --agent-cmd, tasks run through the deterministic CLI stack (0 LLM calls/tokens).\n\
     --agent-cmd receives each task JSON on stdin and must print JSON: {success, llmCalls, promptTokens, completionTokens, steps, llmMs?, error?}.\n\
     Compare reports with deviceMs to compare execution time without AI response wait."
        .to_string()
}

pub fn cmd_bench(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    let mut tasks_path: Option<String> = None;
    let mut label = "current".to_string();
    let mut format = "json".to_string();
    let mut save_path: Option<String> = None;
    let mut compare_path: Option<String> = None;
    let mut agent_cmd: Option<String> = None;
    let mut list_only = false;
    let mut options = PlanOptions::default();
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--tasks" | "--file" => {
                i += 1;
                tasks_path = Some(
                    args.get(i)
                        .ok_or_else(|| format!("{arg} requires a path"))?
                        .clone(),
                );
            }
            "--label" => {
                i += 1;
                label = args
                    .get(i)
                    .ok_or_else(|| "--label requires a value".to_string())?
                    .clone();
            }
            "--format" => {
                i += 1;
                format = args
                    .get(i)
                    .ok_or_else(|| "--format requires json|table|markdown".to_string())?
                    .to_lowercase();
            }
            "--save" => {
                i += 1;
                save_path = Some(
                    args.get(i)
                        .ok_or_else(|| "--save requires a path".to_string())?
                        .clone(),
                );
            }
            "--compare" => {
                i += 1;
                compare_path = Some(
                    args.get(i)
                        .ok_or_else(|| "--compare requires a path".to_string())?
                        .clone(),
                );
            }
            "--agent-cmd" => {
                i += 1;
                agent_cmd = Some(
                    args.get(i)
                        .ok_or_else(|| "--agent-cmd requires a shell command".to_string())?
                        .clone(),
                );
            }
            "--fast" => options.fast_batch = true,
            "--recover" => options.recover = true,
            "--until-surprise" => options.until_surprise = true,
            "--on-unexpected" => {
                i += 1;
                options.policy = UnexpectedPolicy::parse(
                    args.get(i)
                        .ok_or_else(|| "--on-unexpected requires stop|dismiss|ask".to_string())?,
                )?;
            }
            "--list" => list_only = true,
            "-h" | "--help" => {
                println!("{}", usage());
                return Ok(());
            }
            other if other.starts_with("--tasks=") => tasks_path = Some(other[8..].to_string()),
            other if other.starts_with("--file=") => tasks_path = Some(other[7..].to_string()),
            other if other.starts_with("--label=") => label = other[8..].to_string(),
            other if other.starts_with("--format=") => format = other[9..].to_lowercase(),
            other if other.starts_with("--save=") => save_path = Some(other[7..].to_string()),
            other if other.starts_with("--compare=") => {
                compare_path = Some(other[10..].to_string())
            }
            other if other.starts_with("--agent-cmd=") => agent_cmd = Some(other[12..].to_string()),
            other if other.starts_with("--on-unexpected=") => {
                options.policy = UnexpectedPolicy::parse(&other[16..])?;
            }
            other => return Err(format!("Unknown bench flag: {other}")),
        }
        i += 1;
    }
    if !matches!(format.as_str(), "json" | "table" | "markdown" | "md") {
        return Err(format!(
            "Unsupported bench format '{format}' (use json, table, or markdown)"
        ));
    }
    let suite = match tasks_path.as_deref() {
        Some(path) => load_suite(path)?,
        None => default_suite()?,
    };
    if list_only {
        println!(
            "{}",
            json!({
                "ok": true,
                "suite": suite.name,
                "description": suite.description,
                "taskCount": suite.tasks.len(),
                "tasks": suite.tasks,
            })
        );
        return Ok(());
    }
    let baseline = match compare_path.as_deref() {
        Some(path) => {
            let raw = fs::read_to_string(path)
                .map_err(|e| format!("Could not read baseline '{}': {e}", path))?;
            let report: BenchReport = serde_json::from_str(&raw)
                .map_err(|e| format!("Invalid baseline report '{}': {e}", path))?;
            Some(report)
        }
        None => None,
    };
    let mut report = match agent_cmd.as_deref() {
        Some(command) => {
            let mut executor = AgentBenchExecutor {
                command: command.to_string(),
            };
            run_suite(&mut executor, &suite, &label, now_ms())
        }
        None => {
            let (url, token) = crate::http::resolve_connection_for(device_override)?;
            let mut executor = LiveBenchExecutor::new(&url, &token, options);
            run_suite(&mut executor, &suite, &label, now_ms())
        }
    };
    if let Some(base) = baseline.as_ref() {
        report.comparison = Some(compare_reports(&report, base));
    }
    if let Some(path) = save_path.as_deref() {
        if let Some(parent) = std::path::Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "Could not create '{}' while saving {}: {e}",
                        parent.display(),
                        path
                    )
                })?;
            }
        }
        let raw = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        fs::write(path, raw).map_err(|e| format!("Could not write '{}': {e}", path))?;
    }
    match format.as_str() {
        "table" => print!("{}", render_table(&report)),
        "markdown" | "md" => print!("{}", render_markdown(&report)),
        _ => println!(
            "{}",
            serde_json::to_string(&report).map_err(|e| e.to_string())?
        ),
    }
    if report.summary.failed > 0 {
        return Err(format!(
            "{} of {} benchmark task(s) failed",
            report.summary.failed, report.summary.total
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_suite_is_valid_and_non_destructive() {
        let suite = default_suite().unwrap();
        assert!(!suite.tasks.is_empty());
        assert_eq!(suite.tasks[0].id, "settings_launch");
        // Reject duplicate ids, empty steps, and malformed conditions.
        let dup = BenchSuite {
            name: "x".into(),
            description: String::new(),
            tasks: vec![
                BenchTask {
                    id: "a".into(),
                    name: String::new(),
                    package: None,
                    steps: vec!["back".into()],
                    expect: None,
                },
                BenchTask {
                    id: "a".into(),
                    name: String::new(),
                    package: None,
                    steps: vec!["back".into()],
                    expect: None,
                },
            ],
        };
        assert!(validate_suite(dup).is_err());
        let empty = BenchSuite {
            name: "x".into(),
            description: String::new(),
            tasks: vec![BenchTask {
                id: "a".into(),
                name: String::new(),
                package: None,
                steps: vec![],
                expect: None,
            }],
        };
        assert!(validate_suite(empty).is_err());
        let bad_expect = BenchSuite {
            name: "x".into(),
            description: String::new(),
            tasks: vec![BenchTask {
                id: "a".into(),
                name: String::new(),
                package: None,
                steps: vec!["back".into()],
                expect: Some("px:bad".into()),
            }],
        };
        assert!(validate_suite(bad_expect).is_err());
    }

    struct FakeExecutor {
        outcomes: std::collections::VecDeque<Result<RawOutcome, String>>,
    }

    impl BenchExecutor for FakeExecutor {
        fn execute(&mut self, _task: &BenchTask) -> Result<RawOutcome, String> {
            self.outcomes
                .pop_front()
                .unwrap_or_else(|| Err("no outcome".to_string()))
        }
    }

    fn sample_suite() -> BenchSuite {
        BenchSuite {
            name: "sample".into(),
            description: String::new(),
            tasks: vec![
                BenchTask {
                    id: "t1".into(),
                    name: "Task 1".into(),
                    package: Some("com.app".into()),
                    steps: vec!["back".into()],
                    expect: None,
                },
                BenchTask {
                    id: "t2".into(),
                    name: "Task 2".into(),
                    package: None,
                    steps: vec!["home".into()],
                    expect: None,
                },
            ],
        }
    }

    #[test]
    fn runs_tasks_and_reports_metrics_and_comparison() {
        let suite = sample_suite();
        let mut executor = FakeExecutor {
            outcomes: std::collections::VecDeque::from([
                Ok(RawOutcome {
                    success: true,
                    llm_calls: 0,
                    prompt_tokens: 0,
                    completion_tokens: 0,
                    steps: 2,
                    llm_ms: 0,
                    error: None,
                }),
                Ok(RawOutcome {
                    success: false,
                    llm_calls: 2,
                    prompt_tokens: 100,
                    completion_tokens: 40,
                    steps: 3,
                    llm_ms: 0,
                    error: Some("boom".into()),
                }),
            ]),
        };
        let current = run_suite(&mut executor, &suite, "after", 123);
        assert_eq!(current.summary.total, 2);
        assert_eq!(current.summary.passed, 1);
        assert_eq!(current.summary.failed, 1);
        assert!((current.summary.success_rate - 0.5).abs() < 1e-9);
        assert_eq!(current.summary.llm_calls, 2);
        assert_eq!(current.summary.tokens, 140);
        assert_eq!(current.summary.prompt_tokens, 100);
        assert_eq!(current.summary.completion_tokens, 40);
        assert_eq!(current.summary.steps, 5);
        assert_eq!(current.tasks[0].tokens, 0);
        assert_eq!(current.tasks[1].tokens, 140);
        assert_eq!(current.tasks[1].error.as_deref(), Some("boom"));
        for t in &current.tasks {
            assert_eq!(t.llm_ms, 0);
            assert_eq!(t.device_ms, t.wall_ms);
        }
        assert_eq!(current.summary.device_ms, current.summary.wall_ms);

        let baseline = BenchReport {
            suite: "sample".into(),
            label: "before".into(),
            timestamp_ms: 100,
            tasks: vec![
                TaskResult {
                    id: "t1".into(),
                    name: "Task 1".into(),
                    package: None,
                    success: false,
                    llm_calls: 1,
                    prompt_tokens: 50,
                    completion_tokens: 20,
                    tokens: 70,
                    steps: 4,
                    wall_ms: 500,
                    llm_ms: 200,
                    device_ms: 300,
                    error: None,
                },
                TaskResult {
                    id: "t2".into(),
                    name: "Task 2".into(),
                    package: None,
                    success: true,
                    llm_calls: 2,
                    prompt_tokens: 100,
                    completion_tokens: 40,
                    tokens: 140,
                    steps: 3,
                    wall_ms: 600,
                    llm_ms: 100,
                    device_ms: 500,
                    error: None,
                },
            ],
            summary: BenchSummary {
                total: 2,
                passed: 1,
                failed: 1,
                success_rate: 0.5,
                llm_calls: 3,
                prompt_tokens: 150,
                completion_tokens: 60,
                tokens: 210,
                steps: 7,
                wall_ms: 1100,
                llm_ms: 300,
                device_ms: 800,
            },
            comparison: None,
        };
        let cmp = compare_reports(&current, &baseline);
        assert_eq!(cmp.baseline_label, "before");
        assert_eq!(cmp.summary.llm_calls, -1);
        assert_eq!(cmp.summary.tokens, -70);
        assert_eq!(cmp.summary.steps, -2);
        assert_eq!(cmp.summary.llm_ms, -300);
        assert_eq!(
            cmp.summary.device_ms,
            current.summary.device_ms as i64 - 800
        );
        assert_eq!(cmp.tasks[0].success, "improved");
        assert_eq!(cmp.tasks[1].success, "regressed");
        assert_eq!(cmp.tasks[0].steps, Some(-2));
        assert_eq!(cmp.tasks[0].tokens, Some(-70));
        assert_eq!(cmp.tasks[0].llm_ms, Some(-200));
        assert_eq!(
            cmp.tasks[0].device_ms,
            Some(current.tasks[0].device_ms as i64 - 300)
        );

        let table = render_table(&current);
        assert!(table.contains("task\tok\tllmCalls\tpromptTokens"));
        assert!(table.contains("\tsteps\twallMs\tllmMs\tdeviceMs\terror"));
        assert!(table.contains("t1\tyes\t0\t0\t0\t0\t2\t"));
        assert!(table.contains("t2\tno\t2\t100\t40\t140\t3\t"));
        assert!(table.contains("wallMs="));
        assert!(table.contains("llmMs=0 deviceMs="));
        let md = render_markdown(&current);
        assert!(
            md.contains(
                "| Task | Success | LLM calls | Tokens | Steps | Wall-clock (ms) | LLM wait (ms) | Device (ms) | Error |"
            ),
            "{md}"
        );
        assert!(md.contains("| t2 | fail | 2 | 140 | 3 |"));
        assert!(md.contains("LLM wait 0 ms, device"));
        let mut with_cmp = current.clone();
        with_cmp.comparison = Some(cmp);
        let md_cmp = render_markdown(&with_cmp);
        assert!(md_cmp.contains("### Comparison vs `before`"));
        assert!(md_cmp.contains("ΔLLM wait (ms)"));
        assert!(md_cmp.contains("ΔDevice (ms)"));
        let table_cmp = render_table(&with_cmp);
        assert!(table_cmp.contains("comparison vs before"));
        assert!(table_cmp.contains("task\tsuccess\tllmCalls\ttokens\tsteps\twallMs\tllmMs\tdeviceMs"));
    }

    #[test]
    fn run_suite_separates_llm_wait_from_device_time() {
        let suite = BenchSuite {
            name: "timing".into(),
            description: String::new(),
            tasks: vec![BenchTask {
                id: "t".into(),
                name: "T".into(),
                package: None,
                steps: vec!["back".into()],
                expect: None,
            }],
        };
        let mut executor = FakeExecutor {
            outcomes: std::collections::VecDeque::from([Ok(RawOutcome {
                success: true,
                llm_calls: 1,
                prompt_tokens: 10,
                completion_tokens: 5,
                steps: 1,
                llm_ms: 1000,
                error: None,
            })]),
        };
        let report = run_suite(&mut executor, &suite, "llm", 1);
        let task = &report.tasks[0];
        // LLM wait cannot exceed measured wall-clock; device time is the remainder.
        assert_eq!(task.llm_ms, task.wall_ms);
        assert_eq!(task.device_ms, 0);
        assert_eq!(task.wall_ms, task.llm_ms + task.device_ms);
        assert_eq!(report.summary.llm_ms, task.llm_ms);
        assert_eq!(report.summary.device_ms, 0);
    }

    #[test]
    fn parses_agent_metrics_and_counts_plan_steps() {
        let outcome = parse_agent_outcome(&json!({
            "ok": true,
            "llmCalls": 3,
            "prompt_tokens": 120,
            "completionTokens": 45,
            "steps": 4,
            "llmMs": 900
        }))
        .unwrap();
        assert!(outcome.success);
        assert_eq!(outcome.llm_calls, 3);
        assert_eq!(outcome.prompt_tokens, 120);
        assert_eq!(outcome.completion_tokens, 45);
        assert_eq!(outcome.steps, 4);
        assert_eq!(outcome.llm_ms, 900);
        assert!(parse_agent_outcome(&json!({"steps": 1})).is_err());
        let failed = parse_agent_outcome(&json!({"success": false})).unwrap();
        assert_eq!(failed.error.as_deref(), Some("agent reported failure"));

        // `octodroid task` output shape: succeeded + usage + wallMs/deviceMs.
        let task_shape = parse_agent_outcome(&json!({
            "succeeded": true,
            "steps": 4,
            "wallMs": 106381,
            "deviceMs": 4550,
            "usage": {
                "requests": 4,
                "promptTokens": 16209,
                "completionTokens": 763,
                "totalTokens": 16972
            }
        }))
        .unwrap();
        assert!(task_shape.success);
        assert_eq!(task_shape.llm_calls, 4);
        assert_eq!(task_shape.prompt_tokens, 16209);
        assert_eq!(task_shape.completion_tokens, 763);
        assert_eq!(task_shape.llm_ms, 101831);

        let response = json!({
            "ok": true,
            "checkpoints": [
                {"step": "a", "ok": true},
                {"step": "if", "ok": true, "detail": "skipped"},
                {"step": "b", "ok": true}
            ]
        });
        assert_eq!(count_executed_steps(&response, 1), 2);
        assert_eq!(count_executed_steps(&json!({}), 3), 3);
    }

    #[test]
    fn agent_command_executor_reads_json_stdout() {
        let mut executor = AgentBenchExecutor {
            command: "cat >/dev/null; printf '%s' '{\"success\":true,\"llmCalls\":1,\"promptTokens\":10,\"completionTokens\":5,\"steps\":2,\"llmMs\":5000}'".into(),
        };
        let task = BenchTask {
            id: "t".into(),
            name: "T".into(),
            package: None,
            steps: vec!["back".into()],
            expect: None,
        };
        let outcome = executor.execute(&task).unwrap();
        assert!(outcome.success);
        assert_eq!(outcome.llm_calls, 1);
        assert_eq!(outcome.prompt_tokens + outcome.completion_tokens, 15);
        assert_eq!(outcome.steps, 2);
        assert_eq!(outcome.llm_ms, 5000);
    }
}
