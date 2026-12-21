//! Agent workspace: chat-style conversation with a task activity rail, composer,
//! phone preview, and timing panel.

use rune::{
    Align, Color, Curve, Easing, El, ScrollSpec, Spring, SurfaceFit, Transition, col, el, icon,
    row, spacer, text,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, Collapsible, ControlSize, IconButton,
    IconButtonVariant, Kit, Spinner, TextArea,
};
use rune_theme_opencode::icons as oc;

use crate::core::timing::format_duration_ms;
use crate::state::{EntryKind, HealthState, Page, RunStatus, State, TimelineEntry};
use crate::ui::widgets;

pub fn page(s: &State, k: &Kit) -> El {
    let header = widgets::page_header(
        k,
        "Agent",
        "Chat with Octodroid. It reads your phone's screen and runs fast deterministic actions.",
        Some(status_badge(s, k)),
    );

    let mut root = col()
        .key("page-agent")
        .w_full()
        .h_full()
        .px(28.0)
        .pt(24.0)
        .pb(20.0)
        .gap(14.0)
        .child(header);

    if let Some(err) = &s.agent_error {
        root = root.child(
            Callout::danger()
                .title("Cannot start this run")
                .description(err.clone())
                .build(k)
                .key("agent-error"),
        );
    }

    let body = row()
        .key("agent-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(16.0)
        .child(
            col()
                .key("agent-left")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .child(chat_card(s, k)),
        )
        .child(
            col()
                .key("agent-right")
                .w(332.0)
                .h_full()
                .min_h(0.0)
                .gap(12.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(preview_card(s, k))
                .child(metrics_card(s, k)),
        );
    root = root.child(body);
    root
}

fn status_badge(s: &State, k: &Kit) -> El {
    let (label, variant, glyph) = match s.status {
        RunStatus::Idle => ("Idle", BadgeVariant::Neutral, &oc::DOT_GRID),
        RunStatus::Running => ("Running", BadgeVariant::Accent, &oc::STATUS),
        RunStatus::Completed => ("Done", BadgeVariant::Success, &oc::CIRCLE_CHECK),
        RunStatus::Failed => ("Failed", BadgeVariant::Danger, &oc::CIRCLE_EXCLAMATION),
        RunStatus::Cancelled => ("Cancelled", BadgeVariant::Warning, &oc::WARNING),
    };
    Badge::new(label)
        .variant(variant)
        .icon(glyph)
        .build(k)
        .key("run-status")
}

fn current_has_content(s: &State) -> bool {
    s.running
        || !s.timeline.is_empty()
        || !s.run_goal.trim().is_empty()
        || s.last_summary.is_some()
        || s.pending_approval.is_some()
}

fn chat_active(s: &State) -> bool {
    !s.history.is_empty() || current_has_content(s)
}

fn chat_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let active = chat_active(s);

    let subtitle = if s.pending_approval.is_some() {
        "Waiting for your approval".to_string()
    } else if s.running {
        if s.current_phase.is_empty() {
            "Working on your request…".to_string()
        } else {
            s.current_phase.clone()
        }
    } else if active {
        "Conversation with Octodroid".to_string()
    } else {
        "Ask Octodroid to do something on your phone".to_string()
    };

    let header = row()
        .key("chat-header")
        .w_full()
        .px(16.0)
        .py(10.0)
        .justify_between()
        .center_y()
        .child(
            row()
                .key("chat-title-row")
                .gap(10.0)
                .center_y()
                .child(widgets::app_icon(s, "chat-header-icon", 28.0, k))
                .child(
                    col()
                        .key("chat-title-copy")
                        .gap(1.0)
                        .child(
                            text("Octodroid")
                                .key("chat-title")
                                .font(k.ty.ui_medium)
                                .color(c.text_base),
                        )
                        .child(
                            text(subtitle)
                                .key("chat-subtitle")
                                .font(k.ty.small)
                                .color(c.text_muted),
                        ),
                ),
        )
        .child(
            Button::new("New chat")
                .variant(ButtonVariant::GhostMuted)
                .icon(&oc::PLUS)
                .control_size(ControlSize::Small)
                .disabled(s.running || (!active && s.goal.text.trim().is_empty()))
                .on_press(|s: &mut State| {
                    s.clear_timeline();
                    s.goal.replace_text("");
                    s.agent_error = None;
                })
                .build(k)
                .key("new-chat"),
        );

    let scroll = col()
        .key("chat-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: s.running || s.pending_approval.is_some(),
        })
        .child(
            col()
                .key("chat-inner")
                .w_full()
                .px(16.0)
                .py(16.0)
                .child(messages(s, k)),
        );

    col()
        .key("chat-card")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .radius(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_muted)
        .child(header)
        .child(widgets::divider(k, "chat-divider"))
        .child(scroll)
        .child(widgets::divider(k, "composer-divider"))
        .child(composer(s, k))
}

fn messages(s: &State, k: &Kit) -> El {
    if !chat_active(s) {
        return empty_chat(s, k);
    }

    let mut thread = col().key("chat-thread").w_full().gap(18.0);

    for (turn_index, turn) in s.history.iter().enumerate() {
        let view = activity_history(turn_index, turn);
        let mut turn_col = col()
            .key(format!("turn-hist-{turn_index}"))
            .w_full()
            .gap(14.0);
        if !turn.goal.trim().is_empty() {
            turn_col = turn_col.child(user_bubble(&turn.goal, k));
        }
        turn_col = turn_col.child(task_activity(s, &view, k));
        thread = thread.child(turn_col);
    }

    if current_has_content(s) {
        let view = activity_current(s);
        let mut turn_col = col().key("turn-current").w_full().gap(14.0);
        if !s.run_goal.trim().is_empty() {
            turn_col = turn_col.child(user_bubble(&s.run_goal, k));
        }
        turn_col = turn_col.child(task_activity(s, &view, k));
        thread = thread.child(turn_col);
    }

    thread
}

