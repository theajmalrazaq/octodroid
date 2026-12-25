//! Octodroid Desktop — a native Linux GUI agent for Android control.
//!
//! The window is a Rune app styled with rune-kit and the OpenCode theme. Agent runs,
//! bridge health checks, and phone snapshot fetches execute on Rune background tasks
//! and report back through a shared event queue drained in [`poll`].

#![forbid(unsafe_code)]

mod core;
mod state;
mod ui;

use std::sync::atomic::Ordering;
use std::time::Instant;

use rune::{AppSpec, Cx, El, Tx, Waker};

use crate::state::State;

fn init() -> State {
    State::new()
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    ui::view(s, cx)
}

fn headless_invocation() -> bool {
    std::env::args().any(|arg| {
        matches!(
            arg.as_str(),
            "--snap" | "--frames" | "--first-pixels" | "--tree" | "--trace" | "--strip"
        )
    })
}

fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker);
    if headless_invocation() {
        return;
    }
    // Kick off an initial health probe, app list fetch, and continuous live phone preview.
    s.test_active_health();
    s.refresh_apps();
    s.refresh_usb_devices();
    s.refresh_native_android();
    s.ensure_live_preview();
}

fn poll(s: &mut State, _clock: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    let mut animated = false;

    loop {
        let next = {
            let mut queue = s.queue.lock().unwrap_or_else(|e| e.into_inner());
            if queue.is_empty() {
                None
            } else {
                Some(queue.remove(0))
            }
        };
        match next {
            Some(event) => {
                s.apply_event(event);
                changed = true;
                animated = true;
            }
            None => break,
        }
    }

    if let Some(until) = s.toast_until {
        if Instant::now() >= until {
            s.toast = None;
            s.toast_until = None;
            changed = true;
        }
    }

    if s.running {
        if let Some(started) = s.run_started {
            let elapsed = started.elapsed().as_millis() as u64;
            if elapsed != s.metrics.elapsed_ms {
                s.metrics.elapsed_ms = elapsed;
                changed = true;
            }
        }
    }

    if animated {
        tx.animated();
    }

    // Keep the cancel handle drop-free once a run has ended.
    if !s.running && s.cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
        s.cancel = None;
        changed = true;
    }

    changed
}

fn scene_agent(s: &mut State) {
    s.load_demo();
}

fn scene_agent_running(s: &mut State) {
    s.load_demo();
    s.status = state::RunStatus::Running;
    s.running = true;
    s.run_started = Some(Instant::now());
    s.timeline.truncate(4);
    s.open_entries.clear();
    s.live_thought.clear();
    s.live_code = "{\n  \"actions\": [\n    { \"action\": \"scroll_to\", \"target\": \"Battery\" },\n    { \"action\": \"wait_for_text\", \"target\": \"Battery\" },\n    { \"action\": \"click\", \"target\": \"Battery\" }\n  ]\n}".to_string();
    s.current_phase = "Running actions".to_string();
}

fn scene_agent_dark(s: &mut State) {
    s.load_demo();
    s.config.dark = true;
}

fn scene_agent_running_dark(s: &mut State) {
    scene_agent_running(s);
    s.config.dark = true;
}

fn scene_agent_light(s: &mut State) {
    s.load_demo();
    s.config.dark = false;
}

fn scene_approval(s: &mut State) {
    s.load_demo();
    s.status = state::RunStatus::Running;
    s.running = true;
    s.run_started = Some(Instant::now());
    s.pending_approval = Some(crate::core::backend::PendingApproval {
        id: "apr-demo".into(),
        prompt: "Confirm send: clicking send/submit 'Send'".into(),
        category: "send".into(),
        reason: "clicking send/submit 'Send'".into(),
        action: "click(btn:Send)".into(),
        package_name: "com.google.android.apps.messaging".into(),
        created_at: 0,
    });
}

