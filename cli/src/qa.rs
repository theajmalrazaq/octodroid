use crate::devices::{load_config_from, pair_file_path, resolve_device_from, ResolvedDevice};
use crate::plan::PlanBackend;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Instant;

#[derive(Debug, Clone, Deserialize)]
pub struct QaSuite {
    pub name: String,
    #[serde(default)]
    pub cases: Vec<QaCase>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct QaCase {
    pub name: String,
    #[serde(default)]
    pub package: Option<String>,
    #[serde(default, rename = "clearBefore", alias = "clear_before")]
    pub clear_before: bool,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default, alias = "skillName", alias = "skill_name")]
    pub skill: Option<String>,
    #[serde(default, alias = "skillParams")]
    pub params: BTreeMap<String, String>,
    #[serde(default)]
    pub assertions: Vec<String>,
    #[serde(default, alias = "flowFile", alias = "flow_file", alias = "maestro")]
    pub flow: Option<String>,
}

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

#[derive(Debug, Clone, Serialize)]
pub struct CaseResult {
    pub device: String,
    pub name: String,
    pub passed: bool,
    pub duration_ms: u128,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub llm_calls: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub actions: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub healed: Vec<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SuiteReport {
    pub suite: String,
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub duration_ms: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heal_policy: Option<String>,
    pub results: Vec<CaseResult>,
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn render_junit_xml(report: &SuiteReport) -> String {
    let secs = (report.duration_ms as f64) / 1000.0;
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(&format!(
        "<testsuites name=\"{}\" tests=\"{}\" failures=\"{}\" time=\"{:.3}\">\n",
        xml_escape(&report.suite),
        report.total,
        report.failed,
        secs
    ));
    out.push_str(&format!(
        "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{}\" time=\"{:.3}\">\n",
        xml_escape(&report.suite),
        report.total,
        report.failed,
        secs
    ));
    if let Some(policy) = &report.heal_policy {
        out.push_str("    <properties>\n");
        out.push_str(&format!(
            "      <property name=\"healPolicy\" value=\"{}\"/>\n",
            xml_escape(policy)
        ));
        out.push_str("    </properties>\n");
    }
    for r in &report.results {
        let case_secs = (r.duration_ms as f64) / 1000.0;
        out.push_str(&format!(
            "    <testcase classname=\"{}\" name=\"{}\" time=\"{:.3}\"",
            xml_escape(&r.device),
            xml_escape(&r.name),
            case_secs
        ));
        let has_meta = r.skill.is_some()
            || r.llm_calls > 0
            || r.actions > 0
            || !r.healed.is_empty();
        if r.passed && !has_meta {
            out.push_str("/>\n");
            continue;
        }
        out.push_str(">\n");
        if has_meta {
            out.push_str("      <properties>\n");
            if let Some(skill) = &r.skill {
                out.push_str(&format!(
                    "        <property name=\"skill\" value=\"{}\"/>\n",
                    xml_escape(skill)
                ));
            }
            out.push_str(&format!(
                "        <property name=\"llmCalls\" value=\"{}\"/>\n",
                r.llm_calls
            ));
            out.push_str(&format!(
                "        <property name=\"actions\" value=\"{}\"/>\n",
                r.actions
            ));
            if !r.healed.is_empty() {
                out.push_str(&format!(
                    "        <property name=\"healed\" value=\"{}\"/>\n",
                    r.healed.len()
                ));
            }
            out.push_str("      </properties>\n");
        }
        if !r.passed {
            let msg = r.error.as_deref().unwrap_or("Assertion failed");
            out.push_str(&format!(
                "      <failure message=\"{}\">{}</failure>\n",
                xml_escape(msg),
                xml_escape(msg)
            ));
        }
        if !r.healed.is_empty() {
            let healed_json =
                serde_json::to_string(&r.healed).unwrap_or_else(|_| "[]".to_string());
            out.push_str(&format!(
                "      <system-out>{}</system-out>\n",
                xml_escape(&healed_json)
            ));
        }
        out.push_str("    </testcase>\n");
    }
    out.push_str("  </testsuite>\n</testsuites>\n");
    out
}

pub fn render_html_report(report: &SuiteReport) -> String {
    let mut rows = String::new();
    for r in &report.results {
        let badge = if r.passed {
            "<span style=\"color:#16a34a;font-weight:600\">PASS</span>"
        } else {
            "<span style=\"color:#dc2626;font-weight:600\">FAIL</span>"
        };
        let err = html_escape(r.error.as_deref().unwrap_or("—"));
        let shot = match &r.screenshot {
            Some(p) => format!("<a href=\"{}\">screenshot</a>", html_escape(p)),
            None => "—".to_string(),
        };
        let skill = r
            .skill
            .as_deref()
            .map(html_escape)
            .unwrap_or_else(|| "—".to_string());
        let healed = if r.healed.is_empty() {
            "—".to_string()
        } else {
            format!("{} healed", r.healed.len())
        };
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{} ms</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
            html_escape(&r.device),
            html_escape(&r.name),
            skill,
            badge,
            r.duration_ms,
            r.actions,
            r.llm_calls,
            healed,
            err,
            shot
        ));
    }
    let policy_meta = report
        .heal_policy
        .as_deref()
        .map(|p| format!(" | Heal Policy: <b>{}</b>", html_escape(p)))
        .unwrap_or_default();
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title>\
         <style>body{{font-family:system-ui,sans-serif;max-width:1200px;margin:2rem auto;padding:0 1rem;color:#111}}\
         table{{width:100%;border-collapse:collapse;margin-top:1rem}}\
         th,td{{border:1px solid #e5e7eb;padding:8px 10px;text-align:left;font-size:14px}}\
         th{{background:#f9fafb}}</style></head><body>\
         <h1>{}</h1>\
         <p>Total: <b>{}</b> | Passed: <b style=\"color:#16a34a\">{}</b> | Failed: <b style=\"color:#dc2626\">{}</b> | Duration: <b>{} ms</b>{}</p>\
         <table><thead><tr><th>Device</th><th>Test Case</th><th>Skill</th><th>Status</th><th>Duration</th><th>Actions</th><th>LLM Calls</th><th>Healed</th><th>Error</th><th>Artifact</th></tr></thead>\
         <tbody>{}</tbody></table></body></html>\n",
        html_escape(&report.suite),
        html_escape(&report.suite),
        report.total,
        report.passed,
        report.failed,
        report.duration_ms,
        policy_meta,
        rows
    )
}

fn find_ui_match(url: &str, token: &str, selector: &str) -> Result<Option<String>, String> {
    let state = crate::ui::fetch_state(url, token)?;
    let needle = selector.trim().trim_start_matches('#').to_lowercase();
    if needle.is_empty() {
        return Ok(None);
    }

    for node in &state.nodes {
        let combined = format!("{} {} {}", node.label, node.desc, node.res_id).to_lowercase();
        if combined.contains(&needle) {
            let label = if !node.label.is_empty() {
                node.label.clone()
            } else if !node.desc.is_empty() {
                node.desc.clone()
            } else {
                node.res_id.clone()
            };
            return Ok(Some(label));
        }
    }
    Ok(None)
}

fn run_assertion(url: &str, token: &str, step: &str) -> Result<(), String> {
    if let Some(sel) = step.strip_prefix("assert_visible:") {
        if find_ui_match(url, token, sel)?.is_none() {
            return Err(format!("assert_visible failed: '{sel}' not found"));
        }
        return Ok(());
    }
    if let Some(sel) = step.strip_prefix("assert_gone:") {
        if find_ui_match(url, token, sel)?.is_some() {
            return Err(format!("assert_gone failed: '{sel}' is still visible"));
        }
        return Ok(());
    }
    if let Some(rest) = step.strip_prefix("assert_text:") {
        let (sel, expected) = rest
            .split_once('=')
            .ok_or_else(|| "assert_text requires '<selector>=<expected>'".to_string())?;
        let found = find_ui_match(url, token, sel)?
            .ok_or_else(|| format!("assert_text failed: '{sel}' not found"))?;
        if !found.to_lowercase().contains(&expected.to_lowercase()) {
            return Err(format!(
                "assert_text failed for '{sel}': expected '{expected}', got '{found}'"
            ));
        }
        return Ok(());
    }
    Err(format!("Not an assertion step: {step}"))
}

fn flush_batch(url: &str, token: &str, batch: &[String], recover: bool) -> Result<(), String> {
    if batch.is_empty() {
        return Ok(());
    }
    let mut actions = Vec::with_capacity(batch.len());
    for s in batch {
        actions.push(crate::step_to_action_json(s)?);
    }
    let payload = format!(
        "{{\"actions\":[{}],\"recover\":{}}}",
        actions.join(","),
        if recover { "true" } else { "false" }
    );
    let (status, body) = crate::http_request(url, token, "POST", "/act", Some(&payload))?;
    if status >= 400 || body.contains("\"ok\":false") {
        return Err(format!("Step batch failed (HTTP {status}): {body}"));
    }
    Ok(())
}

#[derive(Debug)]
struct SkillRunSummary {
    ok: bool,
    error: Option<String>,
    llm_calls: u64,
    actions: u64,
    healed: Vec<Value>,
    healed_committed: bool,
}

fn run_skill_case_with_backend(
    backend: &mut dyn PlanBackend,
    skill: &mut crate::compile::SkillFile,
    opts: &crate::compile::ReplayOptions,
    fallback: &mut dyn crate::compile::FallbackHandler,
) -> Result<SkillRunSummary, String> {
    let report = crate::compile::replay_with_backend(
        backend,
        skill,
        opts,
        fallback,
        crate::compile::now_ms(),
    )?;
    let ok = report.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let error = if ok {
        None
    } else {
        report
            .get("handoffReason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                report
                    .get("error")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .or_else(|| Some("skill replay failed".to_string()))
    };
    let llm_calls = report
        .get("llmCalls")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| {
            report
                .get("fallbackCalls")
                .and_then(Value::as_u64)
                .unwrap_or(0)
        });
    let actions = report
        .get("completedCount")
        .and_then(Value::as_u64)
        .or_else(|| report.get("totalSteps").and_then(Value::as_u64))
        .unwrap_or(0);
    let healed = report
        .get("recovered")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let healed_committed = report
        .get("healedCommitted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(SkillRunSummary {
        ok,
        error,
        llm_calls,
        actions,
        healed,
        healed_committed,
    })
}

#[derive(Debug, Clone)]
struct RunPolicy {
    recover: bool,
    no_heal: bool,
    fallback_cmd: Option<String>,
    heal: bool,
    heal_model: Option<String>,
    heal_url: Option<String>,
    update_flows: bool,
    suite_dir: PathBuf,
}

fn resolve_flow_path(policy: &RunPolicy, raw: &str) -> PathBuf {
    let path = PathBuf::from(raw);
    if path.is_absolute() || path.exists() {
        path
    } else {
        policy.suite_dir.join(path)
    }
}

fn make_fallback(policy: &RunPolicy) -> Result<Box<dyn crate::compile::FallbackHandler>, String> {
    if policy.no_heal {
        Ok(Box::new(crate::compile::NoFallback))
    } else if policy.heal {
        Ok(Box::new(crate::flow::LlmHealFallback::from_env(
            policy.heal_model.as_deref(),
            policy.heal_url.as_deref(),
        )?))
    } else if let Some(command) = policy.fallback_cmd.as_deref() {
        Ok(Box::new(crate::compile::CommandFallback {
            command: command.to_string(),
        }))
    } else {
        Ok(Box::new(crate::compile::NoFallback))
    }
}

fn run_case_on_device(
    dev: &ResolvedDevice,
    case: &QaCase,
    policy: &RunPolicy,
    artifacts_dir: Option<&Path>,
) -> CaseResult {
    let start = Instant::now();
    if case.clear_before {
        if let Some(pkg) = case.package.as_deref() {
            let mut cmd = Command::new("adb");
            if let Some(ser) = dev.adb_serial.as_deref() {
                cmd.args(["-s", ser]);
            }
            let _ = cmd.args(["shell", "pm", "clear", pkg]).output();
        }
    }

    let mut err: Option<String> = None;
    let mut skill_name: Option<String> = None;
    let mut llm_calls = 0u64;
    let mut actions = 0u64;
    let mut healed: Vec<Value> = Vec::new();

    let skill_ref = case
        .skill
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let flow_ref = case
        .flow
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(flow_ref) = flow_ref {
        let flow_path = resolve_flow_path(policy, flow_ref);
        let yaml = fs::read_to_string(&flow_path)
            .map_err(|e| format!("Failed to read flow '{}': {e}", flow_path.display()));
        match yaml.and_then(|text| {
            crate::compile::skill_from_maestro_yaml(
                &text,
                None,
                case.package.as_deref(),
                &flow_path.display().to_string(),
            )
        }) {
            Ok((mut skill, _warnings)) => {
                skill_name = Some(skill.name.clone());
                let mut params = HashMap::new();
                for (key, value) in &case.params {
                    params.insert(key.clone(), value.clone());
                }
                let opts = crate::compile::ReplayOptions {
                    params,
                    auto_dismiss: !policy.no_heal,
                    ..Default::default()
                };
                let mut backend = crate::plan::LiveBackend::new(&dev.url, &dev.token, false);
                match make_fallback(policy) {
                    Ok(mut fallback) => match run_skill_case_with_backend(
                        &mut backend,
                        &mut skill,
                        &opts,
                        fallback.as_mut(),
                    ) {
                        Ok(outcome) => {
                            llm_calls = outcome.llm_calls;
                            actions = outcome.actions;
                            healed = outcome.healed;
                            if !outcome.ok {
                                err = Some(
                                    outcome
                                        .error
                                        .unwrap_or_else(|| "flow replay failed".to_string()),
                                );
                            } else if outcome.healed_committed && policy.update_flows {
                                match crate::compile::export_maestro(&skill, None)
                                    .and_then(|updated| {
                                        fs::write(&flow_path, updated).map_err(|e| {
                                            format!(
                                                "Failed to update flow '{}': {e}",
                                                flow_path.display()
                                            )
                                        })
                                    }) {
                                    Ok(()) => {}
                                    Err(e) => err = Some(e),
                                }
                            }
                        }
                        Err(e) => err = Some(e),
                    },
                    Err(e) => err = Some(e),
                }
            }
            Err(e) => err = Some(e),
        }
        if err.is_none() {
            for step in case.steps.iter().chain(case.assertions.iter()) {
                if let Err(e) = run_assertion(&dev.url, &dev.token, step) {
                    err = Some(e);
                    break;
                }
            }
        }
    } else if let Some(skill_ref) = skill_ref {
        skill_name = Some(skill_ref.to_string());
        match crate::compile::find_skill_file(skill_ref, case.package.as_deref())
            .and_then(|path| crate::compile::load_skill(&path).map(|skill| (path, skill)))
        {
            Ok((path, mut skill)) => {
                skill_name = Some(skill.name.clone());
                let mut params = HashMap::new();
                for (key, value) in &case.params {
                    params.insert(key.clone(), value.clone());
                }
                let opts = crate::compile::ReplayOptions {
                    params,
                    auto_dismiss: !policy.no_heal,
                    ..Default::default()
                };
                let mut backend = crate::plan::LiveBackend::new(&dev.url, &dev.token, false);
                match make_fallback(policy) {
                    Ok(mut fallback) => match run_skill_case_with_backend(
                        &mut backend,
                        &mut skill,
                        &opts,
                        fallback.as_mut(),
                    ) {
                        Ok(outcome) => {
                            llm_calls = outcome.llm_calls;
                            actions = outcome.actions;
                            healed = outcome.healed;
                            let save_result = crate::compile::save_skill(&path, &skill);
                            if !outcome.ok {
                                err = Some(
                                    outcome
                                        .error
                                        .unwrap_or_else(|| "skill replay failed".to_string()),
                                );
                            } else if let Err(e) = save_result {
                                err = Some(format!(
                                    "Failed to save skill '{}': {e}",
                                    path.display()
                                ));
                            }
                        }
                        Err(e) => err = Some(e),
                    },
                    Err(e) => err = Some(e),
                }
            }
            Err(e) => {
                err = Some(e);
            }
        }
        if err.is_none() {
            for step in case.steps.iter().chain(case.assertions.iter()) {
                if let Err(e) = run_assertion(&dev.url, &dev.token, step) {
                    err = Some(e);
                    break;
                }
            }
        }
    } else {
        let mut batch: Vec<String> = Vec::new();

        for step in &case.steps {
            if step.starts_with("assert_visible:")
                || step.starts_with("assert_gone:")
                || step.starts_with("assert_text:")
            {
                if let Err(e) = flush_batch(&dev.url, &dev.token, &batch, policy.recover) {
                    err = Some(e);
                    break;
                }
                batch.clear();
                if let Err(e) = run_assertion(&dev.url, &dev.token, step) {
                    err = Some(e);
                    break;
                }
            } else {
                batch.push(step.clone());
            }
        }

        if err.is_none() {
            if let Err(e) = flush_batch(&dev.url, &dev.token, &batch, policy.recover) {
                err = Some(e);
            }
        }

        if err.is_none() {
            for assertion in &case.assertions {
                if let Err(e) = run_assertion(&dev.url, &dev.token, assertion) {
                    err = Some(e);
                    break;
                }
            }
        }
    }

    let mut screenshot_path: Option<String> = None;
    if err.is_some() {
        if let Some(dir) = artifacts_dir {
            let _ = fs::create_dir_all(dir);
            let safe_name: String = format!("{}_{}", dev.name, case.name)
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            let path = dir.join(format!("{safe_name}.jpg"));
            if let Ok((status, _, _, bytes)) =
                crate::http_request_raw(&dev.url, &dev.token, "GET", "/screenshot", None)
            {
                if status < 400 && fs::write(&path, &bytes).is_ok() {
                    screenshot_path = Some(path.display().to_string());
                }
            }
        }
    }

    CaseResult {
        device: dev.name.clone(),
        name: case.name.clone(),
        passed: err.is_none(),
        duration_ms: start.elapsed().as_millis(),
        error: err,
        screenshot: screenshot_path,
        skill: skill_name,
        llm_calls,
        actions,
        healed,
    }
}

pub fn cmd_test(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    let usage = "Usage: octodroid test <suite.json> [--devices d1,d2 | --all-devices] [--junit out.xml] [--html out.html] [--artifacts-dir dir] [--no-heal] [--fallback-cmd <cmd>] [--heal [--model name] [--llm-url url]] [--update-flows] [--recover]";
    let suite_path = args.first().ok_or_else(|| usage.to_string())?;
    if suite_path == "-h" || suite_path == "--help" {
        println!("{usage}");
        return Ok(());
    }
    let mut devices_arg: Option<String> = None;
    let mut all_devices = false;
    let mut junit_path: Option<String> = None;
    let mut html_path: Option<String> = None;
    let mut artifacts_dir: Option<String> = None;
    let mut recover = false;
    let mut no_heal = false;
    let mut fallback_cmd: Option<String> = None;
    let mut heal = false;
    let mut heal_model: Option<String> = None;
    let mut heal_url: Option<String> = None;
    let mut update_flows = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--devices" => {
                i += 1;
                devices_arg = args.get(i).cloned();
            }
            "--all-devices" => all_devices = true,
            "--junit" => {
                i += 1;
                junit_path = args.get(i).cloned();
            }
            "--html" => {
                i += 1;
                html_path = args.get(i).cloned();
            }
            "--artifacts-dir" => {
                i += 1;
                artifacts_dir = args.get(i).cloned();
            }
            "--no-heal" => no_heal = true,
            "--heal" => heal = true,
            "--update-flows" => update_flows = true,
            "--model" => {
                i += 1;
                heal_model = Some(
                    args.get(i)
                        .ok_or_else(|| "--model requires a name".to_string())?
                        .clone(),
                );
            }
            "--llm-url" => {
                i += 1;
                heal_url = Some(
                    args.get(i)
                        .ok_or_else(|| "--llm-url requires a URL".to_string())?
                        .clone(),
                );
            }
            "--fallback-cmd" => {
                i += 1;
                fallback_cmd = Some(
                    args.get(i)
                        .ok_or_else(|| "--fallback-cmd requires a shell command".to_string())?
                        .clone(),
                );
            }
            "--recover" => recover = true,
            other if other.starts_with("--fallback-cmd=") => {
                fallback_cmd = Some(other[15..].to_string());
            }
            other => return Err(format!("Unknown test flag: {other}")),
        }
        i += 1;
    }

    let raw = fs::read_to_string(suite_path)
        .map_err(|e| format!("Failed to read suite '{suite_path}': {e}"))?;
    let suite: QaSuite =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid suite JSON: {e}"))?;

    let cfg = load_config_from(&pair_file_path());
    let targets: Vec<ResolvedDevice> = if all_devices {
        if cfg.devices.is_empty() {
            return Err("No paired devices found".to_string());
        }
        cfg.devices
            .keys()
            .map(|name| resolve_device_from(&cfg, Some(name)))
            .collect::<Result<Vec<_>, _>>()?
    } else if let Some(list) = devices_arg {
        list.split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|name| resolve_device_from(&cfg, Some(name)))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        vec![resolve_device_from(&cfg, device_override)?]
    };