// ---------------------------------------------------------------- task activity rail

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryScope {
    Current,
    History(usize),
}

impl EntryScope {
    fn tag(self) -> String {
        match self {
            EntryScope::Current => "cur".to_string(),
            EntryScope::History(turn) => format!("hist-{turn}"),
        }
    }

    fn toggle(self, s: &mut State, index: usize) {
        match self {
            EntryScope::Current => s.toggle_entry(index),
            EntryScope::History(turn) => s.toggle_history_entry(turn, index),
        }
    }
}

struct ActivityView<'a> {
    scope: EntryScope,
    timeline: &'a [TimelineEntry],
    open_entries: &'a [usize],
    status: RunStatus,
    running: bool,
    live_thought: &'a str,
    live_code: &'a str,
    current_phase: &'a str,
    device: String,
    model: String,
    goal: String,
    turn_error: Option<String>,
    approval: bool,
}

fn activity_current(s: &State) -> ActivityView<'_> {
    let device = s
        .active_device_name()
        .unwrap_or_else(|| "Octodroid Agent".to_string());
    let model = s.config.llm.model.trim().to_string();
    ActivityView {
        scope: EntryScope::Current,
        timeline: &s.timeline,
        open_entries: &s.open_entries,
        status: s.status,
        running: s.running,
        live_thought: &s.live_thought,
        live_code: &s.live_code,
        current_phase: &s.current_phase,
        device,
        model,
        goal: s.run_goal.clone(),
        turn_error: None,
        approval: s.pending_approval.is_some(),
    }
}

fn activity_history(index: usize, turn: &crate::state::HistoryTurn) -> ActivityView<'_> {
    ActivityView {
        scope: EntryScope::History(index),
        timeline: &turn.timeline,
        open_entries: &turn.open_entries,
        status: turn.status,
        running: false,
        live_thought: "",
        live_code: "",
        current_phase: "",
        device: turn.device.clone(),
        model: turn.model.clone(),
        goal: turn.goal.clone(),
        turn_error: turn.error.clone(),
        approval: false,
    }
}

fn enter_animation(target: El) -> El {
    target
        .transition(Transition::opacity().combined(Transition::offset(0.0, 10.0)))
        .transition_motion(
            Curve::tween(0.28, Easing::EASE_OUT),
            Curve::tween(0.16, Easing::EASE_IN),
        )
}

fn task_activity(s: &State, view: &ActivityView<'_>, k: &Kit) -> El {
    let tag = view.scope.tag();
    let mut rows: Vec<(String, El, El, f32, f32, bool)> = Vec::new();

    let (root_key, root_node, root_card) = task_root_row(s, view, k);
    rows.push((root_key, root_node, root_card, 24.0, 12.0, false));

    for (index, entry) in view.timeline.iter().enumerate() {
        if matches!(entry.kind, EntryKind::Info) {
            continue;
        }
        let node = entry_node(entry, k);
        let content = entry_content(s, view, index, entry, k);
        rows.push((
            format!("task-entry-{tag}-{index}"),
            node,
            content,
            6.0,
            19.0,
            true,
        ));
    }

    if matches!(view.scope, EntryScope::Current) {
        if !view.live_thought.trim().is_empty() {
            let content = live_thought_card(view.live_thought, k);
            rows.push((
                "task-live-thought".to_string(),
                node_running(k, "thought-spinner"),
                content,
                6.0,
                19.0,
                true,
            ));
        }

        if !view.live_code.trim().is_empty() {
            let content = live_code_card(view.live_code, k);
            rows.push((
                "task-live-code".to_string(),
                node_running(k, "code-spinner"),
                content,
                6.0,
                19.0,
                true,
            ));
        }

        if view.approval {
            if let Some(content) = approval_inline_card(s, k) {
                rows.push((
                    "task-approval".to_string(),
                    node_warn(k, "approval-node"),
                    content,
                    6.0,
                    19.0,
                    true,
                ));
            }
        } else if view.running
            && view.live_thought.trim().is_empty()
            && view.live_code.trim().is_empty()
        {
            let label = if view.current_phase.is_empty() {
                "Working…".to_string()
            } else {
                view.current_phase.to_string()
            };
            let content = row()
                .key("task-working-row")
                .w_full()
                .pt(2.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(label)
                        .key("working-label")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                );
            rows.push((
                "task-working".to_string(),
                node_running(k, "working-spinner"),
                content,
                6.0,
                19.0,
                true,
            ));
        }
    }

    let last_idx = rows.len().saturating_sub(1);
    let mut rail = col()
        .key(format!("task-activity-{tag}"))
        .w_full()
        .gap(0.0);
    for (idx, (key, node, content, top, node_h, animate)) in rows.into_iter().enumerate() {
        let row_el = task_rail_row(
            key,
            node,
            content,
            k,
            top,
            node_h,
            idx == 0,
            idx == last_idx,
        );
        rail = rail.child(if animate {
            enter_animation(row_el)
        } else {
            row_el
        });
    }

    rail
}

fn task_root_row(s: &State, view: &ActivityView<'_>, k: &Kit) -> (String, El, El) {
    let c = &k.c;
    let subtitle = if view.model.trim().is_empty() {
        "Android control agent".to_string()
    } else {
        view.model.clone()
    };
    let root_border = match view.status {
        RunStatus::Running => c.border_strong,
        RunStatus::Failed => c.danger.border,
        _ => c.border_muted,
    };
    let card = row()
        .key("task-root-card")
        .w_full()
        .radius(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, root_border)
        .padding(12.0)
        .gap(11.0)
        .center_y()
        .motion(Spring::new(0.35, 0.05))
        .child(widgets::app_icon(s, "task-root-icon", 36.0, k))
        .child(
            col()
                .key("task-root-copy")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(view.device.clone())
                        .key("task-root-title")
                        .font(k.ty.ui_medium)
                        .color(c.text_base),
                )
                .child(
                    text(subtitle)
                        .key("task-root-subtitle")
                        .font(k.ty.small)
                        .color(c.text_muted),
                ),
        )
        .child(status_pill_for(view.status, k));

    (
        format!("task-root-{}", view.scope.tag()),
        node_neutral(k, "root-node"),
        card,
    )
}

