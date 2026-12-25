//! Settings page: provider, model credentials, agent behavior, and custom instructions.

use rune::{El, col, icon, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, IconButton,
    IconButtonVariant, Kit, TextArea, TextInput,
};
use crate::ui::lucide as oc;
use crate::ui::provider_icons;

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
        .child(profiles_card(s, k))
        .child(agent_card(s, k))
        .child(trace_card(s, k))
        .child(jev_card(s, k))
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
                    icon(provider_icons::for_provider(preset.id), 15.0)
                        .color(if selected { c.text_accent } else { c.text_muted }),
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


fn profiles_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let planner = s.config.llm.planner_profile.as_str();
    let executor = s.config.llm.executor_profile.as_str();

    let mut list = col().key("profiles-list").w_full().gap(8.0);
    if s.config.llm.profiles.is_empty() {
        list = list.child(
            text("No named profiles yet. Add one below, then assign it to the planner, executor, or fallback chain.")
                .key("profiles-empty")
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap(),
        );
    }
    for profile in &s.config.llm.profiles {
        let name = profile.name.clone();
        let in_plan = planner == name;
        let in_exec = executor == name;
        let in_fallback = s.config.llm.fallback_profiles.iter().any(|p| p == &name);
        let n_use = name.clone();
        let n_plan = name.clone();
        let n_exec = name.clone();
        let n_fallback = name.clone();
        let n_remove = name.clone();
        list = list.child(
            row()
                .key(format!("profile-row-{name}"))
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .radius(k.radius.md)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .padding(10.0)
                .child(
                    col()
                        .key("profile-copy")
                        .grow(1.0)
                        .shrink()
                        .min_w(140.0)
                        .gap(2.0)
                        .child(
                            text(name.clone())
                                .key("profile-name")
                                .font(k.ty.ui_medium)
                                .color(c.text_base),
                        )
                        .child(
                            text(format!(
                                "{} · {} · {}",
                                profile.provider, profile.model, profile.base_url
                            ))
                            .key("profile-detail")
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .wrap(),
                        ),
                )
                .child(
                    row()
                        .key("profile-actions")
                        .gap(4.0)
                        .center_y()
                        .flex_wrap()
                        .child(
                            Button::new("Use")
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut State| s.use_profile(&n_use))
                                .build(k)
                                .key(format!("profile-use-{name}")),
                        )
                        .child(
                            Button::new(if in_plan { "Planner ✓" } else { "Planner" })
                                .variant(if in_plan {
                                    ButtonVariant::Submit
                                } else {
                                    ButtonVariant::GhostMuted
                                })
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut State| s.toggle_profile_role(&n_plan, "planner"))
                                .build(k)
                                .key(format!("profile-planner-{name}")),
                        )
                        .child(
                            Button::new(if in_exec { "Executor ✓" } else { "Executor" })
                                .variant(if in_exec {
                                    ButtonVariant::Submit
                                } else {
                                    ButtonVariant::GhostMuted
                                })
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut State| s.toggle_profile_role(&n_exec, "executor"))
                                .build(k)
                                .key(format!("profile-executor-{name}")),
                        )
                        .child(
                            Button::new(if in_fallback { "Fallback ✓" } else { "Fallback" })
                                .variant(if in_fallback {
                                    ButtonVariant::Submit
                                } else {
                                    ButtonVariant::GhostMuted
                                })
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut State| s.toggle_fallback_profile(&n_fallback))
                                .build(k)
                                .key(format!("profile-fallback-{name}")),
                        )
                        .child(
                            Button::new("Remove")
                                .variant(ButtonVariant::GhostMuted)
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut State| s.remove_profile(&n_remove))
                                .build(k)
                                .key(format!("profile-remove-{name}")),
                        ),
                ),
        );
    }

    let add_grid = row()
        .key("profile-add-grid")
        .w_full()
        .gap(8.0)
        .flex_wrap()
        .child(
            col()
                .key("profile-name-field")
                .w(150.0)
                .gap(5.0)
                .child(field_label(k, "Name", "e.g. fast-cheap"))
                .child(
                    TextInput::new(&s.profile_name_edit)
                        .label("Profile name")
                        .placeholder("fast-cheap")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.profile_name_edit)
                        .build(k)
                        .key("profile-name-input"),
                ),
        )
        .child(
            col()
                .key("profile-provider-field")
                .w(120.0)
                .gap(5.0)
                .child(field_label(k, "Provider key id", "openai, google, custom"))
                .child(
                    TextInput::new(&s.profile_provider_edit)
                        .label("Provider id")
                        .placeholder("openai")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.profile_provider_edit)
                        .build(k)
                        .key("profile-provider-input"),
                ),
        )
        .child(
            col()
                .key("profile-base-url-field")
                .grow(1.0)
                .shrink()
                .min_w(180.0)
                .gap(5.0)
                .child(field_label(k, "Base URL", "OpenAI-compatible endpoint"))
                .child(
                    TextInput::new(&s.profile_base_url_edit)
                        .label("Profile base URL")
                        .placeholder("https://api.openai.com/v1")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.profile_base_url_edit)
                        .build(k)
                        .key("profile-base-url-input"),
                ),
        )
        .child(
            col()
                .key("profile-model-field")
                .w(170.0)
                .gap(5.0)
                .child(field_label(k, "Model", "Model identifier"))
                .child(
                    TextInput::new(&s.profile_model_edit)
                        .label("Profile model")
                        .placeholder("gpt-4o-mini")
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.profile_model_edit)
                        .build(k)
                        .key("profile-model-input"),
                ),
        )
        .child(
            col()
                .key("profile-add-action")
                .gap(5.0)
                .pt(18.0)
                .child(
                    Button::new("Add profile")
                        .variant(ButtonVariant::Outline)
                        .icon(&oc::PLUS)
                        .on_press(|s: &mut State| s.add_profile())
                        .build(k)
                        .key("profile-add-button"),
                ),
        );

    let inner = col()
        .key("profiles-inner")
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(
            col()
                .key("profiles-copy")
                .gap(3.0)
                .child(
                    text("Named model profiles")
                        .key("title")
                        .font(widgets::CARD_TITLE)
                        .color(c.text_base),
                )
                .child(
                    text("Assign different endpoints to planning and execution, and build a fallback chain that takes over automatically on 429/503/timeouts. Leave planner or executor unset to use the primary model above.")
                        .key("desc")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
        )
        .child(list)
        .child(widgets::divider(k, "profiles-div"))
        .child(add_grid);

    widgets::card(k, "profiles-card", inner)
}

