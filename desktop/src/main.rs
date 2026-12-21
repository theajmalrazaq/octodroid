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

fn main() {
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
