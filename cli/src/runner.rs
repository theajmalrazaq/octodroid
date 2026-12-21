use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use crate::backend::{AgentBackend, LiveBackend};
use crate::codemode;
use crate::http::{http_request, resolve_connection_for};
use crate::ui::{parse_nodes_response, ScreenState};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::time::Instant;

pub const DEFAULT_MAX_ACTIONS: u32 = 20;
const DO_USAGE: &str = "Usage: octodroid do [--batch] [--max-actions N] [--timeout-ms N] <code | ->";
const SNAPSHOT_USAGE: &str = "Usage: octodroid snapshot [--grid] [--som] [--tier2] [path]";
const DEFAULT_SNAPSHOT_PATH: &str = "/tmp/octodroid_snapshot.jpg";
const COMPACT_NODE_CAP: usize = 60;
const MAX_LABEL_CHARS: usize = 60;

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn is_status_bar_noise(res: &str, label: &str) -> bool {
    matches!(
        res,
        "clock" | "wifi_signal" | "mobile_combo" | "battery" | "status_bar" | "statusIcons"
    ) || label.contains("notification:")
}

pub fn needs_initial_observe(code: &str) -> bool {
    let mut s = code.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("//") {
            s = rest.split_once('\n').map(|(_, r)| r).unwrap_or("").trim_start();
            continue;
        }
        if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map(|(_, r)| r).unwrap_or("").trim_start();
            continue;
        }
        break;
    }
    let ident: String = s
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    let after = s[ident.len()..].trim_start();
    let Some(args) = after.strip_prefix('(') else {
        return true;
    };
    let args = args.trim_start();
    match ident.as_str() {
        "launch" | "open_url" | "scroll_to" | "scroll" | "press" | "tap" | "tap_pct" | "drag" => {
            false
        }
        "click" | "long_click" | "fill" => !(args.starts_with('"') || args.starts_with('\'')),
        _ => true,
    }
}

pub fn format_compact_screen(state: &ScreenState) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Screen: package={} nodes={} size={}x{}",
        state.package_name,
        state.nodes.len(),
        state.screen_width,
        state.screen_height
    ));
    let mut shown = 0usize;
    let mut prev_sig = String::new();
    let mut repeat_count = 0usize;
    for node in &state.nodes {
        if shown >= COMPACT_NODE_CAP {
            break;
        }
        let raw_label = node.combined_label();
        let label = truncate_chars(&raw_label, MAX_LABEL_CHARS);
        let res = node
            .res_id
            .rsplit('/')
            .next()
            .unwrap_or(&node.res_id)
            .trim();
        if !node.is_interactive() && label.is_empty() && res.is_empty() {
            continue;
        }
        if !node.is_interactive() && is_status_bar_noise(res, &raw_label) {
            continue;
        }
        let mut flags = Vec::new();
        if node.clickable {
            flags.push("click");
        }
        if node.editable {
            flags.push("edit");
        }
        if node.scrollable {
            flags.push("scroll");
        }
        if node.focused {
            flags.push("focus");
        }
        if let Some(checked) = node.checked {
            flags.push(if checked { "checked" } else { "unchecked" });
        }
        let flag_str = if flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", flags.join(","))
        };
        let res_str = if res.is_empty() {
            String::new()
        } else {
            format!(" #{res}")
        };
        let sig = format!(
            "{}{}{}{}",
            node.short_class(),
            if label.is_empty() {
                String::new()
            } else {
                format!(" \"{label}\"")
            },
            res_str,
            flag_str
        );
        if sig == prev_sig {
            repeat_count += 1;
            continue;
        }
        if repeat_count > 0 {
            lines.push(format!("... x {}", repeat_count + 1));
            repeat_count = 0;
        }
        prev_sig = sig.clone();
        lines.push(format!("[{}] {sig}", node.id));
        shown += 1;
    }
    if repeat_count > 0 {
        lines.push(format!("... x {}", repeat_count + 1));
    }
    if state.nodes.len() > shown {
        lines.push(format!("... ({} more nodes)", state.nodes.len() - shown));
    }
    lines.join("\n")
}

