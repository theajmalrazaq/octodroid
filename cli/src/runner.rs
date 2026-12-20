use crate::backend::{AgentBackend, LiveBackend};
use crate::codemode;
use crate::http::resolve_connection_for;
use crate::ui::ScreenState;
use serde_json::json;
use std::io::Read;
use std::time::Instant;

pub const DEFAULT_MAX_ACTIONS: u32 = 20;
const DO_USAGE: &str = "Usage: octodroid do [--batch] [--max-actions N] <code | ->";
const COMPACT_NODE_CAP: usize = 60;

fn format_compact_screen(state: &ScreenState) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Screen: package={} nodes={} size={}x{}",
        state.package_name,
        state.nodes.len(),
        state.screen_width,
        state.screen_height
    ));
    let mut shown = 0usize;
    for node in &state.nodes {
        if shown >= COMPACT_NODE_CAP {
            break;
        }
        let label = node.combined_label();
        let res = node
            .res_id
            .rsplit('/')
            .next()
            .unwrap_or(&node.res_id)
            .trim();
        if !node.is_interactive() && label.is_empty() && res.is_empty() {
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
        lines.push(format!(
            "[{}] {}{}{}{}",
            node.id,
            node.short_class(),
            if label.is_empty() {
                String::new()
            } else {
                format!(" \"{label}\"")
            },
            res_str,
            flag_str
        ));
        shown += 1;
    }
    if state.nodes.len() > shown {
        lines.push(format!("... ({} more nodes)", state.nodes.len() - shown));
    }
    lines.join("\n")
}

pub fn format_compact_diff(before: &ScreenState, after: &ScreenState) -> String {
    if before.package_name != after.package_name {
        return format_compact_screen(after);
    }
    let mut added = Vec::new();
    let mut removed = Vec::new();
    for node in &after.nodes {
        let label = node.combined_label();
        if label.is_empty() {
            continue;
        }
        let existed = before.nodes.iter().any(|b| b.id == node.id && b.combined_label() == label);
        if !existed {
            added.push(format!("+ [{}] \"{label}\"", node.id));
        }
    }
    for node in &before.nodes {
        let label = node.combined_label();
        if label.is_empty() {
            continue;
        }
        let still_there = after.nodes.iter().any(|a| a.id == node.id && a.combined_label() == label);
        if !still_there {
            removed.push(format!("- [{}] \"{label}\"", node.id));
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
    let trimmed = code.trim_start();
    let skip_initial_observe = trimmed.starts_with("launch(")
        || trimmed.starts_with("open_url(")
        || trimmed.starts_with("press(\"home\")");
    let before = if skip_initial_observe {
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
    let outcome = codemode::execute_code_with_limits(
        &mut backend,
        &before,
        &code,
        max_actions,
        codemode::MAX_OBSERVATIONS,
        batch,
    );
    let screen = match backend.observe() {
        Ok(after) => {
            if skip_initial_observe || outcome.skip_diff || !outcome.ok {
                format_compact_screen(&after)
            } else {
                format_compact_diff(&before, &after)
            }
        }
        Err(e) => format!("<observation failed: {e}>"),
    };
    let payload = json!({
        "ok": outcome.ok,
        "error": outcome.error,
        "failedStatement": outcome.failed_statement,
        "logs": outcome.logs,
        "actions": outcome.actions.len(),
        "observations": outcome.observations,
        "elapsedMs": started.elapsed().as_millis() as u64,
        "screen": screen,
    });
    println!("{}", serde_json::to_string(&payload).map_err(|e| e.to_string())?);
    if !outcome.ok {
        return Err(outcome.error.unwrap_or_else(|| "octodroid do failed".to_string()));
    }
    Ok(())
}
