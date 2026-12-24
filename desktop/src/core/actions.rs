//! Deterministic AndroidControl-style action batches.
//!
//! Instead of executing model-authored scripts, the model emits a short JSON action
//! list. Each action is validated, compiled to the phone bridge `/act` schema, and
//! executed fail-fast in one batched HTTP request. This keeps turns predictable and fast
//! while preserving the AndroidControl action space (`click`, `long_press`, `scroll`,
//! `open_app`, `input_text`, `navigate_home`, `navigate_back`, `wait`) plus a few
//! deterministic helpers (`scroll_to`, `wait_for_text`, `dismiss`, `press`).

use super::backend::AgentBackend;
use super::codemode::ActionRecord;
use super::ui::ScreenState;
use serde_json::{json, Value};

pub const MAX_ACTIONS_PER_CALL: usize = 12;

#[derive(Debug, Clone)]
pub enum CompiledOp {
    Device(Value),
    Wait(u64),
}

#[derive(Debug, Clone)]
pub struct CompiledAction {
    pub tool: String,
    pub summary: String,
    pub display: Value,
    pub op: CompiledOp,
}

#[derive(Debug, Clone, Default)]
pub struct BatchOutcome {
    pub ok: bool,
    pub error: Option<String>,
    pub failed_action: Option<String>,
    pub records: Vec<ActionRecord>,
    pub actions_count: u32,
}

fn text_field(raw: &Value, key: &str) -> Option<String> {
    raw.get(key).and_then(Value::as_str).map(|s| s.to_string())
}

fn target_value(raw: &Value) -> Option<String> {
    if let Some(index) = raw.get("index") {
        if let Some(n) = index.as_u64() {
            return Some(format!("#{n}"));
        }
        if let Some(s) = index.as_str() {
            let t = s.trim().trim_start_matches('#');
            if !t.is_empty() {
                return Some(format!("#{t}"));
            }
        }
    }
    match raw.get("target").or_else(|| raw.get("selector")) {
        Some(Value::Number(n)) => Some(format!("#{n}")),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else if t.chars().all(|c| c.is_ascii_digit()) {
                Some(format!("#{t}"))
            } else {
                Some(t.to_string())
            }
        }
        _ => None,
    }
}

fn require_target(raw: &Value, tool: &str) -> Result<String, String> {
    target_value(raw).ok_or_else(|| {
        format!("action '{tool}' requires target (node index like \"#12\" or visible label)")
    })
}

fn number_field(raw: &Value, keys: &[&str]) -> Option<f64> {
    for key in keys {
        if let Some(n) = raw.get(*key).and_then(Value::as_f64) {
            return Some(n);
        }
        if let Some(n) = raw.get(*key).and_then(Value::as_str) {
            if let Ok(parsed) = n.trim().parse::<f64>() {
                return Some(parsed);
            }
        }
    }
    None
}

fn int_field(raw: &Value, keys: &[&str]) -> Option<i64> {
    number_field(raw, keys).map(|n| n.round() as i64)
}

fn compact_target(target: &str) -> String {
    let mut chars = target.chars();
    let out: String = chars.by_ref().take(42).collect();
    if chars.next().is_some() {
        format!("{out}…")
    } else {
        out
    }
}

fn node_index_from_target(target: &str) -> Option<u32> {
    let digits = target.trim().trim_start_matches('#');
    if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
        digits.parse().ok()
    } else {
        None
    }
}

/// Compile one model action object (`{ "action": "...", ... }`) to a phone action.
pub fn compile_action(raw: &Value) -> Result<CompiledAction, String> {
    compile_action_with_state(raw, None)
}

