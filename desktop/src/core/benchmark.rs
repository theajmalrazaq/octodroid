//! Repeatable benchmark harness for live Android/Redroid runs.
//!
//! A suite is a small JSON file with goals and observable expectations. The harness
//! runs each task through the real planner/executor/verifier runtime on a paired
//! device and writes a local JSON report with success, wall time, steps, actions,
//! tokens, trace paths, and optional estimated cost.

use super::actions;
use super::backend::LiveBackend;
use super::config;
use super::devices;
use super::jev;
use super::llm::{self, AgentEvent, RunOptions};
use super::runtime;
use super::skills;
use super::safety;
use super::ui::{self, ScreenState};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct BenchmarkPricing {
    pub input_per_million: f64,
    pub output_per_million: f64,
}

impl Default for BenchmarkPricing {
    fn default() -> Self {
        Self {
            input_per_million: 0.0,
            output_per_million: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct BenchmarkSuite {
    pub name: String,
    pub description: String,
    pub min_success_rate: f64,
    pub auto_approve_risky: bool,
    pub pricing: Option<BenchmarkPricing>,
    pub tasks: Vec<BenchmarkTask>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct BenchmarkTask {
    pub id: String,
    pub goal: String,
    /// Deterministic actions executed before the agent starts (for example navigate_home).
    pub setup_actions: Vec<Value>,
    pub max_steps: Option<u32>,
    pub expect_text: Option<String>,
    pub expect_package: Option<String>,
    pub expect_package_absent: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskResult {
    pub id: String,
    pub goal: String,
    pub success: bool,
    pub claimed_success: Option<bool>,
    pub status: String,
    pub message: String,
    pub error: Option<String>,
    pub expectation: String,
    pub wall_ms: u64,
    pub steps: u32,
    pub actions: u32,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub total_tokens: u64,
    pub llm_ms: u64,
    pub estimated_cost_usd: Option<f64>,
    pub trace_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkReport {
    pub suite: String,
    pub description: String,
    pub device: String,
    pub model: String,
    pub started_at_ms: u64,
    pub duration_ms: u64,
    pub task_count: usize,
    pub passed: usize,
    pub failed: usize,
    pub success_rate: f64,
    pub min_success_rate: f64,
    pub gate_passed: bool,
    pub total_wall_ms: u64,
    pub total_steps: u32,
    pub total_actions: u32,
    pub total_tokens_in: u64,
    pub total_tokens_out: u64,
    pub total_tokens: u64,
    pub total_llm_ms: u64,
    pub estimated_cost_usd: Option<f64>,
    pub tasks: Vec<TaskResult>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn parse_suite(raw: &str) -> Result<BenchmarkSuite, String> {
    let suite: BenchmarkSuite =
        serde_json::from_str(raw).map_err(|e| format!("invalid benchmark suite JSON: {e}"))?;
    if suite.tasks.is_empty() {
        return Err("benchmark suite contains no tasks".to_string());
    }
    if !(0.0..=1.0).contains(&suite.min_success_rate) {
        return Err("minSuccessRate must be between 0.0 and 1.0".to_string());
    }
    let mut seen = std::collections::HashSet::new();
    for (index, task) in suite.tasks.iter().enumerate() {
        if task.id.trim().is_empty() {
            return Err(format!("task[{index}] requires a non-empty id"));
        }
        if task.goal.trim().is_empty() {
            return Err(format!("task '{}' requires a non-empty goal", task.id));
        }
        if !seen.insert(task.id.trim().to_lowercase()) {
            return Err(format!("duplicate task id '{}'", task.id));
        }
        if task.expect_text.is_none()
            && task.expect_package.is_none()
            && task.expect_package_absent.is_none()
        {
            return Err(format!(
                "task '{}' needs at least one expectation (expectText, expectPackage, or expectPackageAbsent)",
                task.id
            ));
        }
    }
    Ok(suite)
}

pub fn load_suite(path: &Path) -> Result<BenchmarkSuite, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("read benchmark suite {}: {e}", path.display()))?;
    parse_suite(&raw)
}

pub fn estimate_cost(
    pricing: Option<&BenchmarkPricing>,
    tokens_in: u64,
    tokens_out: u64,
) -> Option<f64> {
    let pricing = pricing?;
    let cost = (tokens_in as f64 / 1_000_000.0) * pricing.input_per_million
        + (tokens_out as f64 / 1_000_000.0) * pricing.output_per_million;
    Some(cost)
}

pub fn expectation_met(
    task: &BenchmarkTask,
    state: Option<&ScreenState>,
    package_installed: Option<bool>,
    package_absent: Option<bool>,
) -> Result<bool, String> {
    if let Some(pkg) = task.expect_package.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        match package_installed {
            Some(true) => {}
            Some(false) => return Ok(false),
            None => return Err(format!("could not verify package '{pkg}' via ADB")),
        }
    }
    if let Some(pkg) = task
        .expect_package_absent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match package_absent {
            Some(true) => {}
            Some(false) => return Ok(false),
            None => return Err(format!("could not verify package '{pkg}' absence via ADB")),
        }
    }
    if let Some(needle) = task.expect_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let state = state.ok_or_else(|| "screen snapshot unavailable".to_string())?;
        let needle_lower = needle.to_lowercase();
        let found = state.nodes.iter().any(|node| {
            node.combined_label().to_lowercase().contains(&needle_lower)
                || node.res_id.to_lowercase().contains(&needle_lower)
        });
        if !found {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn expectation_description(task: &BenchmarkTask) -> String {
    let mut parts = Vec::new();
    if let Some(text) = task.expect_text.as_deref().filter(|s| !s.trim().is_empty()) {
        parts.push(format!("screen contains text '{text}'"));
    }
    if let Some(pkg) = task.expect_package.as_deref().filter(|s| !s.trim().is_empty()) {
        parts.push(format!("package '{pkg}' installed"));
    }
    if let Some(pkg) = task
        .expect_package_absent
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        parts.push(format!("package '{pkg}' absent"));
    }
    parts.join("; ")
}

fn slug(raw: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
        if out.len() >= 40 {
            break;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        "benchmark".to_string()
    } else {
        trimmed.to_string()
    }
}

fn build_options(config: &config::AppConfig, task: &BenchmarkTask, goal: &str) -> RunOptions {
    let mut enabled = config.enabled_skills.clone();
    if config.confirm_actions && !enabled.iter().any(|s| s == "safe-automation") {
        enabled.push("safe-automation".to_string());
    }
    let system_prompt = skills::system_prompt_for_task(
        &enabled,
        &config.custom_instructions,
        goal,
        "",
        "",
        "",
    );
    let mut options = RunOptions::default();
    options.system_prompt = system_prompt;
    options.max_steps = task.max_steps.unwrap_or_else(|| {
        if config.llm.max_steps == 0 {
            llm::DEFAULT_MAX_STEPS
        } else {
            config.llm.max_steps
        }
    });
    options.vision = config.llm.vision;
    options.vision_mode = config.llm.effective_vision_mode();
    options.fast_ocr = config.llm.fast_ocr;
    options.temperature = config.llm.temperature;
    options.max_actions = config.llm.max_actions;
    options.max_wall_seconds = config.llm.max_wall_seconds;
    options.observation_node_budget = config.llm.observation_node_budget;
    options.verify_completion = config.llm.verify_completion;
    options.plan_first = options.max_steps > 1;
    options.confirm_actions = config.confirm_actions;
    options
}

fn run_task(
    suite: &BenchmarkSuite,
    config: &config::AppConfig,
    device: &devices::ResolvedDevice,
    task: &BenchmarkTask,
) -> TaskResult {
    let started = std::time::Instant::now();
    let expectation = expectation_description(task);
    let mut backend = LiveBackend::new(device.url.clone(), device.token.clone());
    if !task.setup_actions.is_empty() {
        if let Err(err) = actions::execute_actions(&mut backend, &task.setup_actions) {
            return TaskResult {
                id: task.id.clone(),
                goal: task.goal.clone(),
                success: false,
                claimed_success: Some(false),
                status: "setup_error".to_string(),
                message: String::new(),
                error: Some(format!("setup actions failed: {err}")),
                expectation,
                wall_ms: started.elapsed().as_millis() as u64,
                steps: 0,
                actions: 0,
                tokens_in: 0,
                tokens_out: 0,
                total_tokens: 0,
                llm_ms: 0,
                estimated_cost_usd: None,
                trace_path: None,
            };
        }
    }

    let mut options = build_options(config, task, &task.goal);
    let broker = Arc::new(safety::ApprovalBroker::new());
    options.approval = Some(broker.clone());
    options.adb_serial = device.adb_serial.clone();

    let model = config.llm.model.trim().to_string();
    let summary = match llm::ModelRouter::from_settings(&config.llm) {
        Ok(mut router) => {
            let jev_cfg = match jev::JevConfig::from_settings(&config.llm) {
                Ok(cfg) => cfg,
                Err(err) => {
                    return TaskResult {
                        id: task.id.clone(),
                        goal: task.goal.clone(),
                        success: false,
                        claimed_success: Some(false),
                        status: "config_error".to_string(),
                        message: String::new(),
                        error: Some(format!("Jev settings: {err}")),
                        expectation,
                        wall_ms: started.elapsed().as_millis() as u64,
                        steps: 0,
                        actions: 0,
                        tokens_in: 0,
                        tokens_out: 0,
                        total_tokens: 0,
                        llm_ms: 0,
                        estimated_cost_usd: None,
                        trace_path: None,
                    };
                }
            };
            let mut jev_client = jev_cfg.map(jev::TypeSafeJev::new);
            let broker_for_event = broker.clone();
            let auto_approve = suite.auto_approve_risky;
            let mut on_event = |event: AgentEvent| {
                if let AgentEvent::ApprovalRequested { approval } = event {
                    let _ = broker_for_event.resolve(&approval.id, auto_approve);
                }
            };
            if let Some(decider) = jev_client.as_mut() {
                llm::run_agent_with_decision(
                    &task.goal,
                    &mut backend,
                    &mut router,
                    &model,
                    &options,
                    Arc::new(AtomicBool::new(false)),
                    &mut on_event,
                    Some(decider),
                )
            } else {
                llm::run_agent_with_decision(
                    &task.goal,
                    &mut backend,
                    &mut router,
                    &model,
                    &options,
                    Arc::new(AtomicBool::new(false)),
                    &mut on_event,
                    None,
                )
            }
        }
        Err(err) => {
            return TaskResult {
                id: task.id.clone(),
                goal: task.goal.clone(),
                success: false,
                claimed_success: Some(false),
                status: "config_error".to_string(),
                message: String::new(),
                error: Some(format!("model settings: {err}")),
                expectation,
                wall_ms: started.elapsed().as_millis() as u64,
                steps: 0,
                actions: 0,
                tokens_in: 0,
                tokens_out: 0,
                total_tokens: 0,
                llm_ms: 0,
                estimated_cost_usd: None,
                trace_path: None,
            };
        }
    };

    let mut check_error: Option<String> = None;
    let package_installed: Option<bool> = task
        .expect_package
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|pkg| super::adb::is_package_installed(device.adb_serial.as_deref(), pkg.trim()).ok())
        .flatten();
    let package_absent: Option<bool> = task
        .expect_package_absent
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|pkg| super::adb::is_package_installed(device.adb_serial.as_deref(), pkg.trim()).ok())
        .flatten()
        .map(|installed| !installed);
    let screen_state = if task
        .expect_text
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        match ui::fetch_state_opts(&device.url, &device.token, false) {
            Ok(state) => Some(state),
            Err(err) => {
                check_error = Some(format!("screen check failed: {err}"));
                None
            }
        }
    } else {
        None
    };
    let success = match expectation_met(task, screen_state.as_ref(), package_installed, package_absent) {
        Ok(met) => met,
        Err(err) => {
            if check_error.is_none() {
                check_error = Some(err);
            }
            false
        }
    };
    let tokens_in = summary.usage.prompt_tokens;
    let tokens_out = summary.usage.completion_tokens;
    let cost = estimate_cost(suite.pricing.as_ref(), tokens_in, tokens_out);
    TaskResult {
        id: task.id.clone(),
        goal: task.goal.clone(),
        success,
        claimed_success: summary.success,
        status: summary.status,
        message: summary.message,
        error: summary.error.or(check_error),
        expectation,
        wall_ms: started.elapsed().as_millis() as u64,
        steps: summary.steps,
        actions: summary.actions,
        tokens_in,
        tokens_out,
        total_tokens: tokens_in.saturating_add(tokens_out),
        llm_ms: summary.llm_ms,
        estimated_cost_usd: cost,
        trace_path: summary.trace_path,
    }
}

fn write_report(path: &Path, report: &BenchmarkReport) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("create report dir: {e}"))?;
        }
    }
    let json = serde_json::to_string_pretty(report).map_err(|e| format!("serialize report: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("open report: {e}"))?;
        file.write_all(json.as_bytes())
            .map_err(|e| format!("write report: {e}"))?;
    }
    #[cfg(not(unix))]
    {
        fs::write(path, json).map_err(|e| format!("write report: {e}"))?;
    }
    Ok(())
}

