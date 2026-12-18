use crate::devices::{load_config_from, pair_file_path, resolve_device_from, ResolvedDevice};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::Path;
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
    #[serde(default, rename = "clearBefore")]
    pub clear_before: bool,
    pub steps: Vec<String>,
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
}

#[derive(Debug, Clone, Serialize)]
pub struct SuiteReport {
    pub suite: String,
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub duration_ms: u128,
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
    for r in &report.results {
        let case_secs = (r.duration_ms as f64) / 1000.0;
        out.push_str(&format!(
            "    <testcase classname=\"{}\" name=\"{}\" time=\"{:.3}\"",
            xml_escape(&r.device),
            xml_escape(&r.name),
            case_secs
        ));
        if r.passed {
            out.push_str("/>\n");
        } else {
            let msg = r.error.as_deref().unwrap_or("Assertion failed");
            out.push_str(">\n");
            out.push_str(&format!(
                "      <failure message=\"{}\">{}</failure>\n",
                xml_escape(msg),
                xml_escape(msg)
            ));
            out.push_str("    </testcase>\n");
        }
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
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{} ms</td><td>{}</td><td>{}</td></tr>\n",
            html_escape(&r.device),
            html_escape(&r.name),
            badge,
            r.duration_ms,
            err,
            shot
        ));
    }
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title>\
         <style>body{{font-family:system-ui,sans-serif;max-width:960px;margin:2rem auto;padding:0 1rem;color:#111}}\
         table{{width:100%;border-collapse:collapse;margin-top:1rem}}\
         th,td{{border:1px solid #e5e7eb;padding:8px 10px;text-align:left;font-size:14px}}\
         th{{background:#f9fafb}}</style></head><body>\
         <h1>{}</h1>\
         <p>Total: <b>{}</b> | Passed: <b style=\"color:#16a34a\">{}</b> | Failed: <b style=\"color:#dc2626\">{}</b> | Duration: <b>{} ms</b></p>\
         <table><thead><tr><th>Device</th><th>Test Case</th><th>Status</th><th>Duration</th><th>Error</th><th>Artifact</th></tr></thead>\
         <tbody>{}</tbody></table></body></html>\n",
        html_escape(&report.suite),
        html_escape(&report.suite),
        report.total,
        report.passed,
        report.failed,
        report.duration_ms,
        rows
    )
}

fn find_ui_match(url: &str, token: &str, selector: &str) -> Result<Option<String>, String> {
    let (status, body) = crate::http_request(url, token, "GET", "/ui", None)?;
    if status >= 400 {
        return Err(format!("GET /ui failed (HTTP {status}): {body}"));
    }
    let val: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| format!("Invalid /ui JSON: {e}"))?;
    let needle = selector.trim().trim_start_matches('#').to_lowercase();
    let empty_vec = Vec::new();
    let nodes = val
        .get("elements")
        .or_else(|| val.get("nodes"))
        .and_then(|v| v.as_array())
        .unwrap_or(&empty_vec);

    for node in nodes {
        let text = node.get("text").and_then(|v| v.as_str()).unwrap_or("");
        let desc = node
            .get("contentDescription")
            .or_else(|| node.get("desc"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let res_id = node
            .get("resourceId")
            .or_else(|| node.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let combined = format!("{text} {desc} {res_id}").to_lowercase();
        if !needle.is_empty() && combined.contains(&needle) {
            let label = if !text.is_empty() {
                text.to_string()
            } else {
                desc.to_string()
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

fn flush_batch(
    url: &str,
    token: &str,
    batch: &[String],
    recover: bool,
) -> Result<(), String> {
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

fn run_case_on_device(
    dev: &ResolvedDevice,
    case: &QaCase,
    recover: bool,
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

    let mut batch: Vec<String> = Vec::new();
    let mut err: Option<String> = None;

    for step in &case.steps {
        if step.starts_with("assert_visible:")
            || step.starts_with("assert_gone:")
            || step.starts_with("assert_text:")
        {
            if let Err(e) = flush_batch(&dev.url, &dev.token, &batch, recover) {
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
        if let Err(e) = flush_batch(&dev.url, &dev.token, &batch, recover) {
            err = Some(e);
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
    }
}

pub fn cmd_test(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    let suite_path = args
        .first()
        .ok_or_else(|| {
            "Usage: octodroid test <suite.json> [--devices d1,d2 | --all-devices] [--junit out.xml] [--html out.html] [--artifacts-dir dir] [--recover]".to_string()
        })?;
    let mut devices_arg: Option<String> = None;
    let mut all_devices = false;
    let mut junit_path: Option<String> = None;
    let mut html_path: Option<String> = None;
    let mut artifacts_dir: Option<String> = None;
    let mut recover = false;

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
            "--recover" => recover = true,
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

    let suite_start = Instant::now();
    let art_path_owned = artifacts_dir.map(std::path::PathBuf::from);
    let mut handles = Vec::new();
    for dev in targets {
        let cases = suite.cases.clone();
        let art = art_path_owned.clone();
        handles.push(thread::spawn(move || {
            let mut out = Vec::with_capacity(cases.len());
            for c in &cases {
                out.push(run_case_on_device(&dev, c, recover, art.as_deref()));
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
        results: all_results,
    };

    if let Some(jp) = junit_path {
        fs::write(&jp, render_junit_xml(&report)).map_err(|e| e.to_string())?;
    }
    if let Some(hp) = html_path {
        fs::write(&hp, render_html_report(&report)).map_err(|e| e.to_string())?;
    }

    println!("{}", serde_json::to_string_pretty(&json!(report)).map_err(|e| e.to_string())?);
    if failed > 0 {
        return Err(format!("{failed} of {total} test case(s) failed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_valid_junit_and_html() {
        let report = SuiteReport {
            suite: "Smoke <Suite>".into(),
            total: 2,
            passed: 1,
            failed: 1,
            duration_ms: 1500,
            results: vec![
                CaseResult {
                    device: "pixel7".into(),
                    name: "Launch".into(),
                    passed: true,
                    duration_ms: 500,
                    error: None,
                    screenshot: None,
                },
                CaseResult {
                    device: "pixel7".into(),
                    name: "Login".into(),
                    passed: false,
                    duration_ms: 1000,
                    error: Some("assert_visible failed: 'Welcome' & more".into()),
                    screenshot: Some("/tmp/fail.jpg".into()),
                },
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
    }
}
