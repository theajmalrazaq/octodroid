//! Apps page: list installed Android packages, install APKs, and uninstall apps via ADB.

use rune::{Align, El, SurfaceFit, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, Kit, Switch, TextInput,
};
use rune_theme_opencode::icons as oc;

use crate::state::State;
use crate::ui::{scroll_page, widgets};

pub fn page(s: &State, k: &Kit) -> El {
    let trailing = row()
        .key("apps-header-actions")
        .gap(8.0)
        .center_y()
        .child(if let Some(serial) = &s.apps_device {
            Badge::new(serial.clone())
                .variant(BadgeVariant::Subtle)
                .icon(&oc::SERVER)
                .build(k)
        } else {
            Badge::new("No ADB device")
                .variant(BadgeVariant::Neutral)
                .icon(&oc::SERVER)
                .build(k)
        })
        .child(
            Button::new(if s.apps_busy { "Loading…" } else { "Refresh" })
                .variant(ButtonVariant::Outline)
                .icon(&oc::RESET)
                .disabled(s.apps_busy)
                .on_press(|s: &mut State| s.refresh_apps())
                .build(k)
                .key("refresh-apps"),
        );

    let header = widgets::page_header(
        k,
        "Apps",
        "List installed apps on your connected Android device, install local APKs, and uninstall packages via ADB.",
        Some(trailing),
    );

    let mut body = col().key("apps-column").w_full().gap(18.0).child(header);

    if let Some(err) = &s.apps_error {
        body = body.child(
            Callout::danger()
                .title("ADB error")
                .description(err.clone())
                .build(k)
                .key("apps-error"),
        );
    }

    body = body.child(install_card(s, k)).child(apps_list_card(s, k));

    scroll_page("apps-scroll", body, k)
}

fn install_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let installing = s.apps_action_busy.as_deref() == Some("install");
    let selected = s.apk_path_edit.text.trim();
    let has_apk = !selected.is_empty();
    let can_install = !installing && !s.apps_picking_apk && has_apk;

    let selected_label = if has_apk {
        std::path::Path::new(selected)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(selected)
            .to_string()
    } else {
        "No APK selected".to_string()
    };

    let mut actions = row()
        .key("install-apk-row")
        .w_full()
        .gap(10.0)
        .center_y()
        .child(
            row()
                .key("selected-apk-pill")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h(36.0)
                .px(12.0)
                .gap(8.0)
                .center_y()
                .radius(k.radius.md)
                .fill(c.layer_02)
                .border(1.0, c.border_muted)
                .child(icon(&oc::DOT_GRID, 14.0).color(if has_apk {
                    c.icon_base
                } else {
                    c.icon_faint
                }))
                .child(
                    text(selected_label)
                        .key("selected-apk-name")
                        .font(if has_apk { k.ty.ui_medium } else { k.ty.ui })
                        .color(if has_apk { c.text_base } else { c.text_muted })
                        .grow(1.0)
                        .shrink(),
                ),
        )
        .child(
            Button::new(if s.apps_picking_apk {
                "Choosing…"
            } else {
                "Choose APK…"
            })
            .variant(ButtonVariant::Outline)
            .icon(&oc::MAGNIFYING_GLASS)
            .disabled(s.apps_picking_apk || installing)
            .on_press(|s: &mut State| s.pick_apk())
            .build(k)
            .key("choose-apk-btn"),
        );

    if has_apk && !installing {
        actions = actions.child(
            Button::new("Clear")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| {
                    s.apk_path_edit.replace_text("");
                    s.apps_error = None;
                })
                .build(k)
                .key("clear-apk-btn"),
        );
    }

    actions = actions.child(
        Button::new(if installing { "Installing…" } else { "Install APK" })
            .variant(ButtonVariant::Submit)
            .icon(&oc::PLUS)
            .disabled(!can_install)
            .on_press(|s: &mut State| s.install_apk())
            .build(k)
            .key("install-apk-btn"),
    );

    let mut inner = col()
        .key("install-apk-body")
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .child(
            row()
                .key("install-apk-head")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(icon(&oc::PLUS, 15.0).color(c.icon_base))
                .child(
                    text("Install APK")
                        .key("install-apk-title")
                        .font(widgets::CARD_TITLE)
                        .color(c.text_base),
                ),
        )
        .child(
            text("Choose an .apk file from your computer to install or update it with adb install -r.")
                .key("install-apk-desc")
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap(),
        )
        .child(actions);

    if has_apk {
        inner = inner.child(
            text(selected.to_string())
                .key("selected-apk-path")
                .font(k.ty.mono)
                .color(c.text_faint)
                .wrap_anywhere(),
        );
    }

    widgets::card(k, "install-apk-card", inner)
}

