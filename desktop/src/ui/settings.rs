//! Settings page: provider, model credentials, agent behavior, and custom instructions.

use rune::{El, col, icon, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, IconButton,
    IconButtonVariant, Kit, TextArea, TextInput,
};
use rune_theme_opencode::icons as oc;

use crate::core::config;
use crate::core::providers;
use crate::state::State;
use crate::ui::widgets;
use crate::ui::scroll_page;

pub fn page(s: &State, k: &Kit) -> El {
    let header = widgets::page_header(
        k,
        "Settings",
        "Bring your own model. Keys are stored locally with owner-only permissions.",
        Some(
            Button::new("Save changes")
                .variant(ButtonVariant::Submit)
                .icon(&oc::CHECK)
                .on_press(|s: &mut State| s.save_settings())
                .build(k)
                .key("save-settings"),
        ),
    );

    let mut body = col().key("settings-column").w_full().gap(18.0).child(header);

    if let Some(err) = &s.settings_error {
        body = body.child(
            Callout::danger()
                .title("Check these settings")
                .description(err.clone())
                .build(k)
                .key("settings-error"),
        );
    } else if s.settings_saved {
        body = body.child(
            Callout::success()
                .title("Settings saved")
                .description("The agent will use this provider and instructions on the next run.")
                .build(k)
                .key("settings-saved"),
        );
    }

    body = body
        .child(provider_card(s, k))
        .child(model_card(s, k))
        .child(agent_card(s, k))
        .child(instructions_card(s, k));

    scroll_page("settings-scroll", body, k)
}

fn provider_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let mut grid = row().key("provider-grid").w_full().gap(8.0).flex_wrap();
    for preset in providers::PROVIDERS {
        let selected = s.config.llm.provider == preset.id;
        grid = grid.child(
            row()
                .key(format!("provider-{}", preset.id))
                .role("button")
                .label(format!("Use {}", preset.name))
                .px(10.0)
                .h(32.0)
                .gap(7.0)
                .center_y()
                .radius(k.radius.md)
                .fill(if selected { c.layer_03 } else { c.layer_01 })
                .border(
                    1.0,
                    if selected {
                        c.border_strong
                    } else {
                        c.border_muted
                    },
                )
                .hover(c.hover)
                .on_press(move |s: &mut State| s.select_provider(preset.id))
                .child(
                    el_dot(k, selected),
                )
                .child(
                    text(preset.name)
                        .key("label")
                        .font(if selected {
                            k.ty.ui_medium
                        } else {
                            k.ty.ui
                        })
                        .color(if selected { c.text_base } else { c.text_muted }),
                ),
        );
    }

    let card_inner = col()
        .key("provider-inner")
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(
            col()
                .key("provider-copy")
                .gap(3.0)
                .child(
                    text("Provider preset")
                        .key("title")
                        .font(widgets::CARD_TITLE)
                        .color(c.text_base),
                )
                .child(
                    text("Pick a provider to prefill its OpenAI-compatible endpoint and a sensible default model.")
                        .key("desc")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
        )
        .child(grid);

    widgets::card(k, "provider-card", card_inner)
}

fn el_dot(k: &Kit, selected: bool) -> El {
    if selected {
        icon(&oc::CIRCLE_CHECK, 14.0).color(k.c.text_accent)
    } else {
        rune::el()
            .size(14.0, 14.0)
            .center()
            .child(rune::el().size(6.0, 6.0).radius(3.0).fill(k.c.icon_faint))
    }
}

fn field_label(k: &Kit, title: &str, desc: &str) -> El {
    col()
        .key("field-label")
        .w_full()
        .gap(2.0)
        .child(
            text(title.to_string())
                .key("title")
                .font(k.ty.small_medium)
                .color(k.c.text_base),
        )
        .child(
            text(desc.to_string())
                .key("desc")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap(),
        )
}

