//! Devices page: pair Android bridge endpoints, test health, and choose the default phone.

use rune::{El, col, el, icon, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, IconButton, IconButtonVariant, Kit,
    TextInput,
};
use rune_theme_opencode::icons as oc;

use crate::state::{HealthState, State};
use crate::ui::widgets;
use crate::ui::scroll_page;

pub fn page(s: &State, k: &Kit) -> El {
    let header = widgets::page_header(
        k,
        "Devices",
        "Pair the Octodroid Android app's local bridge. URLs and tokens never leave this computer.",
        Some(
            Button::new("Refresh active")
                .variant(ButtonVariant::Outline)
                .icon(&oc::RESET)
                .disabled(s.health_busy || s.active_device_name().is_none())
                .on_press(|s: &mut State| {
                    s.test_active_health();
                    s.refresh_preview();
                })
                .build(k)
                .key("refresh-active-device"),
        ),
    );

    let mut body = col().key("devices-column").w_full().gap(18.0).child(header);

    if let Some(err) = &s.device_error {
        body = body.child(
            Callout::danger()
                .title("Device configuration")
                .description(err.clone())
                .build(k)
                .key("devices-error"),
        );
    }

    body = body
        .child(usb_setup_card(s, k))
        .child(device_list(s, k))
        .child(add_device(s, k))
        .child(help_card(s, k));

    scroll_page("devices-scroll", body, k)
}

fn usb_setup_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let busy = s.usb_setup_busy;
    let inner = row()
        .key("usb-setup-body")
        .w_full()
        .padding(16.0)
        .gap(14.0)
        .center_y()
        .child(
            col()
                .key("usb-setup-icon")
                .size(38.0, 38.0)
                .radius(k.radius.md)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .center()
                .child(icon(&oc::LINK, 17.0).color(c.text_accent)),
        )
        .child(
            col()
                .key("usb-setup-copy")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text("USB Quick Setup (Recommended)")
                        .key("usb-setup-title")
                        .font(widgets::CARD_TITLE)
                        .color(c.text_base),
                )
                .child(
                    text("One click to forward port 18999, allow restricted settings, enable Accessibility, and open Octodroid on your connected phone or emulator.")
                        .key("usb-setup-desc")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
        )
        .child(
            Button::new(if busy { "Setting up…" } else { "Set up via USB" })
                .variant(ButtonVariant::Submit)
                .icon(&oc::LINK)
                .disabled(busy)
                .on_press(|s: &mut State| s.setup_usb_phone())
                .build(k)
                .key("usb-setup-btn"),
        );

    widgets::card(k, "usb-setup-card", inner)
}