#[allow(clippy::too_many_arguments)]
fn task_rail_row(
    key: String,
    node: El,
    content: El,
    k: &Kit,
    top: f32,
    node_h: f32,
    is_first: bool,
    is_last: bool,
) -> El {
    let line = k.c.border_muted;
    let top_color = if is_first { Color::TRANSPARENT } else { line };
    let bottom_color = if is_last { Color::TRANSPARENT } else { line };
    row()
        .key(key)
        .w_full()
        .items_stretch()
        .gap(10.0)
        .child(
            col()
                .key("rail")
                .w(22.0)
                .items_center()
                .child(el().key("rail-top").w(1.5).h(top).fill(top_color))
                .child(col().key("rail-node").h(node_h).center().child(node))
                .child(
                    el()
                        .key("rail-bottom")
                        .w(1.5)
                        .grow(1.0)
                        .min_h(0.0)
                        .fill(bottom_color),
                ),
        )
        .child(
            col()
                .key("task-content")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .pb(if is_last { 0.0 } else { 12.0 })
                .child(content),
        )
}

fn node_neutral(k: &Kit, key: &str) -> El {
    el()
        .key(key)
        .size(12.0, 12.0)
        .radius(6.0)
        .fill(k.c.layer_03)
        .border(1.5, k.c.border_strong)
        .motion(Spring::new(0.35, 0.05))
}

fn node_running(k: &Kit, key: &str) -> El {
    col()
        .key(key)
        .size(22.0, 22.0)
        .center()
        .child(
            Spinner::new()
                .size(19.0)
                .color(k.c.text_accent)
                .essential(true)
                .build(k),
        )
}

fn node_done(k: &Kit, key: &str) -> El {
    col()
        .key(key)
        .size(19.0, 19.0)
        .center()
        .motion(Spring::new(0.35, 0.08))
        .child(icon(&oc::CIRCLE_CHECK, 19.0).color(k.c.success.fg))
}

fn node_failed(k: &Kit, key: &str) -> El {
    col()
        .key(key)
        .size(19.0, 19.0)
        .center()
        .child(icon(&oc::CIRCLE_EXCLAMATION, 19.0).color(k.c.danger.fg))
}

fn node_warn(k: &Kit, key: &str) -> El {
    col()
        .key(key)
        .size(19.0, 19.0)
        .center()
        .child(icon(&oc::WARNING, 18.0).color(k.c.warning.fg))
}

fn entry_node(entry: &TimelineEntry, k: &Kit) -> El {
    match entry.kind {
        EntryKind::Observation | EntryKind::Thought => node_done(k, "done-node"),
        EntryKind::Code | EntryKind::Complete => {
            if entry.ok.unwrap_or(true) {
                node_done(k, "done-node")
            } else {
                node_failed(k, "failed-node")
            }
        }
        EntryKind::Error => node_failed(k, "failed-node"),
        EntryKind::Cancelled => node_warn(k, "warn-node"),
        EntryKind::Info => node_neutral(k, "info-node"),
    }
}

fn entry_content(
    s: &State,
    view: &ActivityView<'_>,
    index: usize,
    entry: &TimelineEntry,
    k: &Kit,
) -> El {
    match entry.kind {
        EntryKind::Info => col().key("info-empty"),
        EntryKind::Observation => observation_content(view, index, entry, k),
        EntryKind::Thought => thought_content(view, index, entry, k),
        EntryKind::Code => code_content(view, index, entry, k),
        EntryKind::Complete => {
            let mut col = complete_content(entry, k);
            if !entry.ok.unwrap_or(true) {
                if let Some(actions) = retry_actions(s, view, k) {
                    col = col.child(actions);
                }
            }
            col
        }
        EntryKind::Error => {
            let mut col = error_content(entry, k);
            if let Some(actions) = retry_actions(s, view, k) {
                col = col.child(actions);
            }
            col
        }
        EntryKind::Cancelled => {
            let mut col = cancelled_content(entry, k);
            if let Some(actions) = retry_actions(s, view, k) {
                col = col.child(actions);
            }
            col
        }
    }
}

fn retry_actions(s: &State, view: &ActivityView<'_>, k: &Kit) -> Option<El> {
    let goal = view.goal.trim();
    if goal.is_empty() {
        return None;
    }
    let enabled = !s.running;
    let error = view.turn_error.clone().or_else(|| {
        view.timeline.iter().rev().find_map(|entry| {
            if matches!(entry.kind, EntryKind::Error) && !entry.body.trim().is_empty() {
                Some(entry.body.clone())
            } else {
                None
            }
        })
    });
    let retry_goal = goal.to_string();
    let resume_goal = goal.to_string();
    let scope = view.scope.tag();
    Some(
        row()
            .key(format!("retry-actions-{scope}"))
            .w_full()
            .gap(8.0)
            .center_y()
            .pt(10.0)
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Outline)
                    .icon(&oc::RESET)
                    .control_size(ControlSize::Small)
                    .disabled(!enabled)
                    .on_press(move |s: &mut State| s.retry_goal(retry_goal.clone()))
                    .build(k)
                    .key("retry-run"),
            )
            .child(
                Button::new("Resume")
                    .variant(ButtonVariant::Submit)
                    .icon(&oc::ARROW_RIGHT)
                    .control_size(ControlSize::Small)
                    .disabled(!enabled)
                    .on_press(move |s: &mut State| {
                        s.resume_goal(resume_goal.clone(), error.clone())
                    })
                    .build(k)
                    .key("resume-run"),
            ),
    )
}