fn node_diff_key(node: &crate::ui::UiNode) -> Option<(String, String)> {
    let raw_label = node.combined_label();
    let label = truncate_chars(raw_label.trim(), MAX_LABEL_CHARS);
    let res = node
        .res_id
        .rsplit('/')
        .next()
        .unwrap_or(&node.res_id)
        .trim()
        .to_string();
    if label.is_empty() && res.is_empty() {
        return None;
    }
    if !node.is_interactive() && is_status_bar_noise(&res, &raw_label) {
        return None;
    }
    Some((res, label))
}

pub fn format_compact_diff(before: &ScreenState, after: &ScreenState) -> String {
    if before.package_name != after.package_name {
        return format_compact_screen(after);
    }
    let mut before_counts: HashMap<(String, String), usize> = HashMap::new();
    for node in &before.nodes {
        if let Some(key) = node_diff_key(node) {
            *before_counts.entry(key).or_insert(0) += 1;
        }
    }
    let mut after_counts: HashMap<(String, String), usize> = HashMap::new();
    for node in &after.nodes {
        if let Some(key) = node_diff_key(node) {
            *after_counts.entry(key).or_insert(0) += 1;
        }
    }
    let mut added = Vec::new();
    let mut removed = Vec::new();
    for node in &after.nodes {
        let Some(key) = node_diff_key(node) else {
            continue;
        };
        let b_cnt = before_counts.get_mut(&key);
        match b_cnt {
            Some(c) if *c > 0 => *c -= 1,
            _ => {
                let text = if key.1.is_empty() {
                    format!("#{}", key.0)
                } else {
                    format!("\"{}\"", key.1)
                };
                added.push(format!("+ [{}] {text}", node.id));
            }
        }
    }
    for node in &before.nodes {
        let Some(key) = node_diff_key(node) else {
            continue;
        };
        let a_cnt = after_counts.get_mut(&key);
        match a_cnt {
            Some(c) if *c > 0 => *c -= 1,
            _ => {
                let text = if key.1.is_empty() {
                    format!("#{}", key.0)
                } else {
                    format!("\"{}\"", key.1)
                };
                removed.push(format!("- [{}] {text}", node.id));
            }
        }
    }
    if added.is_empty() && removed.is_empty() {
        return format!("Screen unchanged: package={}", after.package_name);
    }
    if added.len() + removed.len() > 30 {
        return format_compact_screen(after);
    }
    let mut lines = vec![format!("Screen diff: package={}", after.package_name)];
    lines.extend(removed);
    lines.extend(added);
    lines.join("\n")
}