pub fn compile_action_with_state(
    raw: &Value,
    state: Option<&ScreenState>,
) -> Result<CompiledAction, String> {
    if !raw.is_object() {
        return Err("each action must be a JSON object".to_string());
    }
    let tool = raw
        .get("action")
        .or_else(|| raw.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if tool.is_empty() {
        return Err("action object requires an 'action' field".to_string());
    }

    let (display, op, summary) = match tool.as_str() {
        "click" | "tap_node" => {
            let target = require_target(raw, &tool)?;
            // If the target is a node index from the latest screen, convert it to a fast
            // coordinate tap so the phone skips a pre-action accessibility snapshot.
            if let (Some(state), Some(index)) = (state, node_index_from_target(&target)) {
                if state.screen_width > 0 && state.screen_height > 0 {
                    if let Some(node) = state.nodes.iter().find(|n| n.id == index) {
                        let cx = node.bounds.center_x().max(0) as f64;
                        let cy = node.bounds.center_y().max(0) as f64;
                        let x_pct = ((cx / state.screen_width as f64) * 100.0).clamp(0.0, 100.0);
                        let y_pct = ((cy / state.screen_height as f64) * 100.0).clamp(0.0, 100.0);
                        let x_pct = (x_pct * 100.0).round() / 100.0;
                        let y_pct = (y_pct * 100.0).round() / 100.0;
                        let label = node.combined_label();
                        let summary = if label.trim().is_empty() {
                            format!("tap #{index} ({x_pct:.1}%, {y_pct:.1}%)")
                        } else {
                            format!("tap #{index} \"{}\" ({x_pct:.1}%, {y_pct:.1}%)", compact_target(label.trim()))
                        };
                        return Ok(CompiledAction {
                            tool: tool.clone(),
                            summary,
                            display: json!({ "type": "tap_pct", "xPct": x_pct, "yPct": y_pct }),
                            op: CompiledOp::Device(json!({ "type": "tap_pct", "xPct": x_pct, "yPct": y_pct })),
                        });
                    }
                }
            }
            (
                json!({ "type": "click", "selector": target }),
                CompiledOp::Device(json!({ "type": "click", "selector": target })),
                format!("click {}", compact_target(&target)),
            )
        }
        "long_press" | "long_click" => {
            let target = require_target(raw, &tool)?;
            (
                json!({ "type": "long_click", "selector": target }),
                CompiledOp::Device(json!({ "type": "long_click", "selector": target })),
                format!("long_press {}", compact_target(&target)),
            )
        }
        "input_text" | "fill" => {
            let target = require_target(raw, &tool)?;
            let text = text_field(raw, "text").unwrap_or_default();
            (
                json!({ "type": "fill", "selector": target, "text": text }),
                CompiledOp::Device(json!({ "type": "fill", "selector": target, "text": text })),
                format!(
                    "input_text {} = \"{}\"",
                    compact_target(&target),
                    compact_target(&text)
                ),
            )
        }
        "scroll" => {
            let direction = text_field(raw, "direction")
                .unwrap_or_else(|| "down".to_string())
                .trim()
                .to_lowercase();
            if direction != "up" && direction != "down" {
                return Err("scroll direction must be 'up' or 'down'".to_string());
            }
            (
                json!({ "type": "scroll", "direction": direction }),
                CompiledOp::Device(json!({ "type": "scroll", "direction": direction })),
                format!("scroll {direction}"),
            )
        }
        "scroll_to" => {
            let target = require_target(raw, &tool)?;
            let direction = text_field(raw, "direction")
                .unwrap_or_else(|| "down".to_string())
                .trim()
                .to_lowercase();
            if direction != "up" && direction != "down" {
                return Err("scroll_to direction must be 'up' or 'down'".to_string());
            }
            (
                json!({ "type": "scroll_to", "selector": target, "direction": direction }),
                CompiledOp::Device(json!({
                    "type": "scroll_to",
                    "selector": target,
                    "direction": direction
                })),
                format!("scroll_to {} ({direction})", compact_target(&target)),
            )
        }
        "open_app" | "launch" => {
            let app = target_value(raw)
                .or_else(|| text_field(raw, "text"))
                .or_else(|| text_field(raw, "app"))
                .ok_or_else(|| "action 'open_app' requires target (app name or package)".to_string())?;
            (
                json!({ "type": "launch", "selector": app }),
                CompiledOp::Device(json!({ "type": "launch", "selector": app })),
                format!("open_app {}", compact_target(&app)),
            )
        }
        "open_url" => {
            let url = text_field(raw, "url")
                .or_else(|| text_field(raw, "text"))
                .or_else(|| target_value(raw))
                .ok_or_else(|| "action 'open_url' requires text or target URL".to_string())?;
            if !url.starts_with("http://") && !url.starts_with("https://") {
                return Err(format!("open_url requires an http(s) URL, got '{url}'"));
            }
            (
                json!({ "type": "open_url", "selector": url }),
                CompiledOp::Device(json!({ "type": "open_url", "selector": url })),
                format!("open_url {}", compact_target(&url)),
            )
        }
        "navigate_home" | "home" => (
            json!({ "type": "home" }),
            CompiledOp::Device(json!({ "type": "home" })),
            "navigate_home".to_string(),
        ),
        "navigate_back" | "back" => (
            json!({ "type": "back" }),
            CompiledOp::Device(json!({ "type": "back" })),
            "navigate_back".to_string(),
        ),
        "recents" => (
            json!({ "type": "recents" }),
            CompiledOp::Device(json!({ "type": "recents" })),
            "recents".to_string(),
        ),
        "press" => {
            let key = text_field(raw, "key")
                .or_else(|| text_field(raw, "target"))
                .or_else(|| text_field(raw, "text"))
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            let native = match key.as_str() {
                "enter" | "ime_enter" => "press_enter",
                "back" => "back",
                "home" => "home",
                "recents" | "overview" => "recents",
                "hide_keyboard" | "keyboard_close" => "hide_keyboard",
                _ => {
                    return Err(format!(
                        "press key must be one of enter, back, home, recents, hide_keyboard (got '{key}')"
                    ))
                }
            };
            (
                json!({ "type": native }),
                CompiledOp::Device(json!({ "type": native })),
                format!("press {key}"),
            )
        }
        "hide_keyboard" => (
            json!({ "type": "hide_keyboard" }),
            CompiledOp::Device(json!({ "type": "hide_keyboard" })),
            "hide_keyboard".to_string(),
        ),
        "dismiss" => (
            json!({ "type": "dismiss" }),
            CompiledOp::Device(json!({ "type": "dismiss" })),
            "dismiss dialog".to_string(),
        ),
        "wait" => {
            let ms = int_field(raw, &["timeout_ms", "ms", "duration_ms"])
                .unwrap_or(500)
                .clamp(50, 10_000) as u64;
            (
                json!({ "type": "wait", "ms": ms }),
                CompiledOp::Wait(ms),
                format!("wait {ms}ms"),
            )
        }
        "wait_for_text" | "wait_for" => {
            let target = require_target(raw, &tool)?;
            let timeout = int_field(raw, &["timeout_ms", "ms"])
                .unwrap_or(5000)
                .clamp(500, 15_000);
            (
                json!({ "type": "wait_text", "selector": target, "settleMs": timeout }),
                CompiledOp::Device(json!({
                    "type": "wait_text",
                    "selector": target,
                    "settleMs": timeout
                })),
                format!("wait_for_text {}", compact_target(&target)),
            )
        }
        "wait_gone" => {
            let target = require_target(raw, &tool)?;
            let timeout = int_field(raw, &["timeout_ms", "ms"])
                .unwrap_or(5000)
                .clamp(500, 15_000);
            (
                json!({ "type": "wait_gone", "selector": target, "settleMs": timeout }),
                CompiledOp::Device(json!({
                    "type": "wait_gone",
                    "selector": target,
                    "settleMs": timeout
                })),
                format!("wait_gone {}", compact_target(&target)),
            )
        }
        "tap" => {
            let x = number_field(raw, &["x"])
                .ok_or_else(|| "action 'tap' requires x and y".to_string())?;
            let y = number_field(raw, &["y"])
                .ok_or_else(|| "action 'tap' requires x and y".to_string())?;
            let percent = raw
                .get("percent")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if percent {
                (
                    json!({ "type": "tap_pct", "xPct": x, "yPct": y }),
                    CompiledOp::Device(json!({ "type": "tap_pct", "xPct": x, "yPct": y })),
                    format!("tap {x:.1}%, {y:.1}%"),
                )
            } else {
                (
                    json!({ "type": "tap", "x": x, "y": y }),
                    CompiledOp::Device(json!({ "type": "tap", "x": x, "y": y })),
                    format!("tap {x:.0}, {y:.0}"),
                )
            }
        }
        "drag" => {
            let path = text_field(raw, "path")
                .or_else(|| text_field(raw, "text"))
                .ok_or_else(|| {
                    "action 'drag' requires path as \"x1,y1;x2,y2\" pixel points".to_string()
                })?;
            let duration = int_field(raw, &["duration_ms", "ms"])
                .unwrap_or(300)
                .clamp(100, 5000);
            (
                json!({ "type": "drag", "path": path, "durationMs": duration }),
                CompiledOp::Device(json!({
                    "type": "drag",
                    "path": path,
                    "durationMs": duration
                })),
                format!("drag {}", compact_target(&path)),
            )
        }
        "ask_human" => {
            let reason = text_field(raw, "reason")
                .or_else(|| text_field(raw, "text"))
                .or_else(|| target_value(raw))
                .unwrap_or_else(|| "Waiting for you on the phone".to_string());
            (
                json!({ "type": "hitl", "selector": reason }),
                CompiledOp::Device(json!({ "type": "hitl", "selector": reason })),
                format!("ask_human \"{}\"", compact_target(&reason)),
            )
        }
        other => {
            return Err(format!(
                "unknown action '{other}'. Supported: click, long_press, scroll, scroll_to, open_app, input_text, navigate_home, navigate_back, press, wait, wait_for_text, wait_gone, tap, drag, open_url, dismiss, hide_keyboard, ask_human"
            ))
        }
    };

    Ok(CompiledAction {
        tool,
        summary,
        display,
        op,
    })
}

/// Validate and compile a model tool-call action list.
pub fn compile_actions(raw_actions: &[Value]) -> Result<Vec<CompiledAction>, String> {
    compile_actions_with_state(raw_actions, None)
}

pub fn compile_actions_with_state(
    raw_actions: &[Value],
    state: Option<&ScreenState>,
) -> Result<Vec<CompiledAction>, String> {
    if raw_actions.is_empty() {
        return Err("actions must contain at least one action".to_string());
    }
    if raw_actions.len() > MAX_ACTIONS_PER_CALL {
        return Err(format!(
            "too many actions ({}); send at most {MAX_ACTIONS_PER_CALL} per turn",
            raw_actions.len()
        ));
    }
    raw_actions
        .iter()
        .map(|raw| compile_action_with_state(raw, state))
        .collect()
}

/// Execute compiled actions fail-fast, batching consecutive device actions into one `/act` call.
pub fn execute_actions(
    backend: &mut dyn AgentBackend,
    raw_actions: &[Value],
) -> Result<BatchOutcome, String> {
    execute_actions_with_state(backend, raw_actions, None)
}

pub fn execute_actions_with_state(
    backend: &mut dyn AgentBackend,
    raw_actions: &[Value],
    state: Option<&ScreenState>,
) -> Result<BatchOutcome, String> {
    let calls = compile_actions_with_state(raw_actions, state)?;
    let mut outcome = BatchOutcome {
        ok: true,
        ..Default::default()
    };

    let mut cursor = 0usize;
    'outer: while cursor < calls.len() {
        match &calls[cursor].op {
            CompiledOp::Wait(ms) => {
                let call = &calls[cursor];
                backend.sleep_ms(*ms);
                outcome.records.push(ActionRecord {
                    tool: call.tool.clone(),
                    action: call.display.clone(),
                    step: call.summary.clone(),
                    result: json!({ "ok": true, "code": "ok" }),
                    target: None,
                });
                outcome.actions_count = outcome.actions_count.saturating_add(1);
                cursor += 1;
            }
            CompiledOp::Device(_) => {
                let start = cursor;
                let mut batch = Vec::new();
                let mut batch_calls: Vec<&CompiledAction> = Vec::new();
                while cursor < calls.len() {
                    if let CompiledOp::Device(action) = &calls[cursor].op {
                        batch.push(action.clone());
                        batch_calls.push(&calls[cursor]);
                        cursor += 1;
                    } else {
                        break;
                    }
                }
                let fast_batch = batch.len() > 1;
                let response = backend.act_batch(&batch, fast_batch)?;
                let outcomes = response
                    .get("outcomes")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_else(|| vec![response.clone()]);
                for (offset, call) in batch_calls.iter().enumerate() {
                    let result = outcomes.get(offset).cloned().unwrap_or_else(|| {
                        json!({
                            "ok": false,
                            "error": "action did not run (an earlier action failed)"
                        })
                    });
                    let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
                    let err = result
                        .get("error")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| s.to_string());
                    outcome.records.push(ActionRecord {
                        tool: call.tool.clone(),
                        action: call.display.clone(),
                        step: call.summary.clone(),
                        result,
                        target: None,
                    });
                    outcome.actions_count = outcome.actions_count.saturating_add(1);
                    if !ok {
                        outcome.ok = false;
                        outcome.error = err.or_else(|| {
                            Some(format!("action failed: {}", call.summary))
                        });
                        outcome.failed_action = Some(call.summary.clone());
                        break 'outer;
                    }
                }
                let _ = start;
                if let Some(err) = response
                    .get("error")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    if response.get("ok").and_then(Value::as_bool) == Some(true) {
                        // ignore stale top-level error on success
                    } else {
                        outcome.ok = false;
                        outcome.error = Some(err.to_string());
                        break 'outer;
                    }
                }
            }
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::backend::AgentBackend;
    use crate::core::ui::ScreenState;

    struct FakeBackend {
        calls: Vec<Vec<Value>>,
        slept: Vec<u64>,
    }

    impl AgentBackend for FakeBackend {
        fn observe(&mut self) -> Result<ScreenState, String> {
            Ok(ScreenState {
                package_name: "test".into(),
                screen_width: 100,
                screen_height: 100,
                nodes: Vec::new(),
                truncated_count: 0,
            })
        }
        fn act(&mut self, _action: &Value) -> Result<Value, String> {
            Ok(json!({ "ok": true }))
        }
        fn act_batch(&mut self, actions: &[Value], _fast_batch: bool) -> Result<Value, String> {
            self.calls.push(actions.to_vec());
            let outcomes: Vec<Value> = actions
                .iter()
                .map(|_| json!({ "ok": true, "code": "ok" }))
                .collect();
            Ok(json!({ "ok": true, "outcomes": outcomes }))
        }
        fn sleep_ms(&mut self, ms: u64) {
            self.slept.push(ms);
        }
    }

    #[test]
    fn compiles_androidcontrol_actions_to_bridge_schema() {
        let click = compile_action(&json!({"action":"click","target":"12"})).unwrap();
        assert_eq!(click.summary, "click #12");
        match click.op {
            CompiledOp::Device(v) => {
                assert_eq!(v["type"], "click");
                assert_eq!(v["selector"], "#12");
            }
            _ => panic!("expected device action"),
        }
        let fill = compile_action(&json!({"action":"input_text","target":"Search","text":"wifi"})).unwrap();
        match fill.op {
            CompiledOp::Device(v) => {
                assert_eq!(v["type"], "fill");
                assert_eq!(v["selector"], "Search");
                assert_eq!(v["text"], "wifi");
            }
            _ => panic!("expected device action"),
        }
        let home = compile_action(&json!({"action":"navigate_home"})).unwrap();
        match home.op {
            CompiledOp::Device(v) => assert_eq!(v["type"], "home"),
            _ => panic!("expected device action"),
        }
        let app = compile_action(&json!({"action":"open_app","target":"Settings"})).unwrap();
        match app.op {
            CompiledOp::Device(v) => {
                assert_eq!(v["type"], "launch");
                assert_eq!(v["selector"], "Settings");
            }
            _ => panic!("expected device action"),
        }
    }

    #[test]
    fn click_on_index_compiles_to_fast_coordinate_tap() {
        use crate::core::ui::{NodeBounds, UiNode};
        let state = ScreenState {
            package_name: "com.demo".into(),
            screen_width: 1000,
            screen_height: 2000,
            nodes: vec![UiNode {
                id: 7,
                cls: "Button".into(),
                label: "Send".into(),
                bounds: NodeBounds { left: 100, top: 200, right: 300, bottom: 400 },
                clickable: true,
                ..Default::default()
            }],
            truncated_count: 0,
        };
        let compiled = compile_action_with_state(
            &json!({"action":"click","target":"#7"}),
            Some(&state),
        )
        .unwrap();
        assert!(compiled.summary.starts_with("tap #7"));
        match compiled.op {
            CompiledOp::Device(v) => {
                assert_eq!(v["type"], "tap_pct");
                assert_eq!(v["xPct"], 20.0);
                assert_eq!(v["yPct"], 15.0);
            }
            _ => panic!("expected device action"),
        }
    }

    #[test]
    fn rejects_unknown_and_oversized_action_lists() {
        assert!(compile_action(&json!({"action":"while_true"})).is_err());
        let many: Vec<Value> = (0..MAX_ACTIONS_PER_CALL + 1)
            .map(|_| json!({"action":"navigate_back"}))
            .collect();
        assert!(compile_actions(&many).is_err());
    }

    #[test]
    fn batches_device_actions_and_handles_wait_locally() {
        let mut backend = FakeBackend {
            calls: Vec::new(),
            slept: Vec::new(),
        };
        let outcome = execute_actions(
            &mut backend,
            &[
                json!({"action":"click","target":"Display"}),
                json!({"action":"wait","timeout_ms":250}),
                json!({"action":"navigate_back"}),
                json!({"action":"navigate_home"}),
            ],
        )
        .unwrap();
        assert!(outcome.ok);
        assert_eq!(outcome.actions_count, 4);
        assert_eq!(backend.slept, vec![250]);
        assert_eq!(backend.calls.len(), 2);
        assert_eq!(backend.calls[0].len(), 1);
        assert_eq!(backend.calls[1].len(), 2);
    }
}