fn scene_history(s: &mut State) {
    use crate::state::{EntryKind, HistoryTurn, RunStatus, TimelineEntry};
    s.load_demo();
    s.history.push(HistoryTurn {
        goal: "Open Messages and send 'Running late' to Alex".into(),
        timeline: vec![
            TimelineEntry {
                kind: EntryKind::Observation,
                title: "Screen observed".into(),
                body: "Screen: package=com.google.android.apps.messaging nodes=18 size=1080x2400\n[3] TextView \"Alex\" [click]\n[7] EditText \"Message\" [editable,click]\n[9] Button \"Send\" [click]".into(),
                detail: String::new(),
                ok: None,
            },
            TimelineEntry {
                kind: EntryKind::Code,
                title: "Step 1 · Actions · 1.2s".into(),
                body: "{\n  \"actions\": [\n    { \"action\": \"click\", \"target\": \"Alex\" },\n    { \"action\": \"input_text\", \"target\": \"Message\", \"text\": \"Running late\" }\n  ]\n}".into(),
                detail: "ok   click Alex → ok\nok   input_text Message = \"Running late\" → ok".into(),
                ok: Some(true),
            },
            TimelineEntry {
                kind: EntryKind::Error,
                title: "Error".into(),
                body: "LLM request failed: LLM HTTP 429: user_rate_limit_exceeded — Account request limit reached. Please try again later.".into(),
                detail: String::new(),
                ok: Some(false),
            },
        ],
        open_entries: vec![],
        status: RunStatus::Failed,
        error: Some("LLM request failed: LLM HTTP 429: user_rate_limit_exceeded — Account request limit reached. Please try again later.".into()),
        device: "Pixel 9 Pro".into(),
        model: "deepseek/deepseek-v4.1-flash-1214-free".into(),
        steps: 2,
        actions: 2,
        elapsed_ms: 9_400,
    });
}

fn scene_retry(s: &mut State) {
    use crate::state::{EntryKind, RunStatus, TimelineEntry};
    s.load_demo();
    s.status = RunStatus::Failed;
    s.run_goal = "set start location to pindi bhattaian then check distance and calculate total fuel price".into();
    s.timeline.truncate(6);
    s.open_entries.clear();
    if let Some(code) = s.timeline.get_mut(5) {
        code.ok = Some(false);
        code.title = "Step 2 · Actions · 1.7s".into();
    }
    s.timeline.push(TimelineEntry {
        kind: EntryKind::Error,
        title: "Error".into(),
        body: "LLM request failed: LLM HTTP 429: user_rate_limit_exceeded — Account request limit reached. Please try again later.".into(),
        detail: String::new(),
        ok: Some(false),
    });
}

fn scene_devices(s: &mut State) {
    s.load_demo_devices();
}

fn scene_skills(s: &mut State) {
    s.page = state::Page::Skills;
    s.selected_skill = 0;
}

fn scene_settings(s: &mut State) {
    s.page = state::Page::Settings;
    s.settings_saved = true;
    s.settings_error = None;
}

fn cli_benchmark() -> bool {
    let args: Vec<String> = std::env::args().collect();
    let Some(pos) = args.iter().position(|a| a == "--benchmark") else {
        return false;
    };
    let suite_path = args
        .get(pos + 1)
        .filter(|s| !s.starts_with('-'))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::core::benchmark::default_suite_path);
    let flag_value = |flag: &str| -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let output = flag_value("--benchmark-output").map(std::path::PathBuf::from);
    let device = flag_value("--benchmark-device");
    let strict = args.iter().any(|a| a == "--benchmark-strict");

    let suite = match crate::core::benchmark::load_suite(&suite_path) {
        Ok(suite) => suite,
        Err(err) => {
            eprintln!("Benchmark error: {err}");
            std::process::exit(1);
        }
    };
    match crate::core::benchmark::execute_suite(&suite, device.as_deref(), output.as_deref()) {
        Ok((report, path)) => {
            println!(
                "Benchmark {}: {}/{} passed ({:.0}%) in {:.1}s · {} steps · {} actions · {} tokens · report: {}",
                report.suite,
                report.passed,
                report.task_count,
                report.success_rate * 100.0,
                report.duration_ms as f64 / 1000.0,
                report.total_steps,
                report.total_actions,
                report.total_tokens,
                path.display()
            );
            for task in &report.tasks {
                println!(
                    "  [{}] {} · {:.1}s · {} steps · {} tokens{}",
                    if task.success { "PASS" } else { "FAIL" },
                    task.id,
                    task.wall_ms as f64 / 1000.0,
                    task.steps,
                    task.total_tokens,
                    task.error
                        .as_deref()
                        .map(|e| format!(" · {e}"))
                        .unwrap_or_default()
                );
            }
            if !report.gate_passed {
                eprintln!(
                    "Benchmark gate failed: success rate {:.2} is below minSuccessRate {:.2}",
                    report.success_rate, report.min_success_rate
                );
                std::process::exit(2);
            }
            if strict && report.failed > 0 {
                eprintln!("Benchmark strict mode: {} task(s) failed", report.failed);
                std::process::exit(2);
            }
        }
        Err(err) => {
            eprintln!("Benchmark error: {err}");
            std::process::exit(1);
        }
    }
    true
}