fn thought_content(view: &ActivityView<'_>, index: usize, entry: &TimelineEntry, k: &Kit) -> El {
    let open = view.open_entries.contains(&index);
    let body = entry.body.clone();
    let kit = k.clone();
    let scope = view.scope;
    let tag = scope.tag();
    col()
        .key(format!("task-thought-{tag}-{index}"))
        .w_full()
        .pt(1.0)
        .child(
            Collapsible::new("Thoughts", open)
                .key(format!("thought-collapse-{tag}-{index}"))
                .ghost()
                .arrow_always()
                .control_size(ControlSize::Large)
                .on_toggle(move |s: &mut State| scope.toggle(s, index))
                .title_with(move |_, _| {
                    text("Thoughts")
                        .key("title")
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                })
                .child(
                    col()
                        .key("thought-expanded")
                        .w_full()
                        .pt(6.0)
                        .pb(2.0)
                        .child(
                            text(body)
                                .key("thought-text")
                                .font(k.ty.ui)
                                .color(k.c.text_muted)
                                .wrap()
                                .w_full(),
                        ),
                )
                .build(k),
        )
}

fn observation_content(
    view: &ActivityView<'_>,
    index: usize,
    entry: &TimelineEntry,
    k: &Kit,
) -> El {
    let open = view.open_entries.contains(&index);
    let body = entry.body.clone();
    let kit = k.clone();
    let scope = view.scope;
    let tag = scope.tag();
    col()
        .key(format!("task-observation-{tag}-{index}"))
        .w_full()
        .pt(1.0)
        .child(
            Collapsible::new("Screen observed", open)
                .key(format!("observation-collapse-{tag}-{index}"))
                .ghost()
                .arrow_always()
                .control_size(ControlSize::Large)
                .on_toggle(move |s: &mut State| scope.toggle(s, index))
                .title_with(move |_, _| {
                    row()
                        .key("obs-title-row")
                        .gap(7.0)
                        .center_y()
                        .child(
                            text("Screen observed")
                                .key("title")
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_base),
                        )
                        .child(
                            Badge::new("AX tree")
                                .variant(BadgeVariant::Subtle)
                                .build(&kit),
                        )
                })
                .child(
                    col()
                        .key("observation-expanded")
                        .w_full()
                        .pt(6.0)
                        .pb(2.0)
                        .child(observation_block(&body, k)),
                )
                .build(k),
        )
}

fn observation_block(body: &str, k: &Kit) -> El {
    col()
        .key("observation-block")
        .w_full()
        .radius(k.radius.sm)
        .fill(k.c.bg_deep)
        .border(1.0, k.c.border_base)
        .padding(10.0)
        .child(
            text(body.to_string())
                .key("observation-text")
                .font(k.ty.mono)
                .color(k.c.text_muted)
                .wrap_anywhere()
                .w_full(),
        )
}

fn code_content(view: &ActivityView<'_>, index: usize, entry: &TimelineEntry, k: &Kit) -> El {
    let open = view.open_entries.contains(&index);
    let ok = entry.ok.unwrap_or(true);
    let border = if ok {
        k.c.border_muted
    } else {
        k.c.danger.border
    };

    let kit = k.clone();
    let scope = view.scope;
    let tag = scope.tag();
    let title_for_collapse = entry.title.clone();
    let title_for_header = entry.title.clone();
    let subtitle = code_subtitle(entry);
    let body = entry.body.clone();
    let detail = entry.detail.clone();

    let badge = if ok {
        Badge::new("Done")
            .variant(BadgeVariant::Success)
            .icon(&oc::CHECK)
            .build(k)
    } else {
        Badge::new("Failed")
            .variant(BadgeVariant::Danger)
            .icon(&oc::CIRCLE_EXCLAMATION)
            .build(k)
    };

    let icon_tile = col()
        .key("code-icon-tile")
        .size(30.0, 30.0)
        .radius(k.radius.sm)
        .fill(if ok {
            k.c.layer_03
        } else {
            k.c.danger.bg
        })
        .center()
        .child(
            icon(&oc::CODE, 15.0)
                .color(if ok { k.c.icon_base } else { k.c.danger.fg }),
        );

    let mut expanded = col()
        .key("code-expanded")
        .w_full()
        .pt(8.0)
        .gap(8.0)
        .child(code_block(&body, k));
    if !detail.trim().is_empty() {
        expanded = expanded.child(
            text(detail)
                .key("code-detail")
                .font(k.ty.mono)
                .color(if ok {
                    k.c.text_muted
                } else {
                    k.c.danger.fg
                })
                .wrap_anywhere()
                .w_full(),
        );
    }

    col()
        .key(format!("task-code-{tag}-{index}"))
        .w_full()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .border(1.0, border)
        .motion(Spring::new(0.32, 0.06))
        .padding(10.0)
        .child(
            Collapsible::new(title_for_collapse, open)
                .key(format!("code-collapse-{tag}-{index}"))
                .ghost()
                .arrow_always()
                .arrow_end()
                .control_size(ControlSize::Large)
                .grow_header()
                .leading(icon_tile)
                .inline_trailing(badge)
                .on_toggle(move |s: &mut State| scope.toggle(s, index))
                .title_with(move |_, _| {
                    col()
                        .key("code-title-copy")
                        .gap(1.0)
                        .min_w(0.0)
                        .child(
                            text(title_for_header.clone())
                                .key("code-title")
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(subtitle.clone())
                                .key("code-subtitle")
                                .font(kit.ty.small)
                                .color(kit.c.text_muted),
                        )
                })
                .child(expanded)
                .build(k),
        )
}

fn code_subtitle(entry: &TimelineEntry) -> String {
    let actions = entry
        .detail
        .lines()
        .filter(|line| line.starts_with("ok") || line.starts_with("fail"))
        .count();
    let status = if entry.ok.unwrap_or(true) {
        "Completed"
    } else {
        "Failed"
    };
    if actions > 0 {
        format!(
            "{actions} action{} · {status}",
            if actions == 1 { "" } else { "s" }
        )
    } else {
        status.to_string()
    }
}