fn apps_list_card(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let query = s.apps_search.text.trim().to_lowercase();
    let filtered: Vec<_> = s
        .apps
        .iter()
        .filter(|app| {
            query.is_empty()
                || app.package.to_lowercase().contains(&query)
                || app.label.to_lowercase().contains(&query)
        })
        .collect();

    let count_label = if query.is_empty() {
        format!("{} apps", s.apps.len())
    } else {
        format!("{} / {} apps", filtered.len(), s.apps.len())
    };

    let toolbar = col()
        .key("apps-toolbar")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(10.0)
        .child(
            row()
                .key("apps-toolbar-head")
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    row()
                        .key("apps-title-group")
                        .gap(8.0)
                        .center_y()
                        .child(icon(&oc::DOT_GRID, 15.0).color(c.icon_base))
                        .child(
                            text("Installed apps")
                                .key("apps-list-title")
                                .font(widgets::CARD_TITLE)
                                .color(c.text_base),
                        )
                        .child(
                            Badge::new(count_label)
                                .variant(BadgeVariant::Subtle)
                                .build(k),
                        ),
                )
                .child(spacer())
                .child(
                    row()
                        .key("apps-system-toggle")
                        .gap(8.0)
                        .center_y()
                        .child(
                            text("System apps")
                                .key("system-label")
                                .font(k.ty.small)
                                .color(c.text_muted),
                        )
                        .child(
                            Switch::new(s.apps_show_system)
                                .key("show-system-switch")
                                .label("Show system apps")
                                .hide_label()
                                .on_toggle(|s: &mut State| s.toggle_apps_show_system())
                                .build(k),
                        ),
                ),
        )
        .child(
            col()
                .key("apps-search-wrap")
                .w_full()
                .child(
                    TextInput::new(&s.apps_search)
                        .placeholder("Filter packages…")
                        .leading_icon(&oc::MAGNIFYING_GLASS)
                        .clear_button()
                        .width(None)
                        .on_edit(|s: &mut State| &mut s.apps_search)
                        .build(k)
                        .key("apps-search-input"),
                ),
        );

    let mut list = col().key("apps-list").w_full();

    if s.apps_busy && s.apps.is_empty() {
        list = list.child(empty_state(
            k,
            "Loading installed apps…",
            "Running adb shell pm list packages on the connected device.",
        ));
    } else if s.apps.is_empty() {
        list = list.child(empty_state(
            k,
            "No apps loaded",
            "Make sure a device or emulator is connected via ADB, then press Refresh.",
        ));
    } else if filtered.is_empty() {
        list = list.child(empty_state(
            k,
            "No matching packages",
            "Try a different filter query or toggle System apps.",
        ));
    } else {
        for (idx, app) in filtered.iter().enumerate() {
            if idx > 0 {
                list = list.child(widgets::divider(k, &format!("app-div-{idx}")));
            }
            let pkg = app.package.clone();
            let label = app.label.clone();
            let pkg_for_btn = app.package.clone();
            let is_busy = s.apps_action_busy.as_deref() == Some(app.package.as_str());
            let any_busy = s.apps_action_busy.is_some();

            let icon_el = if let Some(pixels) = s.app_icons.get(&app.package) {
                el()
                    .key("app-icon")
                    .size(34.0, 34.0)
                    .clip_rounded(8.0)
                    .pixels_fit(pixels, SurfaceFit::Fit)
            } else {
                col()
                    .key("app-icon-fallback")
                    .size(34.0, 34.0)
                    .radius(8.0)
                    .fill(c.layer_02)
                    .border(1.0, c.border_muted)
                    .center()
                    .child(icon(&oc::DOT_GRID, 15.0).color(if app.is_system {
                        c.icon_faint
                    } else {
                        c.icon_base
                    }))
            };

            let name_col = if label.is_empty() {
                col()
                    .key("app-copy")
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(
                        text(pkg)
                            .key("app-pkg")
                            .font(k.ty.mono)
                            .color(c.text_base)
                            .wrap_anywhere(),
                    )
            } else {
                col()
                    .key("app-copy")
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(label)
                            .key("app-label")
                            .font(k.ty.ui_medium)
                            .color(c.text_base)
                            .wrap_anywhere(),
                    )
                    .child(
                        text(pkg)
                            .key("app-pkg")
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .wrap_anywhere(),
                    )
            };

            let row_el = row()
                .key(format!("app-row-{idx}"))
                .w_full()
                .px(16.0)
                .py(10.0)
                .gap(12.0)
                .center_y()
                .hover(c.hover)
                .child(icon_el)
                .child(name_col)
                .child(
                    Badge::new(if app.is_system { "System" } else { "User" })
                        .variant(if app.is_system {
                            BadgeVariant::Neutral
                        } else {
                            BadgeVariant::Accent
                        })
                        .build(k),
                )
                .child(
                    Button::new(if is_busy { "Removing…" } else { "Uninstall" })
                        .variant(ButtonVariant::Outline)
                        .icon(&oc::TRASH)
                        .control_size(ControlSize::Small)
                        .disabled(any_busy)
                        .on_press(move |s: &mut State| s.uninstall_app(pkg_for_btn.clone()))
                        .build(k)
                        .key(format!("uninstall-app-{idx}")),
                );
            list = list.child(row_el);
        }
    }

    let inner = col()
        .key("apps-card-inner")
        .w_full()
        .child(toolbar)
        .child(widgets::divider(k, "apps-toolbar-div"))
        .child(list);

    widgets::card(k, "apps-list-card", inner)
}

fn empty_state(k: &Kit, title: &str, desc: &str) -> El {
    col()
        .key("apps-empty")
        .w_full()
        .gap(6.0)
        .py(28.0)
        .px(16.0)
        .center()
        .child(icon(&oc::DOT_GRID, 26.0).color(k.c.icon_faint))
        .child(
            text(title.to_string())
                .key("title")
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
        .child(
            text(desc.to_string())
                .key("desc")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .align(Align::Center),
        )
}
