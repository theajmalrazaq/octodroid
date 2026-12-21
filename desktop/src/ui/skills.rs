//! Skills page: inspect and toggle the built-in agent skills injected into the system prompt.

use rune::{El, col, icon, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Switch,
};
use rune_theme_opencode::icons as oc;

use crate::core::skills;
use crate::state::State;
use crate::ui::widgets;
use crate::ui::scroll_page;

pub fn page(s: &State, k: &Kit) -> El {
    let enabled_count = skills::SKILLS
        .iter()
        .filter(|sk| s.skill_enabled(sk.id))
        .count();
    let header = widgets::page_header(
        k,
        "Skills",
        "Built-in playbooks that shape how the agent reads screens and acts. Toggle them on or off; changes save immediately.",
        Some(
            Badge::new(format!("{enabled_count} / {} enabled", skills::SKILLS.len()))
                .variant(BadgeVariant::Subtle)
                .icon(&oc::EXTENSIONS)
                .build(k)
                .key("skills-count"),
        ),
    );

    let selected = s.selected_skill.min(skills::SKILLS.len().saturating_sub(1));

    let list_card = skills_list(s, k, selected);
    let detail_card = skill_detail(s, k, selected);

    let body = col()
        .key("skills-column")
        .w_full()
        .gap(18.0)
        .child(header)
        .child(
            row()
                .key("skills-body")
                .w_full()
                .gap(16.0)
                .items_start()
                .child(col().key("skills-left").w(330.0).shrink().child(list_card))
                .child(col().key("skills-right").grow(1.0).shrink().min_w(0.0).child(detail_card)),
        );

    scroll_page("skills-scroll", body, k)
}

fn skills_list(s: &State, k: &Kit, selected: usize) -> El {
    let c = &k.c;
    let mut list = col().key("skill-rows").w_full().gap(4.0);

    for (idx, skill) in skills::SKILLS.iter().enumerate() {
        let is_selected = idx == selected;
        let enabled = s.skill_enabled(skill.id);
        let skill_id = skill.id;

        let row_el = row()
            .key(format!("skill-row-{}", skill.id))
            .role("button")
            .label(format!("Inspect {}", skill.name))
            .w_full()
            .gap(10.0)
            .center_y()
            .px(10.0)
            .py(9.0)
            .radius(k.radius.md)
            .fill(if is_selected { c.layer_03 } else { c.layer_01 })
            .border(
                1.0,
                if is_selected {
                    c.border_strong
                } else {
                    c.border_muted
                },
            )
            .hover(c.hover)
            .on_press(move |s: &mut State| s.selected_skill = idx)
            .child(
                rune::el()
                    .key("skill-icon")
                    .size(28.0, 28.0)
                    .radius(k.radius.sm)
                    .fill(if is_selected { c.bg_accent } else { c.layer_02 })
                    .center()
                    .child(
                        icon(icon_for(skill.id), 15.0).color(if is_selected {
                            c.text_accent
                        } else {
                            c.icon_muted
                        }),
                    ),
            )
            .child(
                col()
                    .key("skill-copy")
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(skill.name)
                            .key("name")
                            .font(k.ty.ui_medium)
                            .color(c.text_base),
                    )
                    .child(
                        text(skill.category)
                            .key("category")
                            .font(k.ty.small)
                            .color(c.text_faint),
                    ),
            )
            .child(
                col()
                    .key("skill-switch-wrap")
                    .on_press(|_: &mut State| {})
                    .child(
                        Switch::new(enabled)
                            .key(format!("skill-switch-{}", skill.id))
                            .label(skill.name)
                            .hide_label()
                            .on_toggle(move |s: &mut State| s.toggle_skill(skill_id))
                            .build(k),
                    ),
            );
        list = list.child(row_el);
    }

    let inner = col()
        .key("skills-list-inner")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .child(
            row()
                .key("skills-list-head")
                .w_full()
                .px(4.0)
                .py(2.0)
                .justify_between()
                .center_y()
                .child(
                    text("Installed skills")
                        .key("title")
                        .font(widgets::CARD_TITLE)
                        .color(c.text_base),
                )
                .child(
                    Button::new("Enable all")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .disabled(skills::SKILLS.iter().all(|sk| s.skill_enabled(sk.id)))
                        .on_press(|s: &mut State| {
                            s.config.enabled_skills = skills::default_enabled_skills();
                            s.auto_save_config();
                        })
                        .build(k)
                        .key("enable-all-skills"),
                ),
        )
        .child(list);

    widgets::card(k, "skills-list-card", inner)
}