fn complete_content(entry: &TimelineEntry, k: &Kit) -> El {
    let ok = entry.ok.unwrap_or(true);
    let (title, color) = if ok {
        ("Task complete", k.c.success.fg)
    } else {
        ("Task failed", k.c.danger.fg)
    };
    col()
        .key("task-complete")
        .w_full()
        .pt(2.0)
        .gap(3.0)
        .child(
            row()
                .key("complete-head")
                .gap(8.0)
                .center_y()
                .child(
                    text(title)
                        .key("complete-title")
                        .font(k.ty.ui_medium)
                        .color(color),
                )
                .child(
                    Badge::new(if ok { "Done" } else { "Failed" })
                        .variant(if ok {
                            BadgeVariant::Success
                        } else {
                            BadgeVariant::Danger
                        })
                        .build(k),
                ),
        )
        .child(
            text(entry.body.clone())
                .key("complete-body")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
        )
}

fn error_content(entry: &TimelineEntry, k: &Kit) -> El {
    col()
        .key("task-error")
        .w_full()
        .pt(2.0)
        .gap(5.0)
        .child(
            row()
                .key("error-head")
                .gap(8.0)
                .center_y()
                .child(
                    text(entry.title.clone())
                        .key("error-title")
                        .font(k.ty.ui_medium)
                        .color(k.c.danger.fg),
                )
                .child(
                    Badge::new("Failed")
                        .variant(BadgeVariant::Danger)
                        .build(k),
                ),
        )
        .child(
            text(entry.body.clone())
                .key("error-body")
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap()
                .w_full(),
        )
}

fn cancelled_content(entry: &TimelineEntry, k: &Kit) -> El {
    col()
        .key("task-cancelled")
        .w_full()
        .pt(2.0)
        .gap(5.0)
        .child(
            text(entry.title.clone())
                .key("cancelled-title")
                .font(k.ty.ui_medium)
                .color(k.c.warning.fg),
        )
        .child(
            text(entry.body.clone())
                .key("cancelled-body")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
        )
}

fn approval_inline_card(s: &State, k: &Kit) -> Option<El> {
    let approval = s.pending_approval.as_ref()?;
    let c = &k.c;
    let category = if approval.category.trim().is_empty() {
        "Sensitive action".to_string()
    } else {
        approval.category.trim().to_string()
    };
    let busy = s.approval_busy;

    let mut card = col()
        .key("approval-card")
        .w_full()
        .radius(k.radius.md)
        .fill(c.layer_02)
        .border(1.5, c.warning.border)
        .padding(12.0)
        .gap(10.0)
        .motion(Spring::new(0.35, 0.06))
        .child(
            row()
                .key("inline-approval-head")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    Badge::new(category)
                        .variant(BadgeVariant::Warning)
                        .icon(&oc::WARNING)
                        .build(k),
                )
                .child(
                    Badge::new("Approval required")
                        .variant(BadgeVariant::Subtle)
                        .icon(&oc::MONITOR)
                        .build(k),
                ),
        )
        .child(
            text(approval.prompt.clone())
                .key("inline-approval-prompt")
                .font(k.ty.ui_medium)
                .color(c.text_base)
                .wrap()
                .w_full(),
        );

    if !approval.reason.trim().is_empty() {
        card = card.child(
            text(approval.reason.clone())
                .key("inline-approval-reason")
                .font(k.ty.ui)
                .color(c.text_muted)
                .wrap()
                .w_full(),
        );
    }

    if !approval.action.trim().is_empty() || !approval.package_name.trim().is_empty() {
        let mut details = col()
            .key("inline-approval-details")
            .w_full()
            .gap(5.0)
            .radius(k.radius.sm)
            .fill(c.layer_01)
            .border(1.0, c.border_muted)
            .padding(9.0);
        if !approval.action.trim().is_empty() {
            details = details.child(
                row()
                    .key("inline-action-row")
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text("Action")
                            .key("label")
                            .font(k.ty.small)
                            .color(c.text_faint)
                            .w(52.0),
                    )
                    .child(
                        text(approval.action.clone())
                            .key("value")
                            .font(k.ty.mono)
                            .color(c.text_base)
                            .wrap_anywhere()
                            .grow(1.0)
                            .shrink(),
                    ),
            );
        }
        if !approval.package_name.trim().is_empty() {
            details = details.child(
                row()
                    .key("inline-package-row")
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text("App")
                            .key("label")
                            .font(k.ty.small)
                            .color(c.text_faint)
                            .w(52.0),
                    )
                    .child(
                        text(approval.package_name.clone())
                            .key("value")
                            .font(k.ty.mono)
                            .color(c.text_muted)
                            .wrap_anywhere()
                            .grow(1.0)
                            .shrink(),
                    ),
            );
        }
        card = card.child(details);
    }

    if busy {
        card = card.child(
            row()
                .key("inline-approval-busy")
                .gap(8.0)
                .center_y()
                .child(
                    Spinner::new()
                        .size(13.0)
                        .color(c.text_accent)
                        .essential(true)
                        .build(k),
                )
                .child(
                    text("Sending decision to the phone…")
                        .key("label")
                        .font(k.ty.small)
                        .color(c.text_muted),
                ),
        );
    } else {
        card = card.child(
            text("The agent is paused until you approve or reject this action.")
                .key("inline-approval-hint")
                .font(k.ty.small)
                .color(c.text_faint)
                .wrap()
                .w_full(),
        );
    }

    if let Some(err) = &s.approval_error {
        card = card.child(
            Callout::danger()
                .title("Could not send your decision")
                .description(err.clone())
                .build(k)
                .key("inline-approval-error"),
        );
    }

    card = card.child(
        row()
            .key("inline-approval-actions")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(spacer())
            .child(
                Button::new("Reject")
                    .variant(ButtonVariant::Outline)
                    .icon(&oc::CLOSE)
                    .control_size(ControlSize::Small)
                    .disabled(busy)
                    .on_press(|s: &mut State| s.decide_approval(false))
                    .build(k)
                    .key("inline-approval-reject"),
            )
            .child(
                Button::new(if busy { "Approving…" } else { "Approve" })
                    .variant(ButtonVariant::Submit)
                    .icon(&oc::CHECK)
                    .control_size(ControlSize::Small)
                    .disabled(busy)
                    .on_press(|s: &mut State| s.decide_approval(true))
                    .build(k)
                    .key("inline-approval-approve"),
            ),
    );

    Some(card)
}

