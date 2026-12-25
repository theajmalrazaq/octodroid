//! Structured run state, planning memory, and progress guards for the agent runtime.
//!
//! The planner writes subgoals with observable `done_when` conditions, the executor
//! acts from fresh observations, and the runtime records durable notes/warnings in
//! this structured state instead of pruning chat history blindly. Resource limits
//! are explicit budgets on `RunOptions`, never silent perception caps.

use super::ui::ScreenState;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const DEFAULT_RUN_STATE_CHARS: usize = 8_000;
pub const GUARD_WARN_AFTER: u32 = 3;
pub const GUARD_STOP_AFTER: u32 = 6;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Subgoal {
    pub title: String,
    pub done_when: String,
    #[serde(default = "default_status")]
    pub status: String,
}

fn default_status() -> String {
    "pending".to_string()
}

impl Subgoal {
    pub fn normalize_status(raw: &str) -> String {
        match raw.trim().to_ascii_lowercase().as_str() {
            "done" | "complete" | "completed" => "done".to_string(),
            "active" | "in_progress" | "in-progress" | "doing" => "active".to_string(),
            "blocked" | "failed" => "blocked".to_string(),
            _ => "pending".to_string(),
        }
    }

    pub fn is_done(&self) -> bool {
        self.status == "done"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RunState {
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub subgoals: Vec<Subgoal>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub plan_revision: u32,
    #[serde(default)]
    pub step: u32,
    #[serde(default)]
    pub actions: u32,
    #[serde(default)]
    pub last_action: String,
    #[serde(default)]
    pub last_result: String,
    #[serde(default)]
    pub package_name: String,
}

impl RunState {
    pub fn new(goal: impl Into<String>) -> Self {
        Self {
            goal: goal.into(),
            ..Default::default()
        }
    }

    pub fn set_plan(&mut self, args: &Value) -> Result<String, String> {
        let list = args
            .get("subgoals")
            .and_then(Value::as_array)
            .ok_or_else(|| "set_plan requires a non-empty 'subgoals' array".to_string())?;
        if list.is_empty() {
            return Err("set_plan requires at least one subgoal".to_string());
        }
        let mut subgoals = Vec::new();
        for (index, item) in list.iter().enumerate() {
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("subgoal[{}] requires a non-empty title", index))?;
            let done_when = item
                .get("done_when")
                .or_else(|| item.get("doneWhen"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("subgoal[{}] requires a non-empty done_when", index))?;
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .map(Subgoal::normalize_status)
                .unwrap_or_else(default_status);
            subgoals.push(Subgoal {
                title: title.to_string(),
                done_when: done_when.to_string(),
                status,
            });
        }
        self.subgoals = subgoals;
        self.plan_revision = self.plan_revision.saturating_add(1);
        let rationale = args
            .get("rationale")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        Ok(match rationale {
            Some(reason) => format!(
                "Plan revision {} saved ({} subgoals): {}",
                self.plan_revision,
                self.subgoals.len(),
                reason
            ),
            None => format!(
                "Plan revision {} saved ({} subgoals)",
                self.plan_revision,
                self.subgoals.len()
            ),
        })
    }

    pub fn add_note(&mut self, text: &str) -> Result<String, String> {
        let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if clean.is_empty() {
            return Err("note requires non-empty text".to_string());
        }
        let clipped: String = clean.chars().take(600).collect();
        self.notes.push(clipped.clone());
        Ok(format!("Note saved ({} total)", self.notes.len()))
    }

    pub fn add_warning(&mut self, text: impl Into<String>) {
        self.warnings.push(text.into());
        if self.warnings.len() > 20 {
            let drain = self.warnings.len() - 20;
            self.warnings.drain(0..drain);
        }
    }

    pub fn active_subgoal(&self) -> Option<&Subgoal> {
        self.subgoals
            .iter()
            .find(|s| s.status == "active")
            .or_else(|| self.subgoals.iter().find(|s| s.status == "pending"))
            .or_else(|| self.subgoals.iter().find(|s| !s.is_done()))
    }

    pub fn all_subgoals_done(&self) -> bool {
        !self.subgoals.is_empty() && self.subgoals.iter().all(Subgoal::is_done)
    }

    /// Render compact structured memory. Token-aware: notes/warnings are summarized
    /// oldest-first when the rendered state would exceed `max_chars` (0 disables).
    pub fn render(&self, state: Option<&ScreenState>, max_chars: usize) -> String {
        let mut out = String::new();
        out.push_str("Run state:\n");
        out.push_str(&format!("Goal: {}\n", self.goal));
        if let Some(screen) = state {
            out.push_str(&format!(
                "Screen: package={} size={}x{} nodes={}\n",
                if screen.package_name.is_empty() {
                    "unknown"
                } else {
                    &screen.package_name
                },
                screen.screen_width,
                screen.screen_height,
                screen.nodes.len()
            ));
        }
        if !self.subgoals.is_empty() {
            out.push_str(&format!("Plan (revision {}):\n", self.plan_revision));
            for (index, goal) in self.subgoals.iter().enumerate() {
                let marker = match goal.status.as_str() {
                    "done" => "x",
                    "active" => ">",
                    "blocked" => "!",
                    _ => " ",
                };
                out.push_str(&format!(
                    "  {}. [{}] {} — done when: {}\n",
                    index + 1,
                    marker,
                    goal.title,
                    goal.done_when
                ));
            }
        }
        if !self.last_action.trim().is_empty() {
            out.push_str(&format!(
                "Last action: {} -> {}\n",
                self.last_action, self.last_result
            ));
        }
        if !self.warnings.is_empty() {
            let recent: Vec<&String> = self.warnings.iter().rev().take(3).collect();
            out.push_str("Recent warnings:\n");
            for warning in recent.into_iter().rev() {
                out.push_str(&format!("  - {warning}\n"));
            }
        }
        let total_notes = self.notes.len();
        if total_notes > 0 {
            let mut dropped = 0usize;
            let mut kept: Vec<String> = Vec::new();
            // Reserve room for the header and the omission summary so newly kept notes
            // consume the remaining budget as we walk newest -> oldest.
            let mut used = out.len() + "Notes:\n".len() + 80;
            for note in self.notes.iter().rev() {
                let candidate = format!("  - {note}\n");
                if max_chars > 0 && used + candidate.len() > max_chars {
                    if !kept.is_empty() {
                        dropped += 1;
                        continue;
                    }
                    let room = max_chars.saturating_sub(used + 4);
                    let clipped: String = note.chars().take(room.min(240)).collect();
                    let line = format!("  - {clipped}…\n");
                    used = used.saturating_add(line.len());
                    kept.push(format!("{clipped}…"));
                    continue;
                }
                used = used.saturating_add(candidate.len());
                kept.push(note.clone());
            }
            kept.reverse();
            out.push_str("Notes:\n");
            if dropped > 0 {
                out.push_str(&format!(
                    "  ({dropped} older/summarized notes omitted; full trace on disk)\n"
                ));
            }
            for note in kept {
                out.push_str(&format!("  - {note}\n"));
            }
        }
        if max_chars > 0 && out.chars().count() > max_chars {
            let mut clipped: String = out.chars().take(max_chars.saturating_sub(1)).collect();
            clipped.push('…');
            clipped
        } else {
            out.trim_end().to_string()
        }
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({}))
    }
}

/// Deterministic screen fingerprint used by the progress guard and traces.
pub fn screen_signature(state: &ScreenState) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    let prime: u64 = 0x100000001b3;
    let mut feed = |value: &str| {
        for byte in value.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(prime);
        }
        hash ^= 0x1f;
        hash = hash.wrapping_mul(prime);
    };
    feed(&state.package_name);
    feed(&format!("{}x{}", state.screen_width, state.screen_height));
    for node in &state.nodes {
        feed(&node.id.to_string());
        feed(&node.cls);
        feed(&node.label);
        feed(&node.desc);
        feed(&node.res_id);
        feed(&format!(
            "{},{},{},{}",
            node.bounds.left, node.bounds.top, node.bounds.right, node.bounds.bottom
        ));
        feed(&format!(
            "{}|{}|{}|{:?}|{}",
            node.clickable, node.editable, node.scrollable, node.checked, node.focused
        ));
    }
    format!("{hash:016x}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardDecision {
    Continue,
    Warn(String),
    Stop(String),
}

