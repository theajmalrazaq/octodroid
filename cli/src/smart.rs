// Unseen-task helpers: intent-based smart steps + bounded recovery loop.
// Runs in the Rust CLI against the phone bridge; no extra phone bridge or host server.

use crate::ui::{self, UiNode};
use serde_json::{json, Value};
use std::env;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum SmartStep {
    Click(String),
    Fill { query: String, text: String },
    Wait(String),
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

pub fn parse_smart_step(step: &str) -> Result<Option<SmartStep>, String> {
    let t = step.trim();
    if let Some(rest) = strip_prefix_ci(t, "smart_click:") {
        let query = rest.trim().to_string();
        if query.is_empty() {
            return Err("smart_click requires a query".to_string());
        }
        return Ok(Some(SmartStep::Click(query)));
    }
    if let Some(rest) = strip_prefix_ci(t, "smart_wait:") {
        let query = rest.trim().to_string();
        if query.is_empty() {
            return Err("smart_wait requires a query".to_string());
        }
        return Ok(Some(SmartStep::Wait(query)));
    }
    if let Some(rest) = strip_prefix_ci(t, "smart_fill:") {
        let trimmed = rest.trim();
        let Some((query, text)) = trimmed.split_once('=') else {
            return Err("smart_fill requires <query>=<text>".to_string());
        };
        let query = query.trim().to_string();
        if query.is_empty() {
            return Err("smart_fill requires a non-empty query".to_string());
        }
        return Ok(Some(SmartStep::Fill {
            query,
            text: text.to_string(),
        }));
    }
    Ok(None)
}

fn env_usize(name: &str, default: usize) -> usize {
    env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(default)
}

fn env_u64(name: &str, default: u64) -> u64 {
    env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default)
}

fn smart_scroll_plan() -> Vec<&'static str> {
    let n = env_usize("OCTODROID_SMART_SCROLLS", 2).min(8);
    vec!["down"; n]
}

fn recover_scroll_plan() -> Vec<&'static str> {
    let n = env_usize("OCTODROID_RECOVER_SCROLLS", 4).min(8);
    let base = ["down", "down", "up", "up", "up", "up", "down", "down"];
    base.iter().take(n).copied().collect()
}

struct ActBatch {
    body: Value,
    outcomes: Vec<Value>,
    diff_text: String,
    ok: bool,
}