fn model_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let provider_id = s.config.llm.provider.as_str();
    let stored = s
        .config
        .llm
        .keys
        .get(provider_id)
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    let env_available = config::env_key_available(provider_id);

    let mut key_badges = row().key("key-badges").gap(6.0).center_y();
    if stored {
        key_badges = key_badges.child(
            Badge::new("Key stored")
                .variant(BadgeVariant::Success)
                .icon(&oc::LOCK)
                .build(k),
        );
    }
    if env_available {
        if let Some(env_name) = config::env_var_name(provider_id) {
            key_badges = key_badges.child(
                Badge::new(format!("{env_name} detected"))
                    .variant(BadgeVariant::Subtle)
                    .icon(&oc::KEYBOARD)
                    .build(k),
            );
        }
    }

    let key_input = TextInput::new(&s.api_key_edit)
        .label("API key")
        .placeholder("Paste your API key")
        .width(None)
        .clear_button()
        .on_edit(|s: &mut State| &mut s.api_key_edit);
    let key_input = if s.show_api_key {
        key_input
    } else {
        key_input.secure()
    }
    .build(k);

    let key_row = row()
        .key("api-key-row")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(col().key("api-key-input").grow(1.0).shrink().min_w(0.0).child(key_input))
        .child(
            IconButton::new(if s.show_api_key { &oc::EYE } else { &oc::LOCK })
                .variant(IconButtonVariant::Outline)
                .label(if s.show_api_key {
                    "Hide API key"
                } else {
                    "Show API key"
                })
                .on_press(|s: &mut State| s.show_api_key = !s.show_api_key)
                .build(k)
                .key("toggle-key-visibility"),
        );

    let inner = col()
        .key("model-inner")
        .w_full()
        .padding(16.0)
        .gap(14.0)
        .child(
            row()
                .key("model-head")
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    col()
                        .key("model-copy")
                        .gap(3.0)
                        .child(
                            text("Model & credentials")
                                .key("title")
                                .font(widgets::CARD_TITLE)
                                .color(c.text_base),
                        )
                        .child(
                            text("Any OpenAI Chat Completions compatible endpoint works, including local servers.")
                                .key("desc")
                                .font(k.ty.small)
                                .color(c.text_muted)
                                .wrap(),
                        ),
                )
                .child(key_badges.clone()),
        )
        .child(
            col()
                .key("base-url-field")
                .w_full()
                .gap(5.0)
                .child(field_label(
                    k,
                    "Base URL",
                    "For example https://api.openai.com/v1 or http://localhost:11434/v1",
                ))
                .child(
                    TextInput::new(&s.base_url_edit)
                        .label("Base URL")
                        .placeholder("https://api.example.com/v1")
                        .leading_icon(&oc::LINK)
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.base_url_edit)
                        .build(k)
                        .key("base-url-input"),
                ),
        )
        .child(
            col()
                .key("model-field")
                .w_full()
                .gap(5.0)
                .child(field_label(k, "Model", "The model identifier sent with each request."))
                .child(
                    TextInput::new(&s.model_edit)
                        .label("Model")
                        .placeholder("gpt-4o-mini")
                        .leading_icon(&oc::PROVIDERS)
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.model_edit)
                        .build(k)
                        .key("model-input"),
                ),
        )
        .child(
            col()
                .key("api-key-field")
                .w_full()
                .gap(5.0)
                .child(
                    row()
                        .key("api-key-label-row")
                        .w_full()
                        .justify_between()
                        .center_y()
                        .child(field_label(
                            k,
                            "API key",
                            "Stored in ~/.config/octodroid/config.json with mode 0600. Leave empty to use an environment variable on hosted providers.",
                        )),
                )
                .child(key_row),
        );

    widgets::card(k, "model-card", inner)
}