    if heal && fallback_cmd.is_some() {
        return Err("Use either --heal or --fallback-cmd, not both".to_string());
    }
    if heal && !no_heal {
        // Fail early when the LLM key/config is missing instead of per case.
        let _ = crate::flow::LlmHealFallback::from_env(
            heal_model.as_deref(),
            heal_url.as_deref(),
        )?;
    }
    let heal_policy = if no_heal {
        "strict"
    } else if heal {
        "llm-heal"
    } else if fallback_cmd.is_some() {
        "fallback-command"
    } else {
        "disabled"
    };
    let suite_dir = Path::new(suite_path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let policy = RunPolicy {
        recover,
        no_heal,
        fallback_cmd,
        heal,
        heal_model,
        heal_url,
        update_flows,
        suite_dir,
    };

    let suite_start = Instant::now();
    let art_path_owned = artifacts_dir.map(std::path::PathBuf::from);
    let mut handles = Vec::new();
    for dev in targets {
        let cases = suite.cases.clone();
        let art = art_path_owned.clone();
        let run_policy = policy.clone();
        handles.push(thread::spawn(move || {
            let mut out = Vec::with_capacity(cases.len());
            for c in &cases {
                out.push(run_case_on_device(&dev, c, &run_policy, art.as_deref()));
            }
            out
        }));
    }

    let mut all_results = Vec::new();
    for h in handles {
        let res = h.join().map_err(|_| "Worker thread panicked".to_string())?;
        all_results.extend(res);
    }

    let passed = all_results.iter().filter(|r| r.passed).count();
    let total = all_results.len();
    let failed = total - passed;
    let report = SuiteReport {
        suite: suite.name,
        total,
        passed,
        failed,
        duration_ms: suite_start.elapsed().as_millis(),
        heal_policy: Some(heal_policy.to_string()),
        results: all_results,
    };

    if let Some(jp) = junit_path {
        fs::write(&jp, render_junit_xml(&report)).map_err(|e| e.to_string())?;
    }
    if let Some(hp) = html_path {
        fs::write(&hp, render_html_report(&report)).map_err(|e| e.to_string())?;
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&json!(report)).map_err(|e| e.to_string())?
    );
    if failed > 0 {
        return Err(format!("{failed} of {total} test case(s) failed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::BatchResult;
    use crate::ui::ScreenState;
    use std::collections::VecDeque;

    fn legacy_result(
        name: &str,
        passed: bool,
        duration_ms: u128,
        error: Option<&str>,
        screenshot: Option<&str>,
    ) -> CaseResult {
        CaseResult {
            device: "pixel7".into(),
            name: name.into(),
            passed,
            duration_ms,
            error: error.map(str::to_string),
            screenshot: screenshot.map(str::to_string),
            skill: None,
            llm_calls: 0,
            actions: 0,
            healed: Vec::new(),
        }
    }

    #[test]
    fn renders_valid_junit_and_html() {
        let report = SuiteReport {
            suite: "Smoke <Suite>".into(),
            total: 2,
            passed: 1,
            failed: 1,
            duration_ms: 1500,
            heal_policy: None,
            results: vec![
                legacy_result("Launch", true, 500, None, None),
                legacy_result(
                    "Login",
                    false,
                    1000,
                    Some("assert_visible failed: 'Welcome' & more"),
                    Some("/tmp/fail.jpg"),
                ),
            ],
        };
        let xml = render_junit_xml(&report);
        assert!(xml.contains("tests=\"2\" failures=\"1\""));
        assert!(xml.contains("Smoke &lt;Suite&gt;"));
        assert!(xml.contains("&amp; more"));

        let html = render_html_report(&report);
        assert!(html.contains("PASS"));
        assert!(html.contains("FAIL"));
        assert!(html.contains("/tmp/fail.jpg"));

        let json = serde_json::to_string(&report.results[0]).unwrap();
        assert!(!json.contains("\"skill\""));
        assert!(!json.contains("\"llm_calls\""));
        assert!(!json.contains("\"actions\""));
        assert!(!json.contains("\"healed\""));
    }

    #[test]
    fn renders_skill_metadata_in_junit_and_html() {
        let report = SuiteReport {
            suite: "Skills".into(),
            total: 1,
            passed: 1,
            failed: 0,
            duration_ms: 120,
            heal_policy: Some("fallback-command".into()),
            results: vec![CaseResult {
                device: "pixel7".into(),
                name: "Login".into(),
                passed: true,
                duration_ms: 100,
                error: None,
                screenshot: None,
                skill: Some("Login <Flow>".into()),
                llm_calls: 2,
                actions: 4,
                healed: vec![json!({"index": 1, "savedVersion": 2})],
            }],
        };
        let xml = render_junit_xml(&report);
        assert!(xml.contains("name=\"healPolicy\" value=\"fallback-command\""));
        assert!(xml.contains("name=\"skill\" value=\"Login &lt;Flow&gt;\""));
        assert!(xml.contains("name=\"llmCalls\" value=\"2\""));
        assert!(xml.contains("name=\"actions\" value=\"4\""));
        assert!(xml.contains("name=\"healed\" value=\"1\""));
        assert!(xml.contains("savedVersion"));

        let html = render_html_report(&report);
        assert!(html.contains("Login &lt;Flow&gt;"));
        assert!(html.contains("fallback-command"));
        assert!(html.contains("1 healed"));
        assert!(html.contains("LLM Calls"));
    }

    #[test]
    fn parses_suite_with_skill_case_params_and_assertions() {
        let raw = r#"{
            "name": "Smoke",
            "cases": [
                {"name": "legacy", "steps": ["click:Login"]},
                {
                    "name": "skill case",
                    "package": "com.app",
                    "clearBefore": true,
                    "skillName": "Login Flow",
                    "params": {"user": "alice", "pass": "pw"},
                    "assertions": ["assert_visible:Home"]
                },
                {"name": "snake", "skill": "other", "steps": []},
                {"name": "maestro flow", "flow": "flows/login.yaml", "assertions": ["assert_visible:Home"]}
            ]
        }"#;
        let suite: QaSuite = serde_json::from_str(raw).unwrap();
        assert_eq!(suite.cases.len(), 4);
        let legacy = &suite.cases[0];
        assert_eq!(legacy.steps, vec!["click:Login"]);
        assert!(legacy.skill.is_none());
        assert!(legacy.params.is_empty());
        assert!(legacy.assertions.is_empty());
        let skill_case = &suite.cases[1];
        assert!(skill_case.clear_before);
        assert_eq!(skill_case.skill.as_deref(), Some("Login Flow"));
        assert_eq!(
            skill_case.params.get("user").map(String::as_str),
            Some("alice")
        );
        assert_eq!(
            skill_case.params.get("pass").map(String::as_str),
            Some("pw")
        );
        assert_eq!(skill_case.assertions, vec!["assert_visible:Home"]);
        assert!(skill_case.steps.is_empty());
        let snake = &suite.cases[2];
        assert_eq!(snake.skill.as_deref(), Some("other"));
        assert!(snake.steps.is_empty());
        let flow_case = &suite.cases[3];
        assert_eq!(flow_case.flow.as_deref(), Some("flows/login.yaml"));
        assert_eq!(flow_case.assertions, vec!["assert_visible:Home"]);
        assert!(flow_case.skill.is_none());
    }

    struct FakeBackend {
        state: ScreenState,
        responses: VecDeque<bool>,
        calls: Vec<String>,
    }

    impl FakeBackend {
        fn new(responses: Vec<bool>) -> Self {
            Self {
                state: ScreenState {
                    package_name: String::new(),
                    screen_width: 0,
                    screen_height: 0,
                    nodes: Vec::new(),
                    truncated_count: 0,
                },
                responses: responses.into(),
                calls: Vec::new(),
            }
        }
    }

    impl PlanBackend for FakeBackend {
        fn act(
            &mut self,
            steps: &[String],
            _fast_batch: bool,
            _verbose: bool,
            _recover: bool,
        ) -> Result<BatchResult, String> {
            let step = steps.first().cloned().unwrap_or_default();
            self.calls.push(step);
            let ok = self.responses.pop_front().unwrap_or(true);
            Ok(BatchResult {
                ok,
                outcomes: vec![json!({
                    "ok": ok,
                    "error": if ok { Value::Null } else { json!("Element not found") }
                })],
                diff_text: String::new(),
                body: json!({"ok": ok}),
            })
        }

        fn state(&mut self) -> Result<ScreenState, String> {
            Ok(self.state.clone())
        }

        fn dump(&mut self) -> Result<String, String> {
            Ok(String::new())
        }
    }

    struct StaticFallback {
        steps: Vec<String>,
    }

    impl crate::compile::FallbackHandler for StaticFallback {
        fn recover(&mut self, _ctx: &Value) -> Result<Option<Vec<String>>, String> {
            Ok(Some(self.steps.clone()))
        }
    }

    #[test]
    fn run_skill_helper_replays_with_params_and_updates_stats() {
        let mut skill = crate::compile::compile_skill(
            "login",
            "com.app",
            &[
                "fill:edit:Email=$email".to_string(),
                "click:btn:Login".to_string(),
            ],
            &[],
            None,
            None,
            1,
        )
        .unwrap();
        let mut opts = crate::compile::ReplayOptions {
            auto_dismiss: false,
            ..Default::default()
        };
        opts.params.insert("email".into(), "qa@example.com".into());
        let mut backend = FakeBackend::new(vec![true, true]);
        let mut fallback = crate::compile::NoFallback;
        let summary =
            run_skill_case_with_backend(&mut backend, &mut skill, &opts, &mut fallback).unwrap();
        assert!(summary.ok, "{summary:?}");
        assert_eq!(summary.actions, 2);
        assert_eq!(summary.llm_calls, 0);
        assert!(summary.healed.is_empty());
        assert_eq!(skill.stats.attempts, 1);
        assert_eq!(skill.stats.successes, 1);
        assert_eq!(backend.calls.len(), 2);
        assert!(
            backend.calls[0].contains("qa@example.com"),
            "{:?}",
            backend.calls
        );
    }

    #[test]
    fn run_skill_helper_reports_handoff_without_fallback() {
        let mut skill = crate::compile::compile_skill(
            "login",
            "com.app",
            &["click:btn:Login".to_string()],
            &[],
            None,
            None,
            1,
        )
        .unwrap();
        let opts = crate::compile::ReplayOptions {
            auto_dismiss: false,
            ..Default::default()
        };
        let mut backend = FakeBackend::new(vec![false]);
        let mut fallback = crate::compile::NoFallback;
        let summary =
            run_skill_case_with_backend(&mut backend, &mut skill, &opts, &mut fallback).unwrap();
        assert!(!summary.ok);
        assert!(
            summary
                .error
                .as_deref()
                .unwrap_or("")
                .contains("no LLM fallback"),
            "{summary:?}"
        );
        assert_eq!(summary.actions, 0);
        assert_eq!(skill.stats.attempts, 1);
        assert_eq!(skill.stats.failures, 1);
    }

    #[test]
    fn run_skill_helper_records_healed_recovery() {
        let mut skill = crate::compile::compile_skill(
            "login",
            "com.app",
            &["click:btn:Login".to_string()],
            &[],
            None,
            None,
            1,
        )
        .unwrap();
        let opts = crate::compile::ReplayOptions {
            auto_dismiss: false,
            ..Default::default()
        };
        let mut backend = FakeBackend::new(vec![false, true]);
        let mut fallback = StaticFallback {
            steps: vec!["click:btn:Recovered".into()],
        };
        let summary =
            run_skill_case_with_backend(&mut backend, &mut skill, &opts, &mut fallback).unwrap();
        assert!(summary.ok, "{summary:?}");
        assert_eq!(summary.llm_calls, 1);
        assert_eq!(summary.actions, 1);
        assert_eq!(summary.healed.len(), 1);
        assert_eq!(skill.versions.len(), 2);
        assert!(
            backend.calls.iter().any(|c| c.contains("Recovered")),
            "{:?}",
            backend.calls
        );
    }

    #[test]
    fn fallback_handlers_are_constructible() {
        let mut none = crate::compile::NoFallback;
        assert!(!crate::compile::FallbackHandler::configured(&none));
        let command = crate::compile::CommandFallback {
            command: "true".to_string(),
        };
        assert_eq!(command.command, "true");
        let ctx = json!({});
        let recovered = crate::compile::FallbackHandler::recover(&mut none, &ctx).unwrap();
        assert!(recovered.is_none());
    }
}