fn icon_for(id: &str) -> &'static rune::Icon {
    match id {
        "android-control" => &oc::SERVER,
        "deterministic-actions" | "octoscript" => &oc::CODE,
        "safe-automation" => &oc::SHIELD,
        "screen-reading" => &oc::MAGNIFYING_GLASS,
        "agent-loop" => &oc::BRAIN,
        _ => &oc::EXTENSIONS,
    }
}

fn skill_detail(s: &State, k: &Kit, idx: usize) -> El {
    let c = &k.c;
    let Some(skill) = skills::SKILLS.get(idx) else {
        return widgets::card(
            k,
            "skill-detail-card",
            col()
                .key("skill-detail-empty")
                .padding(24.0)
                .child(text("No skill selected").color(c.text_muted)),
        );
    };
    let enabled = s.skill_enabled(skill.id);
    let skill_id = skill.id;

    let header = row()
        .key("skill-detail-head")
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            rune::el()
                .key("detail-icon")
                .size(38.0, 38.0)
                .radius(k.radius.md)
                .fill(c.layer_03)
                .center()
                .child(icon(icon_for(skill.id), 19.0).color(c.icon_base)),
        )
        .child(
            col()
                .key("detail-copy")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text(skill.name)
                        .key("detail-name")
                        .font(widgets::PAGE_TITLE)
                        .color(c.text_base),
                )
                .child(
                    row()
                        .key("detail-meta")
                        .gap(6.0)
                        .center_y()
                        .child(
                            Badge::new(skill.category)
                                .variant(BadgeVariant::Accent)
                                .build(k),
                        )
                        .child(
                            Badge::new(skill.source)
                                .variant(BadgeVariant::Subtle)
                                .build(k),
                        ),
                ),
        )
        .child(
            Switch::new(enabled)
                .key(format!("detail-switch-{}", skill.id))
                .label(format!("Enable {}", skill.name))
                .hide_label()
                .on_toggle(move |s: &mut State| s.toggle_skill(skill_id))
                .build(k),
        );

    let inner = col()
        .key("skill-detail-inner")
        .w_full()
        .padding(18.0)
        .gap(14.0)
        .child(header)
        .child(
            text(skill.summary)
                .key("skill-summary")
                .font(k.ty.ui)
                .color(c.text_muted)
                .wrap()
                .w_full(),
        )
        .child(widgets::divider(k, "skill-divider"))
        .child(
            row()
                .key("prompt-label-row")
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    text("INJECTED PROMPT")
                        .key("prompt-label")
                        .font(widgets::SECTION_TITLE)
                        .color(c.text_faint),
                )
                .child(
                    Badge::new(if enabled { "Active" } else { "Off" })
                        .variant(if enabled {
                            BadgeVariant::Success
                        } else {
                            BadgeVariant::Neutral
                        })
                        .build(k),
                ),
        )
        .child(
            col()
                .key("skill-prompt-box")
                .w_full()
                .radius(k.radius.md)
                .fill(c.bg_deep)
                .border(1.0, c.border_muted)
                .padding(14.0)
                .child(
                    text(skill.body)
                        .key("skill-body")
                        .font(k.ty.mono)
                        .color(c.text_muted)
                        .wrap_anywhere()
                        .w_full(),
                ),
        );

    widgets::card(k, "skill-detail-card", inner)
}