fn post_act_actions(
    url: &str,
    token: &str,
    action_jsons: &[String],
    fast_batch: bool,
    verbose: bool,
) -> Result<ActBatch, String> {
    let payload = format!(
        "{{\"actions\":[{}],\"fastBatch\":{},\"verbose\":{}}}",
        action_jsons.join(","),
        fast_batch,
        verbose
    );
    let (status, body_raw) = crate::http_request(url, token, "POST", "/act", Some(&payload))?;
    let body = serde_json::from_str::<Value>(&body_raw).unwrap_or_else(|_| {
        json!({
            "ok": false,
            "error": format!("HTTP {status}: {}", body_raw.chars().take(300).collect::<String>())
        })
    });
    let outcomes = body
        .get("outcomes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let diff_text = body
        .get("diffText")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let ok = status < 400 && body.get("ok").and_then(Value::as_bool).unwrap_or(false);
    Ok(ActBatch {
        body,
        outcomes,
        diff_text,
        ok,
    })
}

fn synthetic_outcome(
    action: &str,
    ok: bool,
    error: Option<&str>,
    matched_node_id: Option<u32>,
    settled_by: &str,
    captured: Option<&str>,
) -> Value {
    json!({
        "ok": ok,
        "action": action,
        "error": error,
        "matchedNodeId": matched_node_id,
        "settledBy": settled_by,
        "diffText": "",
        "capturedValue": captured,
        "ocrFallbackUsed": false,
        "timings": {"resolveMs": 0, "dispatchMs": 0, "settleMs": 0, "diffMs": 0, "totalMs": 0}
    })
}

fn diagnostics_for(
    state: &ui::ScreenState,
    candidates: &[ui::Candidate],
    message: Option<&str>,
    ambiguous: bool,
    extra: Value,
) -> Value {
    let mut d = json!({
        "packageName": state.package_name,
        "screenWidth": state.screen_width,
        "screenHeight": state.screen_height,
        "ambiguous": ambiguous,
        "candidates": ui::candidates_json(candidates, 5),
        "hint": "Use `octodroid find <text>`, `octodroid ui --json`, or `octodroid ocr` to disambiguate."
    });
    if let Some(msg) = message {
        if !msg.is_empty() {
            d["fuzzyMessage"] = json!(msg);
        }
    }
    if let (Some(obj), Value::Object(extra_obj)) = (d.as_object_mut(), extra) {
        for (k, v) in extra_obj {
            obj.insert(k, v);
        }
    }
    d
}

fn outcome_ok(outcome: &Value) -> bool {
    outcome.get("ok").and_then(Value::as_bool).unwrap_or(false)
}

fn execute_smart_step(
    url: &str,
    token: &str,
    step: &SmartStep,
    fast_batch: bool,
    verbose: bool,
) -> Result<(Value, Option<Value>), String> {
    match step {
        SmartStep::Wait(query) => execute_smart_wait(url, token, query),
        SmartStep::Click(query) => execute_smart_action(
            url,
            token,
            query,
            None,
            None,
            &smart_scroll_plan(),
            fast_batch,
            verbose,
        ),
        SmartStep::Fill { query, text } => execute_smart_action(
            url,
            token,
            query,
            Some(text.as_str()),
            Some("edit"),
            &smart_scroll_plan(),
            fast_batch,
            verbose,
        ),
    }
}

fn execute_smart_wait(
    url: &str,
    token: &str,
    query: &str,
) -> Result<(Value, Option<Value>), String> {
    let wait_ms = env_u64("OCTODROID_SMART_WAIT_MS", 5000).clamp(200, 60_000);
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let spec = ui::parse_query_spec(query);
    let forced_role = if spec.role.is_empty() {
        None
    } else {
        Some(spec.role.as_str())
    };
    let (last_state, last_cands, last_message) = loop {
        let state = ui::fetch_state(url, token)?;
        let selection = ui::select_candidate(
            query,
            forced_role,
            &state.nodes,
            state.screen_width,
            state.screen_height,
            ui::DEFAULT_MIN_SCORE,
        );
        let top = selection.candidates.first().cloned();
        let present = selection.candidate.is_some()
            || top
                .as_ref()
                .map(|c| c.score >= ui::DEFAULT_MIN_SCORE)
                .unwrap_or(false);
        if present {
            let hit = selection.candidate.clone().or(top.clone());
            let mut outcome = synthetic_outcome(
                "smart_wait",
                true,
                None,
                hit.as_ref().map(|c| c.node_id),
                "cli_fuzzy",
                hit.as_ref().map(|c| c.label.as_str()),
            );
            if let (Some(obj), Some(c)) = (outcome.as_object_mut(), hit.as_ref()) {
                obj.insert("resolvedBy".to_string(), json!("cli_fuzzy"));
                obj.insert("resolvedLabel".to_string(), json!(c.label));
                obj.insert("resolvedScore".to_string(), json!(c.score));
                obj.insert("resolvedNodeId".to_string(), json!(c.node_id));
                if selection.ambiguous {
                    obj.insert("ambiguous".to_string(), json!(true));
                }
            }
            return Ok((outcome, None));
        }
        if Instant::now() >= deadline {
            break (state, selection.candidates, selection.message);
        }
        thread::sleep(Duration::from_millis(120));
    };
    let mut err = format!("Timed out after {wait_ms}ms waiting for '{}'", query);
    if let Some(top) = last_cands.first() {
        err.push_str(&format!(
            "; best #{} '{}' ({:.2})",
            top.node_id, top.label, top.score
        ));
    } else if !last_message.is_empty() {
        err.push_str(&format!("; {last_message}"));
    }
    let outcome = synthetic_outcome("smart_wait", false, Some(&err), None, "cli_fuzzy", None);
    let diagnostics = Some(diagnostics_for(
        &last_state,
        &last_cands,
        Some(&last_message),
        false,
        json!({"waitMs": wait_ms}),
    ));
    Ok((outcome, diagnostics))
}

fn diagnostics_for_failure_state(
    last_state: &Option<ui::ScreenState>,
    last_cands: &[ui::Candidate],
    message: &str,
    ambiguous: bool,
    extra: Value,
) -> Option<Value> {
    last_state
        .as_ref()
        .map(|st| diagnostics_for(st, last_cands, Some(message), ambiguous, extra))
}

#[allow(clippy::too_many_arguments)]
fn execute_smart_action(
    url: &str,
    token: &str,
    query: &str,
    fill_text: Option<&str>,
    default_role: Option<&str>,
    scroll_plan: &[&'static str],
    fast_batch: bool,
    verbose: bool,
) -> Result<(Value, Option<Value>), String> {
    let spec = ui::parse_query_spec(query);
    let role_opt: Option<String> = if !spec.role.is_empty() {
        Some(spec.role.clone())
    } else {
        default_role.map(str::to_string)
    };
    let action_name = if fill_text.is_some() {
        "smart_fill"
    } else {
        "smart_click"
    };
    let mut tried_scrolls: Vec<&'static str> = Vec::new();
    let mut last_state: Option<ui::ScreenState> = None;
    let mut last_cands: Vec<ui::Candidate> = Vec::new();
    let mut last_message = String::new();
    let mut last_ambiguous = false;

    for attempt in 0..=scroll_plan.len() {
        let state = ui::fetch_state(url, token)?;
        let mut selection = ui::select_candidate(
            query,
            role_opt.as_deref(),
            &state.nodes,
            state.screen_width,
            state.screen_height,
            ui::DEFAULT_MIN_SCORE,
        );
        if selection.candidate.is_none()
            && !selection.ambiguous
            && fill_text.is_some()
            && role_opt.as_deref() == Some("edit")
        {
            // Some custom text fields aren't marked editable; retry without role filter.
            let fallback = ui::select_candidate(
                query,
                None,
                &state.nodes,
                state.screen_width,
                state.screen_height,
                ui::DEFAULT_MIN_SCORE,
            );
            if fallback.candidate.is_some() {
                selection = fallback;
            }
        }

        if let Some(cand) = selection.candidate.clone() {
            let action_step = match fill_text {
                Some(text) => format!("fill:#{}={}", cand.node_id, text),
                None => format!("click:#{}", cand.node_id),
            };
            let action_json = crate::step_to_action_json(&action_step)?;
            let batch = post_act_actions(url, token, &[action_json], fast_batch, verbose)?;
            let mut outcome = batch.outcomes.first().cloned().unwrap_or_else(|| {
                let err = batch
                    .body
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("No outcome from phone");
                synthetic_outcome(
                    if fill_text.is_some() { "fill" } else { "click" },
                    false,
                    Some(err),
                    Some(cand.node_id),
                    "cli_fuzzy",
                    None,
                )
            });
            if outcome_ok(&outcome) {
                if let Some(obj) = outcome.as_object_mut() {
                    obj.insert("resolvedBy".to_string(), json!("cli_fuzzy"));
                    obj.insert("resolvedLabel".to_string(), json!(cand.label));
                    obj.insert("resolvedScore".to_string(), json!(cand.score));
                    obj.insert("resolvedNodeId".to_string(), json!(cand.node_id));
                }
                return Ok((outcome, None));
            }
            let base_err = outcome
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("action failed")
                .to_string();
            if let Some(obj) = outcome.as_object_mut() {
                obj.insert(
                    "error".to_string(),
                    json!(format!(
                        "Resolved '{}' -> #{} '{}' ({:.2}) but action failed: {}",
                        query, cand.node_id, cand.label, cand.score, base_err
                    )),
                );
            }
            let diag = diagnostics_for(
                &state,
                &selection.candidates,
                Some(&selection.message),
                false,
                json!({"triedScrolls": tried_scrolls}),
            );
            return Ok((outcome, Some(diag)));
        }

        last_message = selection.message.clone();
        last_cands = selection.candidates.clone();
        last_ambiguous = selection.ambiguous;
        last_state = Some(state);

        if selection.ambiguous {
            break;
        }
        if let Some(dir) = scroll_plan.get(attempt).copied() {
            tried_scrolls.push(dir);
            let scroll_json = crate::step_to_action_json(&format!("scroll:{dir}"))?;
            let _ = post_act_actions(url, token, &[scroll_json], true, false)?;
        }
    }

    let mut err = if last_message.is_empty() {
        format!(
            "{} could not find a matching element for '{}'",
            action_name, query
        )
    } else {
        last_message.clone()
    };
    if let Some(top) = last_cands.first() {
        if !err.contains(&top.label) {
            err.push_str(&format!(
                "; best #{} '{}' ({:.2})",
                top.node_id, top.label, top.score
            ));
        }
    }
    let mut outcome = synthetic_outcome(action_name, false, Some(&err), None, "cli_fuzzy", None);
    if let Some(top) = last_cands.first() {
        if let Some(obj) = outcome.as_object_mut() {
            obj.insert("bestNodeId".to_string(), json!(top.node_id));
            obj.insert("bestScore".to_string(), json!(top.score));
        }
    }
    let diagnostics = diagnostics_for_failure_state(
        &last_state,
        &last_cands,
        &last_message,
        last_ambiguous,
        json!({"triedScrolls": tried_scrolls}),
    );
    Ok((outcome, diagnostics))
}

#[derive(Debug, Clone)]
enum RecoverKind {
    Click(String),
    Fill { query: String, text: String },
    WaitFor(String),
}

impl RecoverKind {
    fn query(&self) -> &str {
        match self {
            RecoverKind::Click(q) | RecoverKind::WaitFor(q) => q,
            RecoverKind::Fill { query, .. } => query,
        }
    }
    fn action_name(&self) -> &'static str {
        match self {
            RecoverKind::Click(_) => "click",
            RecoverKind::Fill { .. } => "fill",
            RecoverKind::WaitFor(_) => "wait_for",
        }
    }
}

fn has_spatial_op(selector: &str) -> bool {
    let lower = selector.to_lowercase();
    ["below:", "above:", "left-of:", "right-of:", "near:"]
        .iter()
        .any(|op| lower.contains(op))
}

fn parse_recover_step(step: &str) -> Option<RecoverKind> {
    let trimmed = step.trim();
    let (verb, arg) = trimmed.split_once(':')?;
    let verb = verb.trim().to_lowercase();
    let arg = arg.trim();
    match verb.as_str() {
        "click" => {
            if arg.is_empty()
                || arg.starts_with('#')
                || arg.to_lowercase().starts_with("id:")
                || has_spatial_op(arg)
            {
                return None;
            }
            Some(RecoverKind::Click(arg.to_string()))
        }
        "fill" => {
            let (sel, text) = arg.split_once('=')?;
            let sel = sel.trim();
            if sel.is_empty()
                || sel.starts_with('#')
                || sel.to_lowercase().starts_with("id:")
                || has_spatial_op(sel)
            {
                return None;
            }
            Some(RecoverKind::Fill {
                query: sel.to_string(),
                text: text.to_string(),
            })
        }
        "wait_for" | "wait_text" => {
            if arg.is_empty() || has_spatial_op(arg) {
                return None;
            }
            Some(RecoverKind::WaitFor(arg.to_string()))
        }
        "smart_click" => {
            if arg.is_empty() || arg.starts_with('#') || has_spatial_op(arg) {
                return None;
            }
            Some(RecoverKind::Click(arg.to_string()))
        }
        "smart_fill" => {
            let (sel, text) = arg.split_once('=')?;
            let sel = sel.trim();
            if sel.is_empty() || sel.starts_with('#') || has_spatial_op(sel) {
                return None;
            }
            Some(RecoverKind::Fill {
                query: sel.to_string(),
                text: text.to_string(),
            })
        }
        "smart_wait" => {
            if arg.is_empty() {
                return None;
            }
            Some(RecoverKind::WaitFor(arg.to_string()))
        }
        _ => None,
    }
}

/// Safe negative/neutral dialog buttons only. Never auto-click affirmative
/// actions such as "Allow", "While using the app", "Only this time", "Continue"
/// or "Accept" on a permission/grant dialog.
const RECOVERY_DIALOG_LABELS: &[&str] = &[
    "Don't allow",
    "Deny",
    "Not now",
    "No thanks",
    "Maybe later",
    "Later",
    "Cancel",
    "Close app",
    "Dismiss",
    "Got it",
    "Skip",
    "Wait",
    "OK",
];

fn normalize_dialog_label(raw: &str) -> String {
    raw.trim()
        .to_lowercase()
        .replace(['\u{2019}', '\u{2018}'], "'")
}

fn is_dialog_package(pkg: &str) -> bool {
    let p = pkg.trim().to_lowercase();
    p == "android"
        || p.contains("permissioncontroller")
        || p.contains("packageinstaller")
        || p.contains("systemui")
        || p.contains("com.google.android.gms")
}

pub(crate) fn dialog_context_present(state: &ui::ScreenState) -> bool {
    if is_dialog_package(&state.package_name) {
        return true;
    }
    let combined = normalize_dialog_label(
        &state
            .nodes
            .iter()
            .map(|n| format!("{} {}", n.label, n.desc))
            .collect::<Vec<_>>()
            .join(" "),
    );
    let permission_dialog = combined.contains("allow")
        && (combined.contains("access")
            || combined.contains("while using the app")
            || combined.contains("only this time"));
    let crash_dialog = combined.contains("keeps stopping")
        || combined.contains("isn't responding")
        || combined.contains("isn\u{2019}t responding");
    permission_dialog || crash_dialog
}

pub(crate) fn detect_dialog_button(state: &ui::ScreenState, target_query: &str) -> Option<UiNode> {
    if !dialog_context_present(state) {
        return None;
    }
    let target = normalize_dialog_label(target_query);
    for wanted in RECOVERY_DIALOG_LABELS {
        let wanted_norm = normalize_dialog_label(wanted);
        for node in &state.nodes {
            let label = if !node.label.is_empty() {
                node.label.trim()
            } else {
                node.desc.trim()
            };
            if label.is_empty() {
                continue;
            }
            let label_norm = normalize_dialog_label(label);
            if label_norm == target {
                continue;
            }
            if label_norm == wanted_norm {
                return Some(node.clone());
            }
        }
    }
    None
}

fn recovery_failure(
    kind: &RecoverKind,
    error: &str,
    tried_scrolls: &[&'static str],
    auto_dismissed: &Option<String>,
) -> (Value, Option<Value>) {
    let outcome = synthetic_outcome(
        kind.action_name(),
        false,
        Some(error),
        None,
        "cli_fuzzy_recovery",
        None,
    );
    let _ = (tried_scrolls, auto_dismissed);
    (outcome, None)
}

#[allow(clippy::too_many_arguments)]
fn recover_failed_step(
    url: &str,
    token: &str,
    original_step: &str,
    fast_batch: bool,
    verbose: bool,
) -> Result<(Option<Value>, Option<Value>), String> {
    let Some(kind) = parse_recover_step(original_step) else {
        return Ok((None, None));
    };
    let spec = ui::parse_query_spec(kind.query());
    let role_opt: Option<String> = match &kind {
        RecoverKind::Fill { .. } => {
            if spec.role.is_empty() {
                Some("edit".to_string())
            } else {
                Some(spec.role.clone())
            }
        }
        _ => {
            if spec.role.is_empty() {
                None
            } else {
                Some(spec.role.clone())
            }
        }
    };

    let mut initial_state = ui::fetch_state(url, token)?;
    let mut auto_dismissed: Option<String> = None;
    let mut tried_scrolls: Vec<&'static str> = Vec::new();

    if let Some(dialog_node) = detect_dialog_button(&initial_state, kind.query()) {
        let dismiss_json = crate::step_to_action_json("dismiss")?;
        if let Ok(batch) = post_act_actions(url, token, &[dismiss_json], true, false) {
            if batch.ok {
                auto_dismissed = Some(if dialog_node.label.is_empty() {
                    dialog_node.desc.clone()
                } else {
                    dialog_node.label.clone()
                });
                if let Ok(fresh) = ui::fetch_state(url, token) {
                    initial_state = fresh;
                }
            }
        }
    }

    let scroll_plan = recover_scroll_plan();
    let mut last_state = initial_state;
    let mut last_cands: Vec<ui::Candidate> = Vec::new();
    let mut last_message = String::new();
    let mut last_ambiguous = false;

    for attempt in 0..=scroll_plan.len() {
        let state = if attempt == 0 {
            last_state.clone()
        } else {
            ui::fetch_state(url, token)?
        };
        let mut selection = ui::select_candidate(
            kind.query(),
            role_opt.as_deref(),
            &state.nodes,
            state.screen_width,
            state.screen_height,
            ui::DEFAULT_MIN_SCORE,
        );
        if selection.candidate.is_none()
            && !selection.ambiguous
            && matches!(kind, RecoverKind::Fill { .. })
            && role_opt.as_deref() == Some("edit")
        {
            let fallback = ui::select_candidate(
                kind.query(),
                None,
                &state.nodes,
                state.screen_width,
                state.screen_height,
                ui::DEFAULT_MIN_SCORE,
            );
            if fallback.candidate.is_some() {
                selection = fallback;
            }
        }

        if let Some(cand) = selection.candidate.clone() {
            let action_name = kind.action_name();
            if matches!(kind, RecoverKind::WaitFor(_)) {
                let mut outcome = synthetic_outcome(
                    action_name,
                    true,
                    None,
                    Some(cand.node_id),
                    "cli_fuzzy_recovery",
                    Some(&cand.label),
                );
                if let Some(obj) = outcome.as_object_mut() {
                    obj.insert("recoveredFrom".to_string(), json!(original_step));
                    obj.insert("resolvedBy".to_string(), json!("cli_fuzzy_recovery"));
                    obj.insert("resolvedLabel".to_string(), json!(cand.label));
                    obj.insert("resolvedScore".to_string(), json!(cand.score));
                    obj.insert("resolvedNodeId".to_string(), json!(cand.node_id));
                    obj.insert("autoDismissed".to_string(), json!(auto_dismissed));
                    obj.insert("triedScrolls".to_string(), json!(tried_scrolls));
                }
                return Ok((Some(outcome), None));
            }
            let action_step = match &kind {
                RecoverKind::Fill { text, .. } => format!("fill:#{}={}", cand.node_id, text),
                _ => format!("click:#{}", cand.node_id),
            };
            let action_json = crate::step_to_action_json(&action_step)?;
            let batch = post_act_actions(url, token, &[action_json], fast_batch, verbose)?;
            let mut outcome = batch.outcomes.first().cloned().unwrap_or_else(|| {
                synthetic_outcome(
                    action_name,
                    false,
                    Some(
                        batch
                            .body
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("No outcome from phone"),
                    ),
                    Some(cand.node_id),
                    "cli_fuzzy_recovery",
                    None,
                )
            });
            if let Some(obj) = outcome.as_object_mut() {
                obj.insert("recoveredFrom".to_string(), json!(original_step));
                obj.insert("resolvedBy".to_string(), json!("cli_fuzzy_recovery"));
                obj.insert("resolvedLabel".to_string(), json!(cand.label));
                obj.insert("resolvedScore".to_string(), json!(cand.score));
                obj.insert("resolvedNodeId".to_string(), json!(cand.node_id));
                obj.insert("autoDismissed".to_string(), json!(auto_dismissed));
                obj.insert("triedScrolls".to_string(), json!(tried_scrolls));
            }
            if outcome_ok(&outcome) {
                return Ok((Some(outcome), None));
            }
            let base_err = outcome
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("recovery action failed")
                .to_string();
            if let Some(obj) = outcome.as_object_mut() {
                obj.insert(
                    "error".to_string(),
                    json!(format!(
                        "Recovered '{}' -> #{} '{}' ({:.2}) but action failed: {}",
                        original_step, cand.node_id, cand.label, cand.score, base_err
                    )),
                );
            }
            let diag = diagnostics_for(
                &state,
                &selection.candidates,
                Some(&selection.message),
                false,
                json!({"triedScrolls": tried_scrolls, "autoDismissed": auto_dismissed}),
            );
            return Ok((Some(outcome), Some(diag)));
        }

        last_message = selection.message.clone();
        last_cands = selection.candidates.clone();
        last_ambiguous = selection.ambiguous;
        last_state = state;

        if selection.ambiguous {
            break;
        }
        if let Some(dir) = scroll_plan.get(attempt).copied() {
            tried_scrolls.push(dir);
            let scroll_json = crate::step_to_action_json(&format!("scroll:{dir}"))?;
            let _ = post_act_actions(url, token, &[scroll_json], true, false)?;
        }
    }

    let mut err = if last_message.is_empty() {
        format!("Could not recover '{}'", original_step)
    } else {
        last_message.clone()
    };
    if let Some(top) = last_cands.first() {
        err.push_str(&format!(
            "; best #{} '{}' ({:.2})",
            top.node_id, top.label, top.score
        ));
    }
    let (outcome, _) = recovery_failure(&kind, &err, &tried_scrolls, &auto_dismissed);
    let diagnostics = diagnostics_for_failure_state(
        &Some(last_state),
        &last_cands,
        &last_message,
        last_ambiguous,
        json!({"triedScrolls": tried_scrolls, "autoDismissed": auto_dismissed}),
    );
    Ok((Some(outcome), diagnostics))
}

fn recovery_summary(step: &str, outcome: &Value) -> Value {
    json!({
        "step": step,
        "via": outcome.get("resolvedBy").and_then(Value::as_str).unwrap_or("cli_fuzzy_recovery"),
        "nodeId": outcome.get("resolvedNodeId").or_else(|| outcome.get("matchedNodeId")).cloned().unwrap_or(Value::Null),
        "label": outcome.get("resolvedLabel").cloned().unwrap_or(Value::Null),
        "score": outcome.get("resolvedScore").cloned().unwrap_or(Value::Null),
        "autoDismissed": outcome.get("autoDismissed").cloned().unwrap_or(Value::Null),
        "triedScrolls": outcome.get("triedScrolls").cloned().unwrap_or(Value::Null),
    })
}

pub fn execute_custom_do(
    url: &str,
    token: &str,
    steps: &[String],
    fast_batch: bool,
    verbose: bool,
    recover: bool,
) -> Result<(bool, Value), String> {
    let mut outcomes: Vec<Value> = Vec::new();
    let mut recoveries: Vec<Value> = Vec::new();
    let mut diagnostics: Option<Value> = None;
    let mut final_diff = String::new();
    let mut overall_ok = true;
    let mut i = 0usize;

    while i < steps.len() {
        let step = &steps[i];
        if let Some(smart) = parse_smart_step(step)? {
            let (outcome, diag) = execute_smart_step(url, token, &smart, fast_batch, verbose)?;
            if diag.is_some() {
                diagnostics = diag;
            }
            if outcome_ok(&outcome) {
                outcomes.push(outcome);
                i += 1;
                continue;
            }
            if !recover {
                outcomes.push(outcome);
                overall_ok = false;
                break;
            }
            let (recovered_outcome, rdiag) =
                recover_failed_step(url, token, step, fast_batch, verbose)?;
            if rdiag.is_some() {
                diagnostics = rdiag;
            }
            match recovered_outcome {
                Some(out) if outcome_ok(&out) => {
                    recoveries.push(recovery_summary(step, &out));
                    outcomes.push(out);
                    i += 1;
                    continue;
                }
                Some(out) => {
                    outcomes.push(out);
                    overall_ok = false;
                    break;
                }
                None => {
                    outcomes.push(outcome);
                    overall_ok = false;
                    break;
                }
            }
        }

        let start = i;
        let mut chunk_steps: Vec<String> = Vec::new();
        let mut chunk_jsons: Vec<String> = Vec::new();
        while i < steps.len() && parse_smart_step(&steps[i])?.is_none() {
            chunk_steps.push(steps[i].clone());
            chunk_jsons.push(crate::step_to_action_json(&steps[i])?);
            i += 1;
        }
        let batch = post_act_actions(url, token, &chunk_jsons, fast_batch, verbose)?;
        if !batch.diff_text.is_empty() {
            final_diff = batch.diff_text.clone();
        }
        if batch.ok && batch.outcomes.len() >= chunk_steps.len() {
            outcomes.extend(batch.outcomes);
            continue;
        }
        if batch.ok && batch.outcomes.len() < chunk_steps.len() {
            outcomes.extend(batch.outcomes);
            overall_ok = false;
            diagnostics = Some(json!({
                "hint": "Phone returned fewer outcomes than actions (overlay cancelled or action skipped).",
                "expected": chunk_steps.len(),
                "received": outcomes.len()
            }));
            break;
        }
        if batch.outcomes.is_empty() {
            let err = batch
                .body
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Action batch failed without outcomes");
            outcomes.push(synthetic_outcome(
                "batch",
                false,
                Some(err),
                None,
                "http",
                None,
            ));
            diagnostics = Some(json!({"phoneResponse": batch.body}));
            overall_ok = false;
            break;
        }

        let failed_offset = batch.outcomes.len() - 1;
        let failed_step_index = start + failed_offset;
        for out in &batch.outcomes[..failed_offset] {
            outcomes.push(out.clone());
        }
        let failed_outcome = batch.outcomes[failed_offset].clone();
        let failed_step = chunk_steps[failed_offset].clone();
        if !recover {
            outcomes.push(failed_outcome);
            overall_ok = false;
            break;
        }

        let (recovered_outcome, diag) =
            recover_failed_step(url, token, &failed_step, fast_batch, verbose)?;
        if diag.is_some() {
            diagnostics = diag;
        }
        match recovered_outcome {
            Some(outcome) if outcome_ok(&outcome) => {
                recoveries.push(recovery_summary(&failed_step, &outcome));
                outcomes.push(outcome);
                i = failed_step_index + 1;
                continue;
            }
            Some(outcome) => {
                outcomes.push(outcome);
                overall_ok = false;
                break;
            }
            None => {
                outcomes.push(failed_outcome);
                overall_ok = false;
                break;
            }
        }
    }

    if let Ok((status, body)) = crate::http_request(url, token, "GET", "/dump", None) {
        if status == 200 && !body.trim().is_empty() {
            final_diff = body;
        }
    }

    let all_outcomes_ok = !outcomes.is_empty() && outcomes.iter().all(outcome_ok);
    let ok = overall_ok && all_outcomes_ok;
    let mut response = json!({
        "ok": ok,
        "outcomes": outcomes,
        "diffText": final_diff,
    });
    if !recoveries.is_empty() {
        response["recoveries"] = Value::Array(recoveries);
    }
    if !ok {
        if let Some(diag) = diagnostics {
            response["diagnostics"] = diag;
        }
    }
    Ok((ok, response))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_smart_steps() {
        assert!(matches!(
            parse_smart_step("smart_click:Optimize now").unwrap(),
            Some(SmartStep::Click(q)) if q == "Optimize now"
        ));
        assert!(matches!(
            parse_smart_step("SMART_FILL:edit:Search=hello = world").unwrap(),
            Some(SmartStep::Fill { query, text }) if query == "edit:Search" && text == "hello = world"
        ));
        assert!(matches!(
            parse_smart_step("smart_wait:Download complete").unwrap(),
            Some(SmartStep::Wait(q)) if q == "Download complete"
        ));
        assert!(parse_smart_step("smart_fill:missing_equals").is_err());
        assert!(parse_smart_step("click:Save").unwrap().is_none());
        assert!(parse_smart_step("smart_click_extra:Save")
            .unwrap()
            .is_none());
    }

    #[test]
    fn parses_only_recoverable_failed_steps() {
        assert!(matches!(
            parse_recover_step("click:Optimize now"),
            Some(RecoverKind::Click(q)) if q == "Optimize now"
        ));
        assert!(matches!(
            parse_recover_step("click:btn:Save"),
            Some(RecoverKind::Click(q)) if q == "btn:Save"
        ));
        assert!(parse_recover_step("click:#12").is_none());
        assert!(parse_recover_step("click:id:save_a").is_none());
        assert!(parse_recover_step("click:btn:below:Total").is_none());
        assert!(matches!(
            parse_recover_step("fill:edit:Search settings=hello=world"),
            Some(RecoverKind::Fill { query, text }) if query == "edit:Search settings" && text == "hello=world"
        ));
        assert!(matches!(
            parse_recover_step("wait_for:Download complete"),
            Some(RecoverKind::WaitFor(q)) if q == "Download complete"
        ));
        assert!(matches!(
            parse_recover_step("smart_click:Optimize now"),
            Some(RecoverKind::Click(q)) if q == "Optimize now"
        ));
        assert!(matches!(
            parse_recover_step("smart_fill:edit:Search=hello"),
            Some(RecoverKind::Fill { query, text }) if query == "edit:Search" && text == "hello"
        ));
        assert!(matches!(
            parse_recover_step("smart_wait:Download complete"),
            Some(RecoverKind::WaitFor(q)) if q == "Download complete"
        ));
        assert!(parse_recover_step("launch:Settings").is_none());
        assert!(parse_recover_step("scroll_to:Settings").is_none());
        assert!(parse_recover_step("smart_click:#3").is_none());
    }

    #[test]
    fn detects_system_dialog_buttons() {
        // A permission dialog must always choose the safe negative button,
        // never "While using the app" / "Allow".
        let st = ui::ScreenState {
            package_name: "com.google.android.permissioncontroller".into(),
            screen_width: 1080,
            screen_height: 2400,
            nodes: vec![
                UiNode {
                    id: 1,
                    label: "Allow Camera to access this device’s location?".into(),
                    clickable: false,
                    ..Default::default()
                },
                UiNode {
                    id: 2,
                    label: "While using the app".into(),
                    clickable: true,
                    ..Default::default()
                },
                UiNode {
                    id: 3,
                    label: "Only this time".into(),
                    clickable: true,
                    ..Default::default()
                },
                UiNode {
                    id: 4,
                    label: "Don’t allow".into(),
                    clickable: true,
                    ..Default::default()
                },
            ],
            truncated_count: 0,
        };
        let hit = detect_dialog_button(&st, "Settings").unwrap();
        assert_eq!(hit.label, "Don’t allow");
        assert_eq!(hit.id, 4);
        // If the target itself is the dialog button, do not dismiss it.
        assert!(detect_dialog_button(&st, "Don’t allow").is_none());

        // Affirmative-only permission dialogs are not auto-dismissed.
        let allow_only = ui::ScreenState {
            package_name: "com.google.android.permissioncontroller".into(),
            nodes: vec![
                UiNode {
                    id: 1,
                    label: "Allow access to photos?".into(),
                    ..Default::default()
                },
                UiNode {
                    id: 2,
                    label: "Allow".into(),
                    clickable: true,
                    ..Default::default()
                },
            ],
            screen_width: 1080,
            screen_height: 2400,
            truncated_count: 0,
        };
        assert!(detect_dialog_button(&allow_only, "Settings").is_none());

        // A normal app screen with a "Continue" button is not a system dialog.
        let app = ui::ScreenState {
            package_name: "com.example.app".into(),
            nodes: vec![
                UiNode {
                    id: 1,
                    label: "Continue".into(),
                    clickable: true,
                    ..Default::default()
                },
                UiNode {
                    id: 2,
                    label: "Welcome".into(),
                    ..Default::default()
                },
            ],
            screen_width: 1080,
            screen_height: 2400,
            truncated_count: 0,
        };
        assert!(detect_dialog_button(&app, "Settings").is_none());
    }
}