fn jev_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let stored = s
        .config
        .llm
        .keys
        .get("typesafe")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    let env_available = config::env_key_available("typesafe");

    let mut key_badges = row().key("jev-key-badges").gap(6.0).center_y();
    if stored {
        key_badges = key_badges.child(
            Badge::new("Key stored")
                .variant(BadgeVariant::Success)
                .icon(&oc::LOCK)
                .build(k),
        );
    }
    if env_available {
        key_badges = key_badges.child(
            Badge::new("TYPESAFE_API_KEY detected")
                .variant(BadgeVariant::Subtle)
                .icon(&oc::KEYBOARD)
                .build(k),
        );
    }

    let key_input = TextInput::new(&s.jev_api_key_edit)
        .label("TypeSafe API key")
        .placeholder("Paste your TypeSafe API key")
        .width(None)
        .clear_button()
        .on_edit(|s: &mut State| &mut s.jev_api_key_edit);
    let key_input = if s.show_jev_api_key {
        key_input
    } else {
        key_input.secure()
    }
    .build(k);

    let key_row = row()
        .key("jev-api-key-row")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            col()
                .key("jev-api-key-input")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(key_input),
        )
        .child(
            IconButton::new(if s.show_jev_api_key {
                &oc::EYE
            } else {
                &oc::LOCK
            })
            .variant(IconButtonVariant::Outline)
            .label(if s.show_jev_api_key {
                "Hide TypeSafe API key"
            } else {
                "Show TypeSafe API key"
            })
            .on_press(|s: &mut State| s.show_jev_api_key = !s.show_jev_api_key)
            .build(k)
            .key("toggle-jev-key-visibility"),
        );

    let confidence = s.config.llm.jev_min_confidence.clamp(0.0, 1.0);
    let confidence_stepper = row()
        .key("jev-confidence-stepper")
        .gap(4.0)
        .center_y()
        .child(
            Button::new("−")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(confidence <= 0.0)
                .on_press(|s: &mut State| {
                    s.config.llm.jev_min_confidence =
                        ((s.config.llm.jev_min_confidence - 0.05).max(0.0) * 100.0).round() / 100.0;
                    s.settings_saved = false;
                })
                .build(k)
                .key("jev-confidence-dec"),
        )
        .child(
            text(format!("{confidence:.2}"))
                .key("jev-confidence-value")
                .font(k.ty.ui_medium)
                .color(c.text_base),
        )
        .child(
            Button::new("+")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(confidence >= 1.0)
                .on_press(|s: &mut State| {
                    s.config.llm.jev_min_confidence =
                        ((s.config.llm.jev_min_confidence + 0.05).min(1.0) * 100.0).round() / 100.0;
                    s.settings_saved = false;
                })
                .build(k)
                .key("jev-confidence-inc"),
        );

    let inner = col()
        .key("jev-inner")
        .w_full()
        .padding(16.0)
        .gap(14.0)
        .child(
            row()
                .key("jev-head")
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    col()
                        .key("jev-copy")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(3.0)
                        .child(
                            text("TypeSafe Jev decision model (optional)")
                                .key("title")
                                .font(widgets::CARD_TITLE)
                                .color(c.text_base),
                        )
                        .child(
                            text("Jev is a typed next-action selector, not a chat model. Octodroid offers candidate actions from the current screen and Jev chooses one with calibrated confidence; typing or complex planning is delegated to the model above. Add a TypeSafe API key to enable it.")
                                .key("desc")
                                .font(k.ty.small)
                                .color(c.text_muted)
                                .wrap(),
                        ),
                )
                .child(key_badges.clone()),
        )
        .child(widgets::toggle_row(
            k,
            "jev-enabled-row",
            "Use TypeSafe Jev for next-action decisions",
            "Prefix each turn with a Jev choice call. Low confidence, abstain, or typing steps fall back to the planner model.",
            s.config.llm.jev_enabled,
            |s: &mut State| {
                s.config.llm.jev_enabled = !s.config.llm.jev_enabled;
                s.settings_saved = false;
            },
        ))
        .child(widgets::divider(k, "jev-div-1"))
        .child(
            col()
                .key("jev-base-url-field")
                .w_full()
                .gap(5.0)
                .child(field_label(
                    k,
                    "TypeSafe base URL",
                    "Default https://api.typesafe.ai. Requests go to /v1/systemone.",
                ))
                .child(
                    TextInput::new(&s.jev_base_url_edit)
                        .label("TypeSafe base URL")
                        .placeholder("https://api.typesafe.ai")
                        .leading_icon(&oc::LINK)
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jev_base_url_edit)
                        .build(k)
                        .key("jev-base-url-input"),
                ),
        )
        .child(
            col()
                .key("jev-model-field")
                .w_full()
                .gap(5.0)
                .child(field_label(
                    k,
                    "TypeSafe model",
                    "Use jev-latest unless your TypeSafe account exposes another model alias.",
                ))
                .child(
                    TextInput::new(&s.jev_model_edit)
                        .label("TypeSafe model")
                        .placeholder("jev-latest")
                        .leading_icon(&oc::PROVIDERS)
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.jev_model_edit)
                        .build(k)
                        .key("jev-model-input"),
                ),
        )
        .child(
            col()
                .key("jev-api-key-field")
                .w_full()
                .gap(5.0)
                .child(field_label(
                    k,
                    "TypeSafe API key",
                    "Stored in ~/.config/octodroid/config.json with mode 0600, or read from TYPESAFE_API_KEY.",
                ))
                .child(key_row),
        )
        .child(widgets::divider(k, "jev-div-2"))
        .child(widgets::setting_row(
            k,
            "jev-confidence-row",
            "Minimum confidence",
            "Below this threshold Octodroid delegates the step to the planner model instead.",
            confidence_stepper,
        ));

    widgets::card(k, "jev-card", inner)
}