fn live_thought_card(body: &str, k: &Kit) -> El {
    col()
        .key("live-thought-card")
        .w_full()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_strong)
        .padding(11.0)
        .gap(6.0)
        .motion(Spring::new(0.32, 0.06))
        .child(
            row()
                .key("live-card-head")
                .gap(8.0)
                .center_y()
                .child(
                    text("Thinking")
                        .key("live-title")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                )
                .child(running_pill(k)),
        )
        .child(
            text(body.to_string())
                .key("live-thought-text")
                .font(k.ty.ui)
                .color(k.c.text_base)
                .wrap()
                .w_full(),
        )
}

fn live_code_card(code: &str, k: &Kit) -> El {
    col()
        .key("live-code-card")
        .w_full()
        .radius(k.radius.md)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_strong)
        .padding(11.0)
        .gap(8.0)
        .motion(Spring::new(0.32, 0.06))
        .child(
            row()
                .key("live-card-head")
                .gap(8.0)
                .center_y()
                .child(
                    text("Preparing actions")
                        .key("live-title")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                )
                .child(running_pill(k)),
        )
        .child(code_block(code, k))
}

fn running_pill(k: &Kit) -> El {
    row()
        .key("running-pill")
        .px(7.0)
        .py(2.0)
        .radius(k.radius.sm)
        .fill(k.c.layer_03)
        .border(1.0, k.c.border_strong)
        .gap(5.0)
        .center_y()
        .motion(Spring::new(0.35, 0.06))
        .child(
            Spinner::new()
                .size(11.0)
                .color(k.c.text_accent)
                .essential(true)
                .build(k),
        )
        .child(
            text("Running")
                .key("running-label")
                .font(k.ty.small_medium)
                .color(k.c.text_accent),
        )
}

fn status_pill_for(status: RunStatus, k: &Kit) -> El {
    let c = &k.c;
    let (label, fg, bg, border, glyph) = match status {
        RunStatus::Idle => ("Ready", c.text_muted, c.layer_03, c.border_muted, &oc::DOT_GRID),
        RunStatus::Running => (
            "Running",
            c.text_accent,
            c.layer_03,
            c.border_strong,
            &oc::STATUS,
        ),
        RunStatus::Completed => (
            "Done",
            c.success.fg,
            c.success.bg,
            c.success.border,
            &oc::CIRCLE_CHECK,
        ),
        RunStatus::Failed => (
            "Failed",
            c.danger.fg,
            c.danger.bg,
            c.danger.border,
            &oc::CIRCLE_EXCLAMATION,
        ),
        RunStatus::Cancelled => (
            "Cancelled",
            c.warning.fg,
            c.warning.bg,
            c.warning.border,
            &oc::WARNING,
        ),
    };

    let mark = if matches!(status, RunStatus::Running) {
        Spinner::new()
            .size(12.0)
            .color(fg)
            .essential(true)
            .build(k)
    } else {
        icon(glyph, 13.0).color(fg)
    };

    row()
        .key("task-status-pill")
        .gap(5.0)
        .center_y()
        .h(24.0)
        .px(8.0)
        .radius(k.radius.sm)
        .fill(bg)
        .border(1.0, border)
        .motion(Spring::new(0.35, 0.06))
        .child(mark)
        .child(
            text(label)
                .key("label")
                .font(k.ty.small_medium)
                .color(fg),
        )
}

// ---------------------------------------------------------------- chat pieces

fn empty_chat(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let suggestions = [
        "Open Settings and turn on Battery Saver",
        "Open Chrome and search for Octodroid",
        "Check what's on my phone screen",
    ];

    let mut chips = row().key("suggestion-chips").gap(8.0).flex_wrap();
    for (i, suggestion) in suggestions.iter().enumerate() {
        let value = suggestion.to_string();
        chips = chips.child(
            row()
                .key(format!("suggestion-{i}"))
                .role("button")
                .label(format!("Use suggestion: {suggestion}"))
                .px(11.0)
                .py(7.0)
                .radius(k.radius.md)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .hover(c.hover)
                .on_press(move |s: &mut State| {
                    s.goal.replace_text(value.clone());
                    s.agent_error = None;
                })
                .child(
                    text(suggestion.to_string())
                        .key("label")
                        .font(k.ty.small)
                        .color(c.text_muted),
                ),
        );
    }

    col()
        .key("chat-empty")
        .w_full()
        .grow(1.0)
        .min_h(330.0)
        .center()
        .gap(10.0)
        .px(28.0)
        .child(widgets::app_icon(s, "chat-empty-icon", 54.0, k))
        .child(
            text("How can I help with your phone?")
                .key("empty-title")
                .font(widgets::PAGE_TITLE)
                .color(c.text_base),
        )
        .child(
            text(if s.active_device_name().is_none() {
                "Pair your phone on the Devices page, then ask Octodroid to do something. It will show its task progress, actions, and live screen observations here."
            } else {
                "Describe a goal in plain language. Octodroid reads the screen with fast OCR, runs deterministic actions, and shows each step here."
            })
            .key("empty-desc")
            .font(k.ty.ui)
            .color(c.text_muted)
            .wrap()
            .align(Align::Center)
            .max_w(520.0),
        )
        .child(chips)
}