fn device_list(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let active = s.active_device_name();

    let mut list = col().key("device-list").w_full();
    if s.bridge.devices.is_empty() {
        list = list.child(
            col()
                .key("devices-empty")
                .w_full()
                .gap(6.0)
                .py(26.0)
                .px(16.0)
                .center()
                .child(icon(&oc::SERVER, 28.0).color(c.icon_faint))
                .child(
                    text("No phones paired yet")
                        .key("title")
                        .font(k.ty.ui_medium)
                        .color(c.text_base),
                )
                .child(
                    text("Start the bridge in the Octodroid Android app, then add its URL and pairing token below.")
                        .key("desc")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap()
                        .align(rune::Align::Center),
                ),
        );
    } else {
        for (idx, (name, profile)) in s.bridge.devices.iter().enumerate() {
            let is_active = active.as_deref() == Some(name.as_str());
            let is_default = s.bridge.default.as_deref() == Some(name.as_str());
            let health = match &s.health {
                Some(HealthState::Ok(info)) if info.device == *name => Some((true, info.clone())),
                Some(HealthState::Err { device, message }) if device == name => {
                    Some((false, crate::state::HealthInfo {
                        device: device.clone(),
                        ok: false,
                        service: message.clone(),
                        mode: String::new(),
                        paused: false,
                        needs_human: false,
                        paused_reason: String::new(),
                    }))
                }
                _ => None,
            };

            let (dot_color, status_label, status_variant) = match &health {
                Some((true, info)) if info.ok => (
                    c.success.fg,
                    if info.paused {
                        "Paused".to_string()
                    } else {
                        format!("Online · {}", info.mode)
                    },
                    if info.paused {
                        BadgeVariant::Warning
                    } else {
                        BadgeVariant::Success
                    },
                ),
                Some((_, _)) => (
                    c.danger.fg,
                    "Unreachable".to_string(),
                    BadgeVariant::Danger,
                ),
                None => (c.text_faint, "Not tested".to_string(), BadgeVariant::Neutral),
            };

            let token_preview = mask_token(&profile.token);
            let mut badges = row().key("device-badges").gap(6.0).center_y().flex_wrap();
            if is_default {
                badges = badges.child(
                    Badge::new("Default")
                        .variant(BadgeVariant::Accent)
                        .icon(&oc::CIRCLE_CHECK)
                        .build(k),
                );
            }
            badges = badges.child(
                Badge::new(status_label)
                    .variant(status_variant)
                    .icon(if health.as_ref().map(|h| h.0).unwrap_or(false) {
                        &oc::CIRCLE_CHECK
                    } else if health.is_some() {
                        &oc::CIRCLE_EXCLAMATION
                    } else {
                        &oc::DOT_GRID
                    })
                    .build(k),
            );

            let name_owned = name.clone();
            let name_for_default = name.clone();
            let name_for_test = name.clone();
            let name_for_delete = name.clone();

            let actions = row()
                .key("device-actions")
                .gap(6.0)
                .center_y()
                .child(
                    Button::new(if is_default { "Active" } else { "Set default" })
                        .variant(ButtonVariant::Outline)
                        .control_size(rune_kit::ControlSize::Small)
                        .disabled(is_default)
                        .on_press(move |s: &mut State| s.set_default_device(&name_for_default))
                        .build(k)
                        .key("set-default"),
                )
                .child(
                    Button::new("Test")
                        .variant(ButtonVariant::GhostMuted)
                        .icon(&oc::STATUS)
                        .control_size(rune_kit::ControlSize::Small)
                        .disabled(s.health_busy)
                        .on_press(move |s: &mut State| s.test_device(&name_for_test))
                        .build(k)
                        .key("test-device"),
                )
                .child(
                    IconButton::new(&oc::TRASH)
                        .variant(IconButtonVariant::GhostDanger)
                        .label(format!("Remove {}", name_owned))
                        .help("Remove device")
                        .control_size(rune_kit::ControlSize::Small)
                        .on_press(move |s: &mut State| s.remove_device(&name_for_delete))
                        .build(k)
                        .key("delete-device"),
                );

            let row_el = col()
                .key(format!("device-{idx}"))
                .w_full()
                .px(14.0)
                .py(12.0)
                .gap(8.0)
                .fill(if is_active { c.layer_02 } else { c.bg_base })
                .border(1.0, if is_active { c.border_strong } else { c.border_muted })
                .radius(k.radius.md)
                .child(
                    row()
                        .key("device-main")
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(el().size(9.0, 9.0).radius(4.5).fill(dot_color))
                        .child(
                            col()
                                .key("device-copy")
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    row()
                                        .key("device-name-row")
                                        .gap(8.0)
                                        .center_y()
                                        .child(
                                            text(name.clone())
                                                .key("device-name")
                                                .font(k.ty.ui_medium)
                                                .color(c.text_base),
                                        )
                                        .child(badges),
                                )
                                .child(
                                    text(format!(
                                        "{} · token {}",
                                        profile.url, token_preview
                                    ))
                                    .key("device-meta")
                                    .font(k.ty.mono)
                                    .color(c.text_muted)
                                    .wrap_anywhere(),
                                )
                                .child(
                                    text(match &profile.adb_serial {
                                        Some(serial) => format!("ADB serial {serial}"),
                                        None => "No ADB serial (HTTP bridge only)".to_string(),
                                    })
                                    .key("device-adb")
                                    .font(k.ty.small)
                                    .color(c.text_faint),
                                ),
                        )
                        .child(actions),
                );

            let row_el = if let Some((false, _)) = &health {
                // Show the connection error inline when unreachable.
                if let Some(HealthState::Err { message, .. }) = &s.health {
                    if message.len() > 0 {
                        let row_el = row_el.child(
                            text(message.clone())
                                .key("device-health-error")
                                .font(k.ty.small)
                                .color(c.danger.fg)
                                .wrap_anywhere(),
                        );
                        list = list.child(row_el);
                        continue;
                    }
                }
                row_el
            } else {
                row_el
            };
            list = list.child(row_el);
        }
    }

    let inner = col()
        .key("device-list-inner")
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .child(
            row()
                .key("device-list-head")
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    col()
                        .key("device-list-copy")
                        .gap(3.0)
                        .child(
                            text("Paired phones")
                                .key("title")
                                .font(widgets::CARD_TITLE)
                                .color(c.text_base),
                        )
                        .child(
                            text("The default device is used for agent runs and the phone preview.")
                                .key("desc")
                                .font(k.ty.small)
                                .color(c.text_muted)
                                .wrap(),
                        ),
                )
                .child(
                    Badge::new(format!("{} paired", s.bridge.devices.len()))
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                ),
        )
        .child(widgets::divider(k, "device-list-divider"))
        .child(list);

    widgets::card(k, "device-list-card", inner)
}

fn mask_token(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    if chars.is_empty() {
        return "(none)".to_string();
    }
    if chars.len() <= 6 {
        return "•".repeat(chars.len());
    }
    let head: String = chars.iter().take(3).collect();
    let tail: String = chars.iter().skip(chars.len() - 3).collect();
    format!("{head}••••{tail}")
}

