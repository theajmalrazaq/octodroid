//! Desktop window layout: sidebar navigation, page content, and overlays.

mod agent;
mod apps;
pub mod lucide;
mod devices;
mod settings;
mod skills;
mod widgets;

use rune::{Color, Cx, El, col, el, icon, row, spacer, text};
use rune_kit::{Kit, Toast, ToastRegion};
use crate::ui::lucide as oc;

use crate::state::{Page, State};

pub const SIDEBAR_W: f32 = 236.0;

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.config.dark;
    let _ = cx;
    let k = rune_theme_opencode::kit(dark);
    let c = &k.c;

    let mut overlays: Vec<El> = Vec::new();
    if let Some(toast) = &s.toast {
        let built = Toast::new("octodroid-toast", toast.title.clone())
            .description(toast.description.clone())
            .icon(k, &oc::CIRCLE_CHECK)
            .build(k);
        overlays.push(ToastRegion::new().toast(built).build(k));
    }

    let base = row()
        .key("window")
        .w_full()
        .h_full()
        .fill(c.bg_base)
        .child(sidebar(s, k))
        .child(el().key("sidebar-edge").w(1.0).h_full().fill(c.border_base))
        .child(content(s, k));

    rune_kit::root(base, overlays)
}

fn nav_glyph(page: Page) -> &'static rune::Icon {
    match page {
        Page::Agent => &oc::PROMPT,
        Page::Devices => &oc::SERVER,
        Page::Apps => &oc::DOT_GRID,
        Page::Skills => &oc::EXTENSIONS,
        Page::Settings => &oc::SETTINGS_GEAR,
    }
}

fn sidebar(s: &State, k: &Kit) -> El {
    let c = &k.c;

    let mut nav = col().key("nav").w_full().gap(2.0);
    for page in Page::ALL {
        let selected = s.page == page;
        nav = nav.child(
            row()
                .key(format!("nav-{}", page.id()))
                .role("tab")
                .label(page.title())
                .w_full()
                .h(34.0)
                .px(10.0)
                .gap(9.0)
                .center_y()
                .radius(k.radius.md)
                .fill(if selected { c.layer_03 } else { Color::TRANSPARENT })
                .hover(c.hover)
                .on_press(move |s: &mut State| {
                    s.page = page;
                    if matches!(page, Page::Apps) && !s.apps_loaded && !s.apps_busy {
                        s.refresh_apps();
                    }
                    if matches!(page, Page::Devices) {
                        if !s.usb_devices_busy {
                            s.refresh_usb_devices();
                        }
                        if !s.emulators_busy {
                            s.refresh_emulators();
                        }
                        if !s.native_android_busy {
                            s.refresh_native_android();
                        }
                        if !s.vphone_refreshing {
                            s.refresh_vphone();
                        }
                    }
                })
                .child(
                    icon(nav_glyph(page), 16.0)
                        .key("icon")
                        .color(if selected { c.icon_base } else { c.icon_muted }),
                )
                .child(
                    text(page.title())
                        .key("label")
                        .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                        .color(if selected { c.text_base } else { c.text_muted }),
                ),
        );
    }

    col()
        .key("sidebar")
        .w(SIDEBAR_W)
        .h_full()
        .fill(c.page)
        .px(12.0)
        .pt(18.0)
        .pb(14.0)
        .gap(14.0)
        .child(
            row()
                .key("brand")
                .w_full()
                .px(4.0)
                .gap(10.0)
                .center_y()
                .child(widgets::app_icon(s, "brand-icon", 34.0, k))
                .child(
                    col()
                        .key("brand-copy")
                        .grow(1.0)
                        .shrink()
                        .gap(0.0)
                        .child(
                            text("Octodroid")
                                .key("name")
                                .font(k.ty.ui_medium)
                                .color(c.text_base),
                        )
                        .child(
                            text("Android control agent")
                                .key("tag")
                                .font(k.ty.small)
                                .color(c.text_faint),
                        ),
                ),
        )
        .child(
            text("WORKSPACE")
                .key("nav-section")
                .px(6.0)
                .pt(6.0)
                .font(widgets::SECTION_TITLE)
                .color(c.text_faint),
        )
        .child(nav)
        .child(spacer())
        .child(sidebar_status(s, k))
        .child(
            row()
                .key("footer")
                .w_full()
                .px(6.0)
                .justify_between()
                .center_y()
                .child(
                    text("v1.0.0 · Linux")
                        .key("version")
                        .font(k.ty.small)
                        .color(c.text_faint),
                )
                .child(
                    row()
                        .key("theme-toggle")
                        .size(24.0, 24.0)
                        .radius(6.0)
                        .center()
                        .hover(c.hover)
                        .role("button")
                        .label(if s.config.dark {
                            "Switch to light theme"
                        } else {
                            "Switch to dark theme"
                        })
                        .on_press(|s: &mut State| {
                            s.config.dark = !s.config.dark;
                            s.auto_save_config();
                        })
                        .child(
                            icon(
                                if s.config.dark {
                                    &oc::APPEARANCE
                                } else {
                                    &oc::EYE
                                },
                                15.0,
                            )
                            .color(c.icon_muted),
                        ),
                ),
        )
}

