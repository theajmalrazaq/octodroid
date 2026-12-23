//! Devices page: pair Android bridge endpoints, test health, and choose the default phone.

use rune::{El, col, el, icon, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, IconButton, IconButtonVariant, Kit,
    Spinner, TextInput,
};
use crate::ui::lucide as oc;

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
        .child(virtual_android_card(s, k))
        .child(usb_setup_card(s, k))
        .child(device_list(s, k))
        .child(add_device(s, k))
        .child(help_card(s, k));

    scroll_page("devices-scroll", body, k)
}

fn virtual_android_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let header = row()
        .key("virtual-android-header")
        .w_full()
        .gap(12.0)
        .center_y()
        .justify_between()
        .child(
            col()
                .key("virtual-android-copy")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text("Virtual Android (Redroid)")
                        .key("virtual-android-title")
                        .font(widgets::CARD_TITLE)
                        .color(c.text_base),
                )
                .child(
                    text("Download and set up a fast native Android 15 container directly from Octodroid. It pulls the Redroid image, starts it through Docker/Podman with GPU acceleration, installs the latest Octodroid app, grants permissions, enables Accessibility, starts the bridge, and pairs this computer automatically.")
                        .key("virtual-android-desc")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
        )
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Outline)
                .icon(&oc::RESET)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(s.native_android_busy)
                .on_press(|s: &mut State| s.refresh_native_android())
                .build(k)
                .key("refresh-virtual-android"),
        );

    let mut list = col().key("virtual-android-list").w_full().gap(8.0);
    if let Some(err) = &s.native_android_error {
        list = list.child(
            Callout::danger()
                .title("Virtual Android setup failed")
                .description(err.clone())
                .build(k)
                .key("virtual-android-error"),
        );
    }

    match &s.native_android {
        None => {
            list = list.child(
                row()
                    .key("virtual-android-loading")
                    .w_full()
                    .padding(12.0)
                    .gap(10.0)
                    .center_y()
                    .radius(k.radius.md)
                    .fill(c.layer_02)
                    .border(1.0, c.border_muted)
                    .child(
                        Spinner::new()
                            .size(15.0)
                            .color(c.text_accent)
                            .essential(true)
                            .build(k),
                    )
                    .child(
                        text("Checking Docker / Podman…")
                            .key("label")
                            .font(k.ty.small)
                            .color(c.text_muted),
                    ),
            );
        }
        Some(status) if !status.available => {
            let busy = s.native_android_busy;
            let detail = status
                .detail
                .clone()
                .unwrap_or_else(|| "Docker or Podman is not installed or not running.".to_string());
            let mut row_el = row()
                .key("virtual-android-unavailable")
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .center_y()
                .radius(k.radius.md)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .child(icon(&oc::WARNING, 18.0).color(c.warning.fg))
                .child(
                    col()
                        .key("virtual-android-unavailable-copy")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            text(if busy {
                                "Installing prerequisites, downloading Redroid, and setting up Octodroid…".to_string()
                            } else {
                                detail
                            })
                            .key("label")
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .wrap(),
                        )
                        .child(
                            text("Prerequisites are missing. Octodroid can install Docker + ADB, start the Docker service, load the required kernel support, and continue the Redroid setup with one admin prompt.")
                                .key("hint")
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .wrap(),
                        ),
                );
            if busy {
                row_el = row_el.child(
                    Spinner::new()
                        .size(14.0)
                        .color(c.text_accent)
                        .essential(true)
                        .build(k)
                        .key("virtual-android-prereq-spinner"),
                );
            } else {
                row_el = row_el.child(
                    Button::new("Install prerequisites & setup")
                        .variant(ButtonVariant::Submit)
                        .icon(&oc::PLAY)
                        .on_press(|s: &mut State| s.setup_native_android())
                        .build(k)
                        .key("virtual-android-install-prereqs-btn"),
                );
            }
            list = list.child(row_el);
        }
        Some(status) => {
            let busy = s.native_android_busy;
            let action = s.native_android_action.as_deref();
            let running = status.state == "running";
            let not_created = status.state != "running" && status.state != "stopped";
            let serial = status.serial.clone();
            let paired_name = serial.as_ref().and_then(|serial| {
                s.bridge
                    .devices
                    .iter()
                    .find(|(_, profile)| profile.adb_serial.as_deref() == Some(serial.as_str()))
                    .map(|(name, _)| name.clone())
            });

            let mut badges = row().key("virtual-android-badges").gap(6.0).center_y().flex_wrap();
            if busy {
                let (label, variant) = match action {
                    Some("stop") => ("Stopping…", BadgeVariant::Warning),
                    Some("setup") => ("Setting up…", BadgeVariant::Accent),
                    _ => ("Checking…", BadgeVariant::Subtle),
                };
                badges = badges.child(Badge::new(label).variant(variant).build(k));
            } else if running {
                let label = match &serial {
                    Some(serial) => format!("Running · {serial}"),
                    None => "Running".to_string(),
                };
                badges = badges.child(
                    Badge::new(label)
                        .variant(BadgeVariant::Success)
                        .icon(&oc::CIRCLE_CHECK)
                        .build(k),
                );
            } else if not_created {
                badges = badges.child(Badge::new("Not installed").variant(BadgeVariant::Subtle).build(k));
            } else {
                badges = badges.child(Badge::new("Stopped").variant(BadgeVariant::Neutral).build(k));
            }
            if let Some(name) = &paired_name {
                badges = badges.child(
                    Badge::new(format!("Paired · {name}"))
                        .variant(BadgeVariant::Success)
                        .icon(&oc::CIRCLE_CHECK)
                        .build(k),
                );
            }

            let meta = if running {
                match &serial {
                    Some(serial) => format!("{} · {} · {}", status.runtime, serial, status.image),
                    None => format!("{} · {}", status.runtime, status.image),
                }
            } else if not_created {
                format!(
                    "{} · {} · first setup downloads the image (~730 MB)",
                    status.runtime, status.image
                )
            } else {
                format!("{} · {} · stopped", status.runtime, status.image)
            };

            let mut row_el = row()
                .key("virtual-android-item")
                .w_full()
                .padding(12.0)
                .gap(11.0)
                .center_y()
                .radius(k.radius.md)
                .fill(c.layer_02)
                .border(1.0, if running { c.border_strong } else { c.border_muted })
                .child(icon(&oc::SERVER, 19.0).color(if running { c.text_accent } else { c.icon_muted }))
                .child(
                    col()
                        .key("virtual-android-item-copy")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            row()
                                .key("virtual-android-item-title-row")
                                .gap(8.0)
                                .center_y()
                                .flex_wrap()
                                .child(
                                    text("Redroid Android container")
                                        .key("virtual-android-name")
                                        .font(k.ty.ui_medium)
                                        .color(c.text_base),
                                )
                                .child(badges),
                        )
                        .child(
                            text(meta)
                                .key("virtual-android-meta")
                                .font(k.ty.mono)
                                .color(c.text_muted)
                                .wrap_anywhere(),
                        ),
                );

            if busy {
                row_el = row_el.child(
                    Spinner::new()
                        .size(14.0)
                        .color(c.text_accent)
                        .essential(true)
                        .build(k)
                        .key("virtual-android-spinner"),
                );
            }

            if running {
                let paired = paired_name.is_some();
                let setup_label = if busy && action == Some("setup") {
                    "Setting up…"
                } else if paired {
                    "Setup again"
                } else {
                    "Setup Octodroid"
                };
                row_el = row_el.child(
                    Button::new(setup_label)
                        .variant(if paired { ButtonVariant::Outline } else { ButtonVariant::Submit })
                        .icon(&oc::LINK)
                        .disabled(busy || s.usb_setup_busy)
                        .on_press(|s: &mut State| s.setup_native_android())
                        .build(k)
                        .key("virtual-android-setup-btn"),
                );
                row_el = row_el.child(
                    Button::new(if busy && action == Some("stop") { "Stopping…" } else { "Stop" })
                        .variant(ButtonVariant::Outline)
                        .icon(&oc::STOP)
                        .disabled(busy)
                        .on_press(|s: &mut State| s.stop_native_android())
                        .build(k)
                        .key("virtual-android-stop-btn"),
                );
            } else {
                let label = if busy && action == Some("setup") {
                    if not_created { "Downloading & setting up…" } else { "Starting & setting up…" }
                } else if not_created {
                    "Download & setup"
                } else {
                    "Start & setup"
                };
                row_el = row_el.child(
                    Button::new(label)
                        .variant(ButtonVariant::Submit)
                        .icon(&oc::PLAY)
                        .disabled(busy || s.usb_setup_busy)
                        .on_press(|s: &mut State| s.setup_native_android())
                        .build(k)
                        .key("virtual-android-setup-btn"),
                );
            }
            list = list.child(row_el).child(
                text("One-click setup downloads the Redroid image and Octodroid APK if needed, boots Android, enables Accessibility, starts the bridge, and pairs this computer. Data persists in ~/.local/share/octodroid/redroid-data; later starts reuse it.")
                    .key("virtual-android-hint")
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .wrap(),
            );
        }
    }

    let inner = col()
        .key("virtual-android-card-body")
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(header)
        .child(list);
    widgets::card(k, "virtual-android-card", inner)
}