fn add_device(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let inner = col()
        .key("add-device-inner")
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(
            col()
                .key("add-copy")
                .gap(3.0)
                .child(
                    text("Add a phone")
                        .key("title")
                        .font(widgets::CARD_TITLE)
                        .color(c.text_base),
                )
                .child(
                    text("Copy the bridge URL and pairing token from the Octodroid Android app.")
                        .key("desc")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
        )
        .child(
            row()
                .key("add-row-1")
                .w_full()
                .gap(10.0)
                .child(input_field(
                    k,
                    "Name",
                    "Pixel 9",
                    &s.dev_name,
                    "dev-name-input",
                    None,
                    |s: &mut State| &mut s.dev_name,
                ))
                .child(input_field(
                    k,
                    "Bridge URL",
                    "http://127.0.0.1:8765",
                    &s.dev_url,
                    "dev-url-input",
                    Some(&oc::LINK),
                    |s: &mut State| &mut s.dev_url,
                )),
        )
        .child(
            row()
                .key("add-row-2")
                .w_full()
                .gap(10.0)
                .child(input_field_secure(
                    k,
                    "Pairing token",
                    "Paste the token shown in the app",
                    &s.dev_token,
                    "dev-token-input",
                    |s: &mut State| &mut s.dev_token,
                ))
                .child(input_field(
                    k,
                    "ADB serial (optional)",
                    "Only needed for multi-device USB forwarding",
                    &s.dev_adb,
                    "dev-adb-input",
                    Some(&oc::KEYBOARD),
                    |s: &mut State| &mut s.dev_adb,
                )),
        )
        .child(
            row()
                .key("add-actions")
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    text("Saved to ~/.octodroid_bridge.json with mode 0600.")
                        .key("add-hint")
                        .font(k.ty.small)
                        .color(c.text_faint),
                )
                .child(
                    Button::new("Add device")
                        .variant(ButtonVariant::Submit)
                        .icon(&oc::PLUS)
                        .on_press(|s: &mut State| s.add_device())
                        .build(k)
                        .key("add-device"),
                ),
        );

    let _ = c;
    widgets::card(k, "add-device-card", inner)
}

fn input_field(
    k: &Kit,
    label: &str,
    placeholder: &str,
    edit: &rune::TextEdit,
    key: &str,
    leading: Option<&'static rune::Icon>,
    bind: impl for<'a> Fn(&'a mut State) -> &'a mut rune::TextEdit + 'static,
) -> El {
    let mut input = TextInput::new(edit)
        .label(label.to_string())
        .placeholder(placeholder.to_string())
        .width(None)
        .on_edit(bind);
    if let Some(glyph) = leading {
        input = input.leading_icon(glyph);
    }
    col()
        .key(format!("{key}-wrap"))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(5.0)
        .child(
            text(label.to_string())
                .key("label")
                .font(k.ty.small_medium)
                .color(k.c.text_base),
        )
        .child(input.build(k).key(key))
}

fn input_field_secure(
    k: &Kit,
    label: &str,
    placeholder: &str,
    edit: &rune::TextEdit,
    key: &str,
    bind: impl for<'a> Fn(&'a mut State) -> &'a mut rune::TextEdit + 'static,
) -> El {
    col()
        .key(format!("{key}-wrap"))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(5.0)
        .child(
            text(label.to_string())
                .key("label")
                .font(k.ty.small_medium)
                .color(k.c.text_base),
        )
        .child(
            TextInput::new(edit)
                .label(label.to_string())
                .placeholder(placeholder.to_string())
                .secure()
                .leading_icon(&oc::LOCK)
                .width(None)
                .on_edit(bind)
                .build(k)
                .key(key),
        )
}

fn help_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let device = s
        .active_device_name()
        .unwrap_or_else(|| "your phone".to_string());
    let inner = col()
        .key("help-inner")
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .child(
            row()
                .key("help-head")
                .gap(8.0)
                .center_y()
                .child(icon(&oc::SHIELD, 16.0).color(c.icon_muted))
                .child(
                    text("How pairing works")
                        .key("title")
                        .font(widgets::CARD_TITLE)
                        .color(c.text_base),
                ),
        )
        .child(
            col()
                .key("help-steps")
                .gap(6.0)
                .child(help_line(k, "1", "Open Octodroid on the Android phone and enable the Accessibility bridge."))
                .child(help_line(k, "2", "Keep USB debugging / adb reverse forwarding on (default http://127.0.0.1:8765), or use the phone's Wi-Fi bridge URL."))
                .child(help_line(k, "3", "Paste the bridge URL and pairing token above, save, then press Test."))
                .child(help_line(k, &format!("4"), &format!("Current agent target: {device}. Runs observe /snapshot and act through /act."))),
        );

    widgets::card(k, "help-card", inner)
}

fn help_line(k: &Kit, num: &str, body: &str) -> El {
    row()
        .key(format!("help-step-{num}"))
        .w_full()
        .gap(9.0)
        .items_start()
        .child(
            row()
                .key("help-num")
                .size(20.0, 20.0)
                .radius(10.0)
                .fill(k.c.layer_03)
                .center()
                .child(
                    text(num.to_string())
                        .key("n")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                ),
        )
        .child(
            text(body.to_string())
                .key("body")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap()
                .grow(1.0)
                .shrink(),
        )
}