pub fn cmd_do(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    let mut batch = false;
    let mut max_actions = DEFAULT_MAX_ACTIONS;
    let mut timeout_ms = codemode::MAX_SCRIPT_MS;
    let mut code_parts = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--batch" => batch = true,
            "--max-actions" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--max-actions requires a number".to_string())?;
                max_actions = raw
                    .parse::<u32>()
                    .map_err(|_| "--max-actions expects a positive number".to_string())?
                    .clamp(1, 100);
            }
            "--timeout-ms" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--timeout-ms requires a number".to_string())?;
                timeout_ms = raw
                    .parse::<u64>()
                    .map_err(|_| "--timeout-ms expects a positive number".to_string())?
                    .clamp(50, 300_000);
            }
            "-h" | "--help" => {
                println!("{DO_USAGE}");
                return Ok(());
            }
            other if other.starts_with("--") => {
                return Err(format!("Unknown flag '{other}'. {DO_USAGE}"));
            }
            other => code_parts.push(other.to_string()),
        }
        i += 1;
    }
    let mut code = code_parts.join(" ");
    if code.trim() == "-" {
        code.clear();
        std::io::stdin()
            .read_to_string(&mut code)
            .map_err(|e| format!("Failed reading stdin: {e}"))?;
    }
    if code.trim().is_empty() {
        return Err(DO_USAGE.to_string());
    }
    let started = Instant::now();
    let (url, token) = resolve_connection_for(device_override)?;
    let mut backend = LiveBackend::new(url, token);
    let skip_initial = !needs_initial_observe(&code);
    let before = if skip_initial {
        ScreenState {
            package_name: String::new(),
            screen_width: 0,
            screen_height: 0,
            nodes: Vec::new(),
            truncated_count: 0,
        }
    } else {
        backend.observe()?
    };
    let outcome = codemode::execute_code_with_options(
        &mut backend,
        &before,
        &code,
        max_actions,
        codemode::MAX_OBSERVATIONS,
        timeout_ms,
        batch,
    );
    let had_nav_action = outcome.actions.iter().any(|a| {
        matches!(
            a.action.get("type").and_then(serde_json::Value::as_str),
            Some("click" | "long_click" | "press_enter" | "back")
        )
    });
    let screen = match backend.observe() {
        Ok(mut after) => {
            if outcome.ok
                && !skip_initial
                && had_nav_action
                && format_compact_diff(&before, &after).starts_with("Screen unchanged:")
            {
                backend.sleep_ms(350);
                if let Ok(settled) = backend.observe() {
                    after = settled;
                }
            }
            if skip_initial || outcome.skip_diff || !outcome.ok {
                format_compact_screen(&after)
            } else {
                format_compact_diff(&before, &after)
            }
        }
        Err(e) => format!("<observation failed: {e}>"),
    };
    let compact_logs: Vec<serde_json::Value> = outcome
        .logs
        .into_iter()
        .map(|entry| {
            if let Some(obj) = entry.as_object() {
                if obj.contains_key("action") && obj.contains_key("diffText") {
                    let mut slim = obj.clone();
                    slim.remove("diffText");
                    return serde_json::Value::Object(slim);
                }
            }
            entry
        })
        .collect();
    let payload = json!({
        "ok": outcome.ok,
        "error": outcome.error,
        "failedStatement": outcome.failed_statement,
        "logs": compact_logs,
        "actions": outcome.actions.len(),
        "observations": outcome.observations,
        "elapsedMs": started.elapsed().as_millis() as u64,
        "screen": screen,
    });
    println!(
        "{}",
        serde_json::to_string(&payload).map_err(|e| e.to_string())?
    );
    if !outcome.ok {
        return Err(outcome
            .error
            .unwrap_or_else(|| "octodroid do failed".to_string()));
    }
    Ok(())
}

fn decode_snapshot_body(body: &str) -> Result<(ScreenState, u64, Vec<u8>), String> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid /snapshot JSON from phone: {e}"))?;
    let state = parse_nodes_response(body)?;
    let tier = v.get("tier").and_then(serde_json::Value::as_u64).unwrap_or(1);
    let b64 = v
        .get("screenshotBase64")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let bytes = if b64.is_empty() {
        Vec::new()
    } else {
        BASE64_STANDARD
            .decode(b64)
            .map_err(|e| format!("Invalid screenshotBase64 in /snapshot response: {e}"))?
    };
    Ok((state, tier, bytes))
}