fn sidebar_status(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let device_name = s.active_device_name();
    let (dot_color, device_label) = match (device_name.as_deref(), s.health_for_active()) {
        (Some(name), Some(crate::state::HealthState::Ok(info))) if info.ok => {
            (c.success.fg, name.to_string())
        }
        (Some(name), Some(crate::state::HealthState::Err { .. })) => {
            (c.danger.fg, format!("{name} · offline"))
        }
        (Some(name), _) => (c.text_faint, name.to_string()),
        (None, _) => (c.warning.fg, "No device paired".to_string()),
    };
    let model = s.config.llm.model.trim();
    let model_label = if model.is_empty() {
        "No model selected".to_string()
    } else {
        short_label(model, 25)
    };

    col()
        .key("status-card")
        .w_full()
        .gap(6.0)
        .radius(k.radius.md)
        .fill(c.layer_01)
        .border(1.0, c.border_muted)
        .padding(8.0)
        .child(
            row()
                .key("device-pill")
                .w_full()
                .gap(8.0)
                .center_y()
                .px(6.0)
                .py(6.0)
                .radius(k.radius.sm)
                .hover(c.hover)
                .role("button")
                .label("Open Devices")
                .on_press(|s: &mut State| s.page = Page::Devices)
                .child(el().size(8.0, 8.0).radius(4.0).fill(dot_color))
                .child(
                    text(device_label)
                        .key("device-name")
                        .font(k.ty.ui)
                        .color(c.text_base)
                        .grow(1.0)
                        .shrink(),
                )
                .child(icon(&oc::ARROW_RIGHT, 13.0).color(c.icon_faint)),
        )
        .child(
            row()
                .key("model-pill")
                .w_full()
                .gap(8.0)
                .center_y()
                .px(6.0)
                .py(6.0)
                .radius(k.radius.sm)
                .hover(c.hover)
                .role("button")
                .label("Open Settings")
                .on_press(|s: &mut State| s.page = Page::Settings)
                .child(icon(&oc::PROVIDERS, 14.0).color(c.icon_muted))
                .child(
                    text(model_label)
                        .key("model-name")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .grow(1.0)
                        .shrink(),
                ),
        )
}

pub(super) fn short_label(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_string()
    } else {
        let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn content(s: &State, k: &Kit) -> El {
    let page = match s.page {
        Page::Agent => agent::page(s, k),
        Page::Devices => devices::page(s, k),
        Page::Apps => apps::page(s, k),
        Page::Skills => skills::page(s, k),
        Page::Settings => settings::page(s, k),
    };
    col()
        .key("content")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .fill(k.c.bg_base)
        .child(page)
}

pub(super) fn scroll_page(key: &str, inner: El, k: &Kit) -> El {
    col()
        .key(key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .child(
            col()
                .key("page-column")
                .w_full()
                .px(32.0)
                .pt(28.0)
                .pb(32.0)
                .gap(20.0)
                .fill(k.c.bg_base)
                .child(inner),
        )
}