fn user_bubble(goal: &str, k: &Kit) -> El {
    let c = &k.c;
    row()
        .key("user-message")
        .w_full()
        .gap(10.0)
        .child(spacer())
        .child(
            col()
                .key("user-bubble")
                .w_fit()
                .max_w(520.0)
                .gap(3.0)
                .radius(k.radius.lg)
                .fill(c.layer_03)
                .border(1.0, c.border_strong)
                .px(13.0)
                .py(9.0)
                .child(
                    text("You")
                        .key("user-label")
                        .font(k.ty.small_medium)
                        .color(c.text_accent),
                )
                .child(
                    text(goal.to_string())
                        .key("user-text")
                        .font(k.ty.ui)
                        .color(c.text_base)
                        .wrap_anywhere(),
                ),
        )
}

fn code_block(code: &str, k: &Kit) -> El {
    col()
        .key("code-block")
        .w_full()
        .radius(k.radius.sm)
        .fill(k.c.bg_deep)
        .border(1.0, k.c.border_base)
        .padding(10.0)
        .child(
            text(code.to_string())
                .key("code-text")
                .font(k.ty.mono)
                .color(k.c.text_base)
                .wrap_anywhere()
                .w_full(),
        )
}

fn composer(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let device_label = match s.active_device_name() {
        Some(name) => name,
        None => "No device paired".to_string(),
    };
    let device_color = if s.active_device_name().is_some() {
        c.text_muted
    } else {
        c.warning.fg
    };
    let can_send = !s.running && !s.goal.text.trim().is_empty();

    let mut actions = row()
        .key("composer-actions")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(icon(&oc::SERVER, 13.0).color(device_color))
        .child(
            text(device_label)
                .key("device-label")
                .font(k.ty.small)
                .color(device_color),
        )
        .child(el().w(8.0).h(1.0))
        .child(icon(&oc::PROVIDERS, 13.0).color(c.icon_muted))
        .child(
            text(s.config.llm.model.clone())
                .key("model-label")
                .font(k.ty.small)
                .color(c.text_muted),
        )
        .child(spacer());

    if s.running {
        actions = actions.child(
            Button::new(if s.stopping { "Stopping…" } else { "Stop" })
                .variant(ButtonVariant::Danger)
                .icon(&oc::STOP)
                .disabled(s.stopping)
                .on_press(|s: &mut State| s.stop_run())
                .build(k)
                .key("stop-run"),
        );
    } else {
        actions = actions.child(
            Button::new("Send")
                .variant(ButtonVariant::Submit)
                .icon(&oc::ARROW_RIGHT)
                .disabled(!can_send)
                .on_press(|s: &mut State| s.start_run())
                .build(k)
                .key("send-goal"),
        );
    }

    col()
        .key("composer-bar")
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .child(
            col()
                .key("composer-input")
                .w_full()
                .radius(k.radius.lg)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .px(8.0)
                .py(6.0)
                .child(
                    TextArea::new(&s.goal)
                        .plain()
                        .auto_grow(2, 6)
                        .width(None)
                        .return_inserts_newline(false)
                        .placeholder("Message Octodroid…")
                        .on_edit(|s: &mut State| &mut s.goal)
                        .on_submit(|s: &mut State, _tx: &mut rune::Tx| s.start_run())
                        .build(k)
                        .key("goal-input"),
                ),
        )
        .child(actions)
}

fn preview_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let mut title_row = row()
        .key("preview-title-row")
        .gap(8.0)
        .center_y()
        .child(icon(&oc::PHOTO, 15.0).color(c.icon_muted))
        .child(
            text("Phone")
                .key("preview-title")
                .font(k.ty.ui_medium)
                .color(c.text_base),
        );
    if s.preview_stop.is_some() && s.preview_error.is_none() {
        let dot = if s.running {
            Spinner::new()
                .size(10.0)
                .color(c.text_accent)
                .essential(true)
                .build(k)
        } else {
            el().size(6.0, 6.0).radius(3.0).fill(c.success.fg)
        };
        let label_color = if s.running { c.text_accent } else { c.success.fg };
        title_row = title_row.child(
            row()
                .key("live-badge")
                .gap(5.0)
                .center_y()
                .h(20.0)
                .px(7.0)
                .radius(k.radius.sm)
                .fill(c.layer_03)
                .border(1.0, if s.running { c.border_strong } else { c.border_muted })
                .motion(Spring::new(0.35, 0.06))
                .child(dot)
                .child(
                    text("Live")
                        .key("live-label")
                        .font(k.ty.small_medium)
                        .color(label_color),
                ),
        );
    }
    let header = row()
        .key("preview-header")
        .w_full()
        .px(12.0)
        .py(9.0)
        .justify_between()
        .center_y()
        .child(title_row)
        .child(
            IconButton::new(&oc::RESET)
                .variant(IconButtonVariant::Ghost)
                .label("Refresh snapshot")
                .control_size(ControlSize::Small)
                .disabled(s.preview_busy)
                .on_press(|s: &mut State| s.refresh_preview())
                .build(k)
                .key("refresh-preview"),
        );

    let mut body = col()
        .key("preview-body")
        .w_full()
        .px(12.0)
        .py(12.0)
        .gap(10.0);

    if let Some(preview) = &s.preview {
        if let Some(pixels) = &preview.pixels {
            body = body.child(
                col()
                    .key("phone-frame")
                    .w_full()
                    .h(332.0)
                    .radius(18.0)
                    .clip_rounded(18.0)
                    .fill(c.bg_deep)
                    .border(1.0, c.border_base)
                    .child(
                        el()
                            .key("phone-screen")
                            .w_full()
                            .h_full()
                            .pixels_fit(pixels, SurfaceFit::Fit),
                    ),
            );
        } else {
            body = body.child(placeholder(
                k,
                "Snapshot received without an image",
                "The accessibility tree is still available below.",
            ));
        }
        let status_line = if preview.package.is_empty() {
            format!("{} nodes · tier {}", preview.nodes, preview.tier)
        } else {
            format!(
                "{} · {} nodes · tier {}",
                preview.package, preview.nodes, preview.tier
            )
        };
        body = body.child(
            row()
                .key("preview-meta")
                .w_full()
                .gap(6.0)
                .center_y()
                .child(el().size(6.0, 6.0).radius(3.0).fill(c.success.fg))
                .child(
                    text(status_line)
                        .key("preview-meta-text")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .grow(1.0)
                        .shrink(),
                ),
        );
        body = body.child(
            col()
                .key("screen-text-box")
                .w_full()
                .max_h(150.0)
                .radius(k.radius.md)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .padding(9.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(
                    text(preview.screen_text.clone())
                        .key("screen-text")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap_anywhere()
                        .w_full(),
                ),
        );
    } else if s.preview_busy {
        body = body.child(placeholder(
            k,
            "Reading the phone screen…",
            "Fetching /snapshot from the bridge.",
        ));
    } else {
        let (title, desc) = if let Some(err) = &s.preview_error {
            ("Snapshot unavailable", err.as_str())
        } else {
            (
                "No snapshot yet",
                "Pair a device, then refresh to preview the current phone screen.",
            )
        };
        body = body.child(placeholder(k, title, desc));
    }

    if s.preview.is_some() {
        if let Some(err) = &s.preview_error {
            body = body.child(
                text(err.clone())
                    .key("preview-error")
                    .font(k.ty.small)
                    .color(c.danger.fg)
                    .wrap(),
            );
        }
    }

    col()
        .key("preview-card")
        .w_full()
        .radius(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_muted)
        .child(header)
        .child(widgets::divider(k, "preview-divider"))
        .child(body)
}