fn cli_setup_usb() -> bool {
    let args: Vec<String> = std::env::args().collect();
    let Some(pos) = args.iter().position(|a| a == "--setup-usb") else {
        return false;
    };
    let serial = args
        .get(pos + 1)
        .filter(|s| !s.starts_with('-'))
        .cloned();
    match crate::core::adb::setup_usb_device(serial.as_deref()) {
        Ok(outcome) => {
            let bridge_path = crate::core::devices::pair_file_path();
            let mut bridge = crate::core::devices::load_config_from(&bridge_path);
            let existing = bridge
                .devices
                .iter()
                .find(|(_, p)| p.adb_serial.as_deref() == Some(outcome.serial.as_str()))
                .map(|(name, _)| name.clone());
            let mut name = existing.unwrap_or_else(|| {
                if outcome.model.trim().is_empty() {
                    outcome.serial.clone()
                } else {
                    outcome.model.trim().to_string()
                }
            });
            if !bridge.devices.contains_key(&name) {
                let base = name.clone();
                let mut n = 2;
                while bridge.devices.contains_key(&name) {
                    name = format!("{base} ({n})");
                    n += 1;
                }
            }
            bridge.devices.insert(
                name.clone(),
                crate::core::devices::DeviceProfile {
                    url: outcome.url.clone(),
                    token: outcome.token.clone(),
                    adb_serial: Some(outcome.serial.clone()),
                },
            );
            bridge.default = Some(name.clone());
            if let Err(err) = crate::core::devices::save_config_to(&bridge_path, &bridge) {
                eprintln!("Could not save device pairing: {err}");
                std::process::exit(1);
            }
            let cfg_path = crate::core::config::config_path();
            let mut cfg = crate::core::config::load_config_from(&cfg_path);
            cfg.active_device = Some(name.clone());
            let _ = crate::core::config::save_config_to(&cfg_path, &cfg);
            println!(
                "USB setup complete: {} [{}] -> {} (device '{}')",
                outcome.serial, outcome.model, outcome.url, name
            );
        }
        Err(err) => {
            eprintln!("USB setup failed: {err}");
            std::process::exit(1);
        }
    }
    true
}

fn main() {
    if cli_benchmark() {
        return;
    }
    if cli_setup_usb() {
        return;
    }
    let _ = rune::set_app_icon(state::ICON_PNG.to_vec());
    rune::run(AppSpec {
        min_size: Some((980.0, 640.0)),
        scenes: &[
            ("default", |_| {}),
            ("agent", scene_agent),
            ("agent-running", scene_agent_running),
            ("agent-dark", scene_agent_dark),
            ("agent-running-dark", scene_agent_running_dark),
            ("agent-light", scene_agent_light),
            ("devices", scene_devices),
            ("approval", scene_approval),
            ("history", scene_history),
            ("retry", scene_retry),
            ("skills", scene_skills),
            ("settings", scene_settings),
        ],
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        setup: Some(setup),
        poll: Some(poll),
        ..AppSpec::new("Octodroid", (1180.0, 800.0), init, view)
    });
}