pub fn cmd_snapshot(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    let mut grid = false;
    let mut som = false;
    let mut tier2 = false;
    let mut out_path = DEFAULT_SNAPSHOT_PATH.to_string();
    for arg in args {
        match arg.as_str() {
            "--grid" => grid = true,
            "--som" => som = true,
            "--tier2" => tier2 = true,
            "-h" | "--help" => {
                println!("{SNAPSHOT_USAGE}");
                return Ok(());
            }
            other if other.starts_with('-') => {
                return Err(format!("Unknown flag '{other}'. {SNAPSHOT_USAGE}"));
            }
            other => out_path = other.to_string(),
        }
    }
    let mut qp = Vec::new();
    if grid {
        qp.push("grid=1");
    }
    if som {
        qp.push("som=1");
    }
    if tier2 {
        qp.push("tier2=1");
    }
    let endpoint = if qp.is_empty() {
        "/snapshot".to_string()
    } else {
        format!("/snapshot?{}", qp.join("&"))
    };
    let (url, token) = resolve_connection_for(device_override)?;
    let (status, body) = http_request(&url, &token, "GET", &endpoint, None)?;
    if status >= 400 {
        return Err(format!("Snapshot failed (HTTP {status}): {body}"));
    }
    let (state, tier, bytes) = decode_snapshot_body(&body)?;
    let saved_path = if bytes.is_empty() {
        String::new()
    } else {
        fs::write(&out_path, &bytes).map_err(|e| format!("Failed writing {out_path}: {e}"))?;
        out_path
    };
    let payload = json!({
        "ok": true,
        "path": saved_path,
        "packageName": state.package_name,
        "width": state.screen_width,
        "height": state.screen_height,
        "tier": tier,
        "bytes": bytes.len(),
        "screen": format_compact_screen(&state),
    });
    println!(
        "{}",
        serde_json::to_string(&payload).map_err(|e| e.to_string())?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{NodeBounds, UiNode};

    fn mk(id: u32, cls: &str, label: &str, res: &str, click: bool) -> UiNode {
        UiNode {
            id,
            cls: cls.to_string(),
            label: label.to_string(),
            res_id: res.to_string(),
            bounds: NodeBounds::default(),
            clickable: click,
            ..UiNode::default()
        }
    }

    fn st(pkg: &str, nodes: Vec<UiNode>) -> ScreenState {
        ScreenState {
            package_name: pkg.to_string(),
            screen_width: 720,
            screen_height: 1280,
            nodes,
            truncated_count: 0,
        }
    }

    #[test]
    fn needs_initial_observe_ignores_comments_and_skips_selector_actions() {
        assert!(!needs_initial_observe("launch(\"Settings\");"));
        assert!(!needs_initial_observe("// open app\nlaunch(\"Settings\");"));
        assert!(!needs_initial_observe("/* c */ click(\"Display\");"));
        assert!(!needs_initial_observe("fill(\"Search\", \"wifi\");"));
        assert!(needs_initial_observe("click(1);"));
        assert!(needs_initial_observe("find(\"Display\");"));
        assert!(needs_initial_observe("ui();"));
    }

    #[test]
    fn compact_diff_ignores_shifted_node_ids() {
        let before = st(
            "com.app",
            vec![
                mk(1, "TextView", "Row A", "id/row", false),
                mk(2, "TextView", "Row B", "id/row", false),
                mk(3, "TextView", "Row C", "id/row", false),
            ],
        );
        let after = st(
            "com.app",
            vec![
                mk(1, "TextView", "Row B", "id/row", false),
                mk(2, "TextView", "Row C", "id/row", false),
                mk(3, "TextView", "Row D", "id/row", false),
            ],
        );
        let diff = format_compact_diff(&before, &after);
        assert!(diff.contains("- [1] \"Row A\""), "got: {diff}");
        assert!(diff.contains("+ [3] \"Row D\""), "got: {diff}");
        assert!(!diff.contains("Row B"), "shifted row should not diff: {diff}");
        assert!(!diff.contains("Row C"), "shifted row should not diff: {diff}");
    }

    #[test]
    fn compact_screen_truncates_labels_collapses_siblings_and_drops_status_bar() {
        let long_label = "A".repeat(90);
        let screen = st(
            "com.app",
            vec![
                mk(1, "TextView", &long_label, "", false),
                mk(2, "TextView", "Item", "", true),
                mk(3, "TextView", "Item", "", true),
                mk(4, "TextView", "Item", "", true),
                mk(5, "TextView", "4:00 AM", "com.android.systemui:id/clock", false),
            ],
        );
        let out = format_compact_screen(&screen);
        assert!(out.contains('…'), "expected truncated label: {out}");
        assert!(out.contains("... x 3"), "expected collapsed siblings: {out}");
        assert!(!out.contains("4:00 AM"), "status bar should be stripped: {out}");
    }

    #[test]
    fn decode_snapshot_body_parses_nodes_tier_and_base64_image() {
        let raw_img = b"\xff\xd8\xff\xe0test";
        let b64 = BASE64_STANDARD.encode(raw_img);
        let body = format!(
            r#"{{"ok":true,"packageName":"com.android.settings","screenWidth":1080,"screenHeight":2400,"nodes":[{{"id":1,"cls":"android.widget.TextView","label":"Display","clickable":true}}],"truncatedCount":0,"tier":2,"screenshotBase64":"{b64}"}}"#
        );
        let (state, tier, bytes) = decode_snapshot_body(&body).unwrap();
        assert_eq!(state.package_name, "com.android.settings");
        assert_eq!(tier, 2);
        assert_eq!(bytes, raw_img);
        assert!(format_compact_screen(&state).contains("Display"));
    }
}