fn agent_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let max_steps = if s.config.llm.max_steps == 0 {
        crate::core::llm::DEFAULT_MAX_STEPS
    } else {
        s.config.llm.max_steps
    };
    let temp = s.config.llm.temperature;

    let steps_stepper = row()
        .key("steps-stepper")
        .gap(4.0)
        .center_y()
        .child(
            Button::new("−")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(max_steps <= 1)
                .on_press(|s: &mut State| {
                    let cur = if s.config.llm.max_steps == 0 {
                        crate::core::llm::DEFAULT_MAX_STEPS
                    } else {
                        s.config.llm.max_steps
                    };
                    s.config.llm.max_steps = cur.saturating_sub(5).max(1);
                    s.settings_saved = false;
                })
                .build(k)
                .key("steps-dec"),
        )
        .child(
            text(format!("{max_steps}"))
                .key("steps-value")
                .font(k.ty.ui_medium)
                .color(c.text_base),
        )
        .child(
            Button::new("+")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(max_steps >= 200)
                .on_press(|s: &mut State| {
                    let cur = if s.config.llm.max_steps == 0 {
                        crate::core::llm::DEFAULT_MAX_STEPS
                    } else {
                        s.config.llm.max_steps
                    };
                    s.config.llm.max_steps = (cur + 5).min(200);
                    s.settings_saved = false;
                })
                .build(k)
                .key("steps-inc"),
        );

    let temp_stepper = row()
        .key("temp-stepper")
        .gap(4.0)
        .center_y()
        .child(
            Button::new("−")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(temp <= 0.0)
                .on_press(|s: &mut State| {
                    s.config.llm.temperature = ((s.config.llm.temperature - 0.1).max(0.0) * 10.0).round() / 10.0;
                    s.settings_saved = false;
                })
                .build(k)
                .key("temp-dec"),
        )
        .child(
            text(format!("{temp:.1}"))
                .key("temp-value")
                .font(k.ty.ui_medium)
                .color(c.text_base),
        )
        .child(
            Button::new("+")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(temp >= 2.0)
                .on_press(|s: &mut State| {
                    s.config.llm.temperature = ((s.config.llm.temperature + 0.1).min(2.0) * 10.0).round() / 10.0;
                    s.settings_saved = false;
                })
                .build(k)
                .key("temp-inc"),
        );

    let inner = col()
        .key("agent-inner")
        .w_full()
        .padding(16.0)
        .gap(2.0)
        .child(
            col()
                .key("agent-copy")
                .gap(3.0)
                .pb(6.0)
                .child(
                    text("Agent behavior")
                        .key("title")
                        .font(widgets::CARD_TITLE)
                        .color(c.text_base),
                )
                .child(
                    text("Controls how many turns the agent may take and which optional inputs it receives.")
                        .key("desc")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
        )
        .child(widgets::toggle_row(
            k,
            "vision-row",
            "Send screenshots to the model",
            "Attach the phone snapshot image each turn. Requires a vision-capable model.",
            s.config.llm.vision,
            |s: &mut State| {
                s.config.llm.vision = !s.config.llm.vision;
                s.settings_saved = false;
            },
        ))
        .child(widgets::divider(k, "agent-div-vision"))
        .child(widgets::toggle_row(
            k,
            "fast-ocr-row",
            "Fast OCR on phone",
            "Merge the phone's on-device ML Kit OCR into every observation for deterministic text matching.",
            s.config.llm.fast_ocr,
            |s: &mut State| {
                s.config.llm.fast_ocr = !s.config.llm.fast_ocr;
                s.settings_saved = false;
            },
        ))
        .child(widgets::divider(k, "agent-div-1"))
        .child(widgets::toggle_row(
            k,
            "safe-row",
            "Confirm risky actions",
            "Always inject the safe-automation guardrails into the system prompt.",
            s.config.confirm_actions,
            |s: &mut State| {
                s.config.confirm_actions = !s.config.confirm_actions;
                s.settings_saved = false;
            },
        ))
        .child(widgets::divider(k, "agent-div-2"))
        .child(widgets::setting_row(
            k,
            "steps-row",
            "Maximum steps",
            "Upper bound on model turns before the run stops. 5-step increments.",
            steps_stepper,
        ))
        .child(widgets::divider(k, "agent-div-3"))
        .child(widgets::setting_row(
            k,
            "temp-row",
            "Temperature",
            "0.0 is deterministic and best for tool-driven phone control.",
            temp_stepper,
        ));

    widgets::card(k, "agent-card", inner)
}

fn instructions_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let inner = col()
        .key("instructions-inner")
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .child(
            col()
                .key("instructions-copy")
                .gap(3.0)
                .child(
                    text("Custom instructions")
                        .key("title")
                        .font(widgets::CARD_TITLE)
                        .color(c.text_base),
                )
                .child(
                    text("Appended to the built-in skill prompt on every run. Use it for preferred apps, language, or style.")
                        .key("desc")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
        )
        .child(
            col()
                .key("instructions-field")
                .w_full()
                .radius(k.radius.md)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .px(6.0)
                .py(4.0)
                .child(
                    TextArea::new(&s.custom_instructions_edit)
                        .plain()
                        .auto_grow(3, 8)
                        .width(None)
                        .return_inserts_newline(true)
                        .placeholder("e.g. Use Firefox instead of Chrome. Keep the final message under two sentences.")
                        .on_edit(|s: &mut State| &mut s.custom_instructions_edit)
                        .build(k)
                        .key("instructions-input"),
                ),
        );

    widgets::card(k, "instructions-card", inner)
}