fn placeholder(k: &Kit, title: &str, desc: &str) -> El {
    col()
        .key("snapshot-placeholder")
        .w_full()
        .h(220.0)
        .center()
        .gap(8.0)
        .px(18.0)
        .radius(14.0)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_muted)
        .child(icon(&oc::PHOTO, 26.0).color(k.c.icon_faint))
        .child(
            text(title.to_string())
                .key("placeholder-title")
                .font(k.ty.ui_medium)
                .color(k.c.text_muted),
        )
        .child(
            text(desc.to_string())
                .key("placeholder-desc")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap()
                .align(Align::Center),
        )
}

fn metrics_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let m = &s.metrics;
    let ttft = if m.ttft_ms > 0.0 {
        format_duration_ms(m.ttft_ms.round() as u64)
    } else {
        "—".to_string()
    };
    let speed = if m.tokens_per_sec > 0.0 {
        format!("{:.1} tok/s", m.tokens_per_sec)
    } else {
        "—".to_string()
    };
    let tokens = if m.tokens_in > 0 || m.tokens_out > 0 {
        format!("{} / {}", m.tokens_in, m.tokens_out)
    } else {
        "—".to_string()
    };
    let elapsed = if m.elapsed_ms > 0 {
        format_duration_ms(m.elapsed_ms)
    } else {
        "—".to_string()
    };

    let mut body = col()
        .key("metrics-body")
        .w_full()
        .px(12.0)
        .py(12.0)
        .gap(8.0)
        .child(
            row()
                .key("metric-row-1")
                .w_full()
                .gap(8.0)
                .child(widgets::stat_tile(k, "stat-ttft", "TTFT", &ttft))
                .child(widgets::stat_tile(k, "stat-speed", "Throughput", &speed)),
        )
        .child(
            row()
                .key("metric-row-2")
                .w_full()
                .gap(8.0)
                .child(widgets::stat_tile(
                    k,
                    "stat-steps",
                    "Steps",
                    &m.steps.to_string(),
                ))
                .child(widgets::stat_tile(
                    k,
                    "stat-actions",
                    "Actions",
                    &m.actions.to_string(),
                )),
        )
        .child(
            row()
                .key("metric-row-3")
                .w_full()
                .gap(8.0)
                .child(widgets::stat_tile(k, "stat-elapsed", "Elapsed", &elapsed))
                .child(widgets::stat_tile(
                    k,
                    "stat-tokens",
                    "Tokens in / out",
                    &tokens,
                )),
        );

    if m.step_total_ms > 0 {
        let step_line = format!(
            "Last step · TTFT {} · model {} · total {}",
            format_duration_ms(m.step_ttft_ms),
            format_duration_ms(m.step_llm_ms),
            format_duration_ms(m.step_total_ms)
        );
        body = body.child(
            text(step_line)
                .key("step-timing")
                .font(k.ty.small)
                .color(c.text_faint)
                .wrap(),
        );
    }

    if let Some(HealthState::Ok(info)) = s.health_for_active() {
        if info.paused || info.needs_human {
            body = body.child(
                text(format!(
                    "Phone bridge is {}",
                    if !info.paused_reason.is_empty() {
                        info.paused_reason.clone()
                    } else if info.needs_human {
                        "waiting for a human".to_string()
                    } else {
                        "paused".to_string()
                    }
                ))
                .key("phone-paused")
                .font(k.ty.small)
                .color(c.warning.fg)
                .wrap(),
            );
        }
    }

    let header = row()
        .key("metrics-header")
        .w_full()
        .px(12.0)
        .py(9.0)
        .justify_between()
        .center_y()
        .child(
            row()
                .key("metrics-title-row")
                .gap(8.0)
                .center_y()
                .child(icon(&oc::STATUS, 15.0).color(c.icon_muted))
                .child(
                    text("Timing")
                        .key("metrics-title")
                        .font(k.ty.ui_medium)
                        .color(c.text_base),
                ),
        )
        .child(
            row()
                .key("open-settings")
                .gap(4.0)
                .center_y()
                .px(6.0)
                .py(3.0)
                .radius(k.radius.sm)
                .hover(c.hover)
                .role("button")
                .label("Open model settings")
                .on_press(|s: &mut State| s.page = Page::Settings)
                .child(
                    text("Settings")
                        .key("settings-link")
                        .font(k.ty.small)
                        .color(c.text_muted),
                )
                .child(icon(&oc::ARROW_RIGHT, 12.0).color(c.icon_faint)),
        );

    col()
        .key("metrics-card")
        .w_full()
        .radius(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_muted)
        .child(header)
        .child(widgets::divider(k, "metrics-divider"))
        .child(body)
}