fn report_path_for(suite: &BenchmarkSuite, override_path: Option<&Path>) -> PathBuf {
    if let Some(path) = override_path {
        return path.to_path_buf();
    }
    let dir = super::timing::runs_dir();
    dir.join(format!("{}-benchmark.json", slug(&suite.name)))
}

/// Run a suite against a paired device and write the JSON report. Returns the report
/// and the path it was written to.
pub fn execute_suite(
    suite: &BenchmarkSuite,
    device_override: Option<&str>,
    output_override: Option<&Path>,
) -> Result<(BenchmarkReport, PathBuf), String> {
    let app_config = config::load_config_from(&config::config_path());
    app_config.llm.validate()?;
    let device = device_override
        .map(|name| devices::resolve_device(Some(name)))
        .transpose()?
        .or_else(|| {
            devices::resolve_device(app_config.active_device.as_deref())
                .or_else(|_| devices::resolve_device(None))
                .ok()
        })
        .ok_or_else(|| "No paired device. Pair one on the Devices page or run `octodroid pair`.".to_string())?;
    let started_at_ms = now_ms();
    let started = std::time::Instant::now();
    let mut tasks = Vec::new();
    for task in &suite.tasks {
        tasks.push(run_task(suite, &app_config, &device, task));
    }
    let duration_ms = started.elapsed().as_millis() as u64;
    let task_count = tasks.len();
    let passed = tasks.iter().filter(|t| t.success).count();
    let failed = task_count.saturating_sub(passed);
    let success_rate = if task_count == 0 {
        0.0
    } else {
        passed as f64 / task_count as f64
    };
    let total_wall_ms = tasks.iter().map(|t| t.wall_ms).sum();
    let total_steps = tasks.iter().map(|t| t.steps).sum();
    let total_actions = tasks.iter().map(|t| t.actions).sum();
    let total_tokens_in: u64 = tasks.iter().map(|t| t.tokens_in).sum();
    let total_tokens_out: u64 = tasks.iter().map(|t| t.tokens_out).sum();
    let total_llm_ms = tasks.iter().map(|t| t.llm_ms).sum();
    let total_tokens = total_tokens_in.saturating_add(total_tokens_out);
    let estimated_cost_usd = suite
        .pricing
        .as_ref()
        .map(|_| tasks.iter().filter_map(|t| t.estimated_cost_usd).sum());
    let gate_passed = success_rate + 1e-9 >= suite.min_success_rate;
    let suite_name = if suite.name.trim().is_empty() {
        "benchmark".to_string()
    } else {
        suite.name.trim().to_string()
    };
    let report = BenchmarkReport {
        suite: suite_name,
        description: suite.description.clone(),
        device: device.name,
        model: app_config.llm.model.trim().to_string(),
        started_at_ms,
        duration_ms,
        task_count,
        passed,
        failed,
        success_rate,
        min_success_rate: suite.min_success_rate,
        gate_passed,
        total_wall_ms,
        total_steps,
        total_actions,
        total_tokens_in,
        total_tokens_out,
        total_tokens,
        total_llm_ms,
        estimated_cost_usd,
        tasks,
    };
    let path = report_path_for(suite, output_override);
    write_report(&path, &report)?;
    Ok((report, path))
}