/// Detects repeated attempts on unchanged screens. Warns first, then stops the run
/// instead of letting the model loop forever or wasting provider quota.
#[derive(Debug, Clone)]
pub struct ProgressGuard {
    last_screen: Option<String>,
    last_attempt: Option<String>,
    unchanged_streak: u32,
    same_attempt_streak: u32,
    warned: bool,
    warn_after: u32,
    stop_after: u32,
}

impl Default for ProgressGuard {
    fn default() -> Self {
        Self::new(GUARD_WARN_AFTER, GUARD_STOP_AFTER)
    }
}

impl ProgressGuard {
    pub fn new(warn_after: u32, stop_after: u32) -> Self {
        let warn_after = warn_after.max(1);
        Self {
            last_screen: None,
            last_attempt: None,
            unchanged_streak: 0,
            same_attempt_streak: 0,
            warned: false,
            warn_after,
            stop_after: stop_after.max(warn_after),
        }
    }

    pub fn reset_progress(&mut self) {
        self.last_screen = None;
        self.last_attempt = None;
        self.unchanged_streak = 0;
        self.same_attempt_streak = 0;
        self.warned = false;
    }

    pub fn record(&mut self, attempt: &str, screen_sig: &str) -> GuardDecision {
        if self.last_screen.as_deref() == Some(screen_sig) {
            self.unchanged_streak = self.unchanged_streak.saturating_add(1);
        } else {
            self.unchanged_streak = 0;
        }
        let attempt_key = format!("{attempt}|{screen_sig}");
        if self.last_attempt.as_deref() == Some(attempt_key.as_str()) {
            self.same_attempt_streak = self.same_attempt_streak.saturating_add(1);
        } else {
            self.same_attempt_streak = 1;
        }
        self.last_screen = Some(screen_sig.to_string());
        self.last_attempt = Some(attempt_key);
        if self.unchanged_streak >= self.stop_after {
            return GuardDecision::Stop(format!(
                "Progress guard: screen unchanged after {} consecutive attempts ({})",
                self.unchanged_streak, attempt
            ));
        }
        if self.same_attempt_streak >= self.stop_after {
            return GuardDecision::Stop(format!(
                "Progress guard: repeated the same attempt {} times without progress ({})",
                self.same_attempt_streak, attempt
            ));
        }
        if self.unchanged_streak >= self.warn_after {
            return GuardDecision::Warn(format!(
                "Progress guard: screen unchanged for {} attempts. Re-read the screen and change approach; repeated attempts will stop the run.",
                self.unchanged_streak
            ));
        }
        if !self.warned && self.same_attempt_streak >= self.warn_after {
            self.warned = true;
            return GuardDecision::Warn(format!(
                "Progress guard: action repeated {} times without progress. Try a different target or replan.",
                self.same_attempt_streak
            ));
        }
        GuardDecision::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ui::{NodeBounds, UiNode};

    fn state(label: &str) -> ScreenState {
        ScreenState {
            package_name: "com.demo".into(),
            screen_width: 1000,
            screen_height: 2000,
            nodes: vec![UiNode {
                id: 1,
                cls: "Button".into(),
                label: label.into(),
                bounds: NodeBounds {
                    left: 0,
                    top: 0,
                    right: 100,
                    bottom: 50,
                },
                clickable: true,
                ..Default::default()
            }],
            truncated_count: 0,
            snapshot_id: String::new(),
        }
    }

    #[test]
    fn set_plan_requires_done_when_and_renders() {
        let mut run = RunState::new("Install F-Droid");
        let err = run.set_plan(&json!({ "subgoals": [{ "title": "Download" }] }));
        assert!(err.is_err());
        let ok = run
            .set_plan(&json!({
                "subgoals": [
                    { "title": "Download APK", "done_when": "APK file present", "status": "active" },
                    { "title": "Install app", "done_when": "Package org.fdroid.fdroid installed" }
                ]
            }))
            .unwrap();
        assert!(ok.contains("2 subgoals"));
        run.add_note("Downloaded to /tmp/F-Droid.apk").unwrap();
        let rendered = run.render(Some(&state("Open")), DEFAULT_RUN_STATE_CHARS);
        assert!(rendered.contains("[>] Download APK"));
        assert!(rendered.contains("done when: Package org.fdroid.fdroid installed"));
        assert!(rendered.contains("Downloaded to /tmp/F-Droid.apk"));
        assert_eq!(run.active_subgoal().unwrap().title, "Download APK");
    }

    #[test]
    fn render_summarizes_notes_under_char_budget() {
        let mut run = RunState::new("Long task");
        for i in 0..50 {
            run.add_note(&format!("note number {i} with some detail to consume characters"))
                .unwrap();
        }
        let rendered = run.render(None, 900);
        assert!(rendered.chars().count() <= 900);
        assert!(rendered.contains("summarized notes omitted"));
        assert!(rendered.contains("note number 49"));
    }

    #[test]
    fn progress_guard_warns_then_stops_then_resets_on_change() {
        let mut guard = ProgressGuard::new(3, 6);
        let a = screen_signature(&state("A"));
        assert_eq!(guard.record("click #1", &a), GuardDecision::Continue);
        assert_eq!(guard.record("click #1", &a), GuardDecision::Continue);
        assert!(matches!(
            guard.record("click #1", &a),
            GuardDecision::Warn(_)
        ));
        assert!(matches!(
            guard.record("click #1", &a),
            GuardDecision::Continue | GuardDecision::Warn(_)
        ));
        guard.record("click #1", &a);
        assert!(matches!(
            guard.record("click #1", &a),
            GuardDecision::Stop(_)
        ));
        guard.reset_progress();
        let b = screen_signature(&state("B"));
        assert_eq!(guard.record("click #2", &b), GuardDecision::Continue);
        assert_ne!(a, b);
    }
}