fn budget_stepper(
    k: &Kit,
    key: &str,
    label: String,
    can_dec: bool,
    can_inc: bool,
    dec: impl Fn(&mut State) + 'static,
    inc: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .key(format!("{key}-stepper"))
        .gap(4.0)
        .center_y()
        .child(
            Button::new("−")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!can_dec)
                .on_press(dec)
                .build(k)
                .key(format!("{key}-dec")),
        )
        .child(
            text(label)
                .key(format!("{key}-value"))
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
        .child(
            Button::new("+")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!can_inc)
                .on_press(inc)
                .build(k)
                .key(format!("{key}-inc")),
        )
}

fn agent_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let max_steps = if s.config.llm.max_steps == 0 {
        crate::core::llm::DEFAULT_MAX_STEPS
    } else {
        s.config.llm.max_steps
    };
    let temp = s.config.llm.temperature;
    let vision_mode = s.config.llm.effective_vision_mode();
    let max_actions = s.config.llm.max_actions;
    let max_wall = s.config.llm.max_wall_seconds;
    let node_budget = s.config.llm.observation_node_budget;
    let pause_seconds = s.config.llm.provider_pause_seconds;

    let steps_stepper = budget_stepper(
        k,
        "steps",
        format!("{max_steps}"),
        max_steps > 1,
        max_steps < 200,
        |s: &mut State| {
            let cur = if s.config.llm.max_steps == 0 {
                crate::core::llm::DEFAULT_MAX_STEPS
            } else {
                s.config.llm.max_steps
            };
            s.config.llm.max_steps = cur.saturating_sub(5).max(1);
            s.settings_saved = false;
        },
        |s: &mut State| {
            let cur = if s.config.llm.max_steps == 0 {
                crate::core::llm::DEFAULT_MAX_STEPS
            } else {
                s.config.llm.max_steps
            };
            s.config.llm.max_steps = (cur + 5).min(200);
            s.settings_saved = false;
        },
    );

    let actions_stepper = budget_stepper(
        k,
        "actions",
        if max_actions == 0 {
            "No limit".to_string()
        } else {
            format!("{max_actions}")
        },
        max_actions > 0,
        max_actions < 2000,
        |s: &mut State| {
            let cur = s.config.llm.max_actions;
            s.config.llm.max_actions = if cur <= 25 { 0 } else { cur - 25 };
            s.settings_saved = false;
        },
        |s: &mut State| {
            let cur = s.config.llm.max_actions.max(25);
            s.config.llm.max_actions = (cur + 25).min(2000);
            s.settings_saved = false;
        },
    );

    let wall_stepper = budget_stepper(
        k,
        "wall",
        if max_wall == 0 {
            "No limit".to_string()
        } else {
            format!("{max_wall}s")
        },
        max_wall > 0,
        max_wall < 7200,
        |s: &mut State| {
            let cur = s.config.llm.max_wall_seconds;
            s.config.llm.max_wall_seconds = if cur <= 300 { 0 } else { cur - 300 };
            s.settings_saved = false;
        },
        |s: &mut State| {
            let cur = s.config.llm.max_wall_seconds.max(300);
            s.config.llm.max_wall_seconds = (cur + 300).min(7200);
            s.settings_saved = false;
        },
    );

    let node_stepper = budget_stepper(
        k,
        "node-budget",
        if node_budget == 0 {
            "Full tree".to_string()
        } else {
            format!("{node_budget}")
        },
        node_budget > 0,
        node_budget < 2000,
        |s: &mut State| {
            let cur = s.config.llm.observation_node_budget;
            s.config.llm.observation_node_budget = if cur <= 25 { 0 } else { cur - 25 };
            s.settings_saved = false;
        },
        |s: &mut State| {
            let cur = s.config.llm.observation_node_budget.max(25);
            s.config.llm.observation_node_budget = (cur + 25).min(2000);
            s.settings_saved = false;
        },
    );

    let pause_stepper = budget_stepper(
        k,
        "pause",
        format!("{pause_seconds}s"),
        pause_seconds >= 15,
        pause_seconds < 900,
        |s: &mut State| {
            s.config.llm.provider_pause_seconds = s.config.llm.provider_pause_seconds.saturating_sub(15);
            s.settings_saved = false;
        },
        |s: &mut State| {
            s.config.llm.provider_pause_seconds = (s.config.llm.provider_pause_seconds + 15).min(900);
            s.settings_saved = false;
        },
    );

    let temp_stepper = budget_stepper(
        k,
        "temp",
        format!("{temp:.1}"),
        temp > 0.0,
        temp < 2.0,
        |s: &mut State| {
            s.config.llm.temperature = ((s.config.llm.temperature - 0.1).max(0.0) * 10.0).round() / 10.0;
            s.settings_saved = false;
        },
        |s: &mut State| {
            s.config.llm.temperature = ((s.config.llm.temperature + 0.1).min(2.0) * 10.0).round() / 10.0;
            s.settings_saved = false;
        },
    );

    let mut vision_buttons = row().key("vision-mode-buttons").gap(4.0).center_y();
    for (mode, label, hint) in [
        ("off", "Off", "Accessibility tree + OCR only; smallest prompts."),
        ("on", "On", "Send the current screenshot alongside the tree."),
        ("only", "Only", "Send the screenshot only (for custom-drawn or WebView screens)."),
    ] {
        let selected = vision_mode == mode;
        vision_buttons = vision_buttons.child(
            Button::new(label)
                .variant(if selected {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Outline
                })
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| {
                    s.config.llm.set_vision_mode(mode);
                    s.settings_saved = false;
                })
                .build(k)
                .key(format!("vision-mode-{mode}")),
        );
        let _ = hint;
    }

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
                    text("Vision handling and explicit resource budgets. Budgets are visible limits you control; 0 disables a budget where noted. Perception is never silently truncated.")
                        .key("desc")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
        )
        .child(widgets::setting_row(
            k,
            "vision-row",
            "Vision mode",
            "Off = text tree + OCR only. On = tree plus current screenshot (numbered Set-of-Mark overlay). Only = screenshot only, for models that should rely on the image.",
            vision_buttons,
        ))
        .child(widgets::divider(k, "agent-div-vision"))
        .child(widgets::toggle_row(
            k,
            "fast-ocr-row",
            "Force OCR on full look",
            "Run on-device ML Kit OCR on every look (slower). Leave off unless you need OCR fallback.",
            s.config.llm.fast_ocr,
            |s: &mut State| {
                s.config.llm.fast_ocr = !s.config.llm.fast_ocr;
                s.settings_saved = false;
            },
        ))
        .child(widgets::divider(k, "agent-div-ocr"))
        .child(widgets::toggle_row(
            k,
            "verify-row",
            "Verify completion",
            "When the model reports success, ask the verifier model to prove it against the current screen before accepting completion.",
            s.config.llm.verify_completion,
            |s: &mut State| {
                s.config.llm.verify_completion = !s.config.llm.verify_completion;
                s.settings_saved = false;
            },
        ))
        .child(widgets::divider(k, "agent-div-verify"))
        .child(widgets::toggle_row(
            k,
            "safe-row",
            "Confirm risky actions",
            "Route sensitive or irreversible actions through the desktop approval card and inject safe-automation guardrails into the system prompt.",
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
            "Maximum model steps",
            "Upper bound on planner/executor/verifier turns before the run stops. 5-step increments.",
            steps_stepper,
        ))
        .child(widgets::divider(k, "agent-div-steps"))
        .child(widgets::setting_row(
            k,
            "actions-budget-row",
            "Action budget",
            "Total device actions allowed across the run. 0 = no limit. Explicit resource budget, not a hidden per-call cap.",
            actions_stepper,
        ))
        .child(widgets::divider(k, "agent-div-actions"))
        .child(widgets::setting_row(
            k,
            "wall-budget-row",
            "Wall-clock budget",
            "Maximum total runtime for one run. 0 = no limit.",
            wall_stepper,
        ))
        .child(widgets::divider(k, "agent-div-wall"))
        .child(widgets::setting_row(
            k,
            "node-budget-row",
            "Observation node budget",
            "Optional limit on accessibility nodes rendered into the prompt. 0 = full meaningful tree.",
            node_stepper,
        ))
        .child(widgets::divider(k, "agent-div-nodes"))
        .child(widgets::setting_row(
            k,
            "pause-row",
            "Provider cooldown",
            "Seconds to pause a profile after 429/503/timeout before retrying or failing over to the next profile.",
            pause_stepper,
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

fn trace_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let runs_dir = crate::core::timing::runs_dir().to_string_lossy().to_string();
    let last_trace = s
        .last_summary
        .as_ref()
        .and_then(|summary| summary.trace_path.clone());
    let mut inner = col()
        .key("trace-inner")
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .child(
            col()
                .key("trace-copy")
                .gap(3.0)
                .child(
                    text("Run traces")
                        .key("title")
                        .font(widgets::CARD_TITLE)
                        .color(c.text_base),
                )
                .child(
                    text("Every run writes an append-only JSONL trace with observations, tool calls, guard decisions, and timings. Trace files are mode 0600 and never contain API keys.")
                        .key("desc")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
        )
        .child(widgets::divider(k, "trace-div"))
        .child(
            row()
                .key("trace-dir-row")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text("Trace folder")
                        .key("label")
                        .font(k.ty.small_medium)
                        .color(c.text_muted),
                )
                .child(
                    text(runs_dir.clone())
                        .key("trace-dir")
                        .font(k.ty.small)
                        .color(c.text_base)
                        .wrap(),
                ),
        );
    if let Some(path) = last_trace {
        inner = inner.child(
            row()
                .key("trace-last-row")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text("Last trace")
                        .key("label")
                        .font(k.ty.small_medium)
                        .color(c.text_muted),
                )
                .child(
                    text(path)
                        .key("trace-last")
                        .font(k.ty.small)
                        .color(c.text_base)
                        .wrap(),
                ),
        );
    }
    widgets::card(k, "trace-card", inner)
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