fn usb_setup_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let header = row()
        .key("usb-setup-header")
        .w_full()
        .gap(12.0)
        .center_y()
        .justify_between()
        .child(
            col()
                .key("usb-setup-copy")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text("Available devices")
                        .key("usb-setup-title")
                        .font(widgets::CARD_TITLE)
                        .color(c.text_base),
                )
                .child(
                    text("All phones and virtual Android devices available to ADB. Setup installs the Octodroid app, grants permissions, enables Accessibility, starts the bridge, and pairs this computer automatically.")
                        .key("usb-setup-desc")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
        )
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Outline)
                .icon(&oc::RESET)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(s.usb_devices_busy)
                .on_press(|s: &mut State| s.refresh_usb_devices())
                .build(k)
                .key("refresh-usb-devices"),
        );

    let mut list = col().key("usb-device-list").w_full().gap(8.0);

    if s.usb_devices_busy && s.usb_devices.is_empty() {
        list = list.child(
            row()
                .key("usb-devices-loading")
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .center_y()
                .radius(k.radius.md)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .child(
                    Spinner::new()
                        .size(15.0)
                        .color(c.text_accent)
                        .essential(true)
                        .build(k),
                )
                .child(
                    text("Looking for ADB devices…")
                        .key("label")
                        .font(k.ty.small)
                        .color(c.text_muted),
                ),
        );
    } else if s.usb_devices.is_empty() {
        list = list.child(
            row()
                .key("usb-devices-empty")
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .center_y()
                .radius(k.radius.md)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .child(icon(&oc::SMARTPHONE, 18.0).color(c.icon_muted))
                .child(
                    text("No ADB devices found. Connect a phone with USB debugging enabled, accept the USB debugging prompt, then press Refresh.")
                        .key("label")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap()
                        .grow(1.0)
                        .shrink(),
                ),
        );
    } else {
        for (idx, dev) in s.usb_devices.iter().enumerate() {
            let paired_name = s
                .bridge
                .devices
                .iter()
                .find(|(_, profile)| profile.adb_serial.as_deref() == Some(dev.serial.as_str()))
                .map(|(name, _)| name.clone());
            let is_busy = s.usb_setup_busy
                && s.usb_setup_serial.as_deref() == Some(dev.serial.as_str());
            let ready = dev.ready();
            let serial = dev.serial.clone();

            let mut badges = row()
                .key("usb-device-badges")
                .gap(6.0)
                .center_y()
                .flex_wrap();
            if dev.is_emulator {
                badges = badges.child(
                    Badge::new("Virtual")
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                );
            }
            if let Some(name) = &paired_name {
                badges = badges.child(
                    Badge::new(format!("Paired · {name}"))
                        .variant(BadgeVariant::Success)
                        .icon(&oc::CIRCLE_CHECK)
                        .build(k),
                );
            }
            if !ready {
                let (label, variant) = match dev.state.as_str() {
                    "unauthorized" => ("Authorize USB debugging", BadgeVariant::Warning),
                    "offline" => ("Offline", BadgeVariant::Danger),
                    other => (other, BadgeVariant::Neutral),
                };
                badges = badges.child(Badge::new(label.to_string()).variant(variant).build(k));
            }

            let mut row_el = row()
                .key(format!("usb-device-{idx}"))
                .w_full()
                .padding(12.0)
                .gap(11.0)
                .center_y()
                .radius(k.radius.md)
                .fill(c.layer_02)
                .border(
                    1.0,
                    if paired_name.is_some() {
                        c.border_strong
                    } else {
                        c.border_muted
                    },
                )
                .child(
                    icon(&oc::SMARTPHONE, 19.0)
                        .color(if ready { c.text_accent } else { c.icon_muted }),
                )
                .child(
                    col()
                        .key("usb-device-copy")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            row()
                                .key("usb-device-title-row")
                                .gap(8.0)
                                .center_y()
                                .flex_wrap()
                                .child(
                                    text(dev.display_name())
                                        .key("usb-device-name")
                                        .font(k.ty.ui_medium)
                                        .color(c.text_base),
                                )
                                .child(badges),
                        )
                        .child(
                            text(if dev.product.is_empty() {
                                format!("{} · {}", dev.serial, dev.state)
                            } else {
                                format!("{} · {} · {}", dev.serial, dev.product, dev.state)
                            })
                            .key("usb-device-meta")
                            .font(k.ty.mono)
                            .color(c.text_muted)
                            .wrap_anywhere(),
                        ),
                );

            if ready {
                let label = if is_busy {
                    "Setting up…"
                } else if paired_name.is_some() {
                    "Setup again"
                } else {
                    "Setup Octodroid"
                };
                row_el = row_el.child(
                    Button::new(label)
                        .variant(if paired_name.is_some() {
                            ButtonVariant::Outline
                        } else {
                            ButtonVariant::Submit
                        })
                        .icon(&oc::LINK)
                        .disabled(s.usb_setup_busy)
                        .on_press(move |s: &mut State| s.setup_usb_device(serial.clone()))
                        .build(k)
                        .key("usb-setup-btn"),
                );
            } else {
                row_el = row_el.child(
                    text("Accept the USB debugging prompt on the phone")
                        .key("usb-device-hint")
                        .font(k.ty.small)
                        .color(c.warning.fg),
                );
            }
            list = list.child(row_el);
        }
    }

    let inner = col()
        .key("usb-setup-body")
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(header)
        .child(list);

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