/// Helper used by the CLI entry point.
pub fn default_suite_path() -> PathBuf {
    PathBuf::from("benchmarks/redroid-smoke.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ui::UiNode;
    use serde_json::json;

    #[test]
    fn parses_valid_suite_and_rejects_ambiguous_tasks() {
        let suite = parse_suite(
            &json!({
                "name": "Smoke",
                "minSuccessRate": 0.5,
                "tasks": [
                    { "id": "open-settings", "goal": "Open Settings", "expectPackage": "com.android.settings" },
                    { "id": "see-wifi", "goal": "Open Wi-Fi", "expectText": "Wi-Fi" }
                ]
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(suite.tasks.len(), 2);
        assert_eq!(suite.tasks[0].id, "open-settings");
        assert!(parse_suite(&json!({"tasks": []}).to_string()).is_err());
        assert!(parse_suite(
            &json!({"tasks": [{"id": "x", "goal": "Do thing"}]}).to_string()
        )
        .unwrap_err()
        .contains("expectation"));
        assert!(parse_suite(
            &json!({"tasks": [
                {"id": "x", "goal": "a", "expectText": "a"},
                {"id": "X", "goal": "b", "expectText": "b"}
            ]})
            .to_string()
        )
        .unwrap_err()
        .contains("duplicate"));
    }

    #[test]
    fn checks_text_and_package_expectations() {
        let mut state = ScreenState {
            package_name: "com.android.settings".into(),
            nodes: vec![UiNode {
                id: 1,
                label: "Wi-Fi".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let text_task = BenchmarkTask {
            id: "t".into(),
            goal: "g".into(),
            expect_text: Some("wi-fi".into()),
            ..Default::default()
        };
        assert!(expectation_met(&text_task, Some(&state), None, None).unwrap());
        state.nodes[0].label = "Bluetooth".into();
        assert!(!expectation_met(&text_task, Some(&state), None, None).unwrap());
        let pkg_task = BenchmarkTask {
            id: "p".into(),
            goal: "g".into(),
            expect_package: Some("org.fdroid.fdroid".into()),
            ..Default::default()
        };
        assert!(expectation_met(&pkg_task, None, Some(true), None).unwrap());
        assert!(!expectation_met(&pkg_task, None, Some(false), None).unwrap());
        assert!(expectation_met(&pkg_task, None, None, None).is_err());
    }

    #[test]
    fn estimates_cost_from_optional_pricing() {
        let pricing = BenchmarkPricing {
            input_per_million: 2.0,
            output_per_million: 8.0,
        };
        let cost = estimate_cost(Some(&pricing), 1_000_000, 500_000).unwrap();
        assert!((cost - 6.0).abs() < 1e-9);
        assert!(estimate_cost(None, 100, 100).is_none());
    }

    #[test]
    fn writes_private_report_json() {
        let dir = std::env::temp_dir().join(format!(
            "octodroid_bench_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let report = BenchmarkReport {
            suite: "Smoke".into(),
            description: String::new(),
            device: "Redroid".into(),
            model: "fake".into(),
            started_at_ms: 1,
            duration_ms: 2,
            task_count: 1,
            passed: 1,
            failed: 0,
            success_rate: 1.0,
            min_success_rate: 0.5,
            gate_passed: true,
            total_wall_ms: 1000,
            total_steps: 2,
            total_actions: 1,
            total_tokens_in: 10,
            total_tokens_out: 5,
            total_tokens: 15,
            total_llm_ms: 500,
            estimated_cost_usd: Some(0.0),
            tasks: vec![TaskResult {
                id: "t".into(),
                goal: "g".into(),
                success: true,
                claimed_success: Some(true),
                status: "completed".into(),
                message: "done".into(),
                error: None,
                expectation: "package 'x' installed".into(),
                wall_ms: 1000,
                steps: 2,
                actions: 1,
                tokens_in: 10,
                tokens_out: 5,
                total_tokens: 15,
                llm_ms: 500,
                estimated_cost_usd: Some(0.0),
                trace_path: None,
            }],
        };
        let path = report_path_for(
            &BenchmarkSuite {
                name: "Smoke Test".into(),
                tasks: vec![BenchmarkTask {
                    id: "t".into(),
                    goal: "g".into(),
                    expect_text: Some("x".into()),
                    ..Default::default()
                }],
                ..Default::default()
            },
            Some(&dir.join("report.json")),
        );
        write_report(&path, &report).unwrap();
        let loaded: BenchmarkReport =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(loaded.passed, 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_redroid_smoke_suite_is_valid() {
        let suite = parse_suite(include_str!("../../../benchmarks/redroid-smoke.json")).unwrap();
        assert!(!suite.tasks.is_empty());
        assert!(suite.tasks.iter().all(|t| !t.setup_actions.is_empty()));
    }

    #[test]
    fn runtime_defaults_and_slug_are_stable() {
        assert_eq!(runtime::GUARD_WARN_AFTER, 3);
        assert_eq!(slug("Redroid Smoke!!"), "redroid-smoke");
        assert_eq!(slug("!!!"), "benchmark");
    }
}
