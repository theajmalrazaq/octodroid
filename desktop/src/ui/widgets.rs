//! Shared layout pieces for the Octodroid desktop pages.

use rune::{El, SurfaceFit, TextStyle, col, el, icon, row, text};
use rune_kit::{Kit, Switch};

use crate::state::State;

pub fn app_icon(s: &State, key: &str, size: f32, k: &Kit) -> El {
    let _ = k;
    if let Some(pixels) = &s.icon_pixels {
        el()
            .key(key)
            .size(size, size)
            .clip_rounded(size * 0.27)
            .pixels_fit(pixels, SurfaceFit::Fill)
    } else {
        let brand = rune_theme_opencode::brand(s.config.dark);
        el()
            .key(key)
            .size(size, size)
            .radius(size * 0.27)
            .fill(brand)
            .center()
            .child(
                icon(&crate::ui::lucide::TERMINAL_ACTIVE, size * 0.55)
                    .color(rune::Color::WHITE),
            )
    }
}

pub const PAGE_TITLE: TextStyle = TextStyle::new(22.0, 650.0).lh(28.0);
pub const PAGE_DESC: TextStyle = TextStyle::new(13.0, 420.0).lh(19.0);
pub const SECTION_TITLE: TextStyle = TextStyle::new(12.0, 650.0).lh(16.0);
pub const CARD_TITLE: TextStyle = TextStyle::new(14.0, 600.0).lh(20.0);

pub fn page_header(k: &Kit, title: &str, desc: &str, trailing: Option<El>) -> El {
    let copy = col()
        .key("copy")
        .grow(1.0)
        .shrink()
        .gap(3.0)
        .child(text(title).key("title").font(PAGE_TITLE).color(k.c.text_base))
        .child(
            text(desc)
                .key("desc")
                .font(PAGE_DESC)
                .color(k.c.text_muted)
                .wrap(),
        );
    let mut root = row()
        .key("header")
        .w_full()
        .gap(16.0)
        .center_y()
        .child(copy);
    if let Some(t) = trailing {
        root = root.child(t);
    }
    root
}

pub fn card(k: &Kit, key: &str, child: El) -> El {
    col()
        .key(key)
        .w_full()
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(child)
}

pub fn section_title(k: &Kit, title: &str) -> El {
    text(title)
        .key("section-title")
        .font(SECTION_TITLE)
        .color(k.c.text_muted)
}

pub fn setting_row(k: &Kit, key: &str, title: &str, desc: &str, control: El) -> El {
    row()
        .key(key)
        .w_full()
        .py(12.0)
        .gap(16.0)
        .center_y()
        .child(
            col()
                .key("copy")
                .grow(1.0)
                .shrink()
                .gap(2.0)
                .child(
                    text(title)
                        .key("title")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .wrap(),
                )
                .child(
                    text(desc)
                        .key("desc")
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap(),
                ),
        )
        .child(control)
}

pub fn toggle_switch(k: &Kit, key: &str, checked: bool, label: &str, flip: impl Fn(&mut crate::state::State) + 'static) -> El {
    Switch::new(checked)
        .key(key)
        .label(label)
        .hide_label()
        .on_toggle(flip)
        .build(k)
}

pub fn toggle_row(
    k: &Kit,
    key: &str,
    title: &str,
    desc: &str,
    checked: bool,
    flip: impl Fn(&mut crate::state::State) + 'static,
) -> El {
    setting_row(
        k,
        key,
        title,
        desc,
        toggle_switch(k, &format!("{key}-switch"), checked, title, flip),
    )
}

pub fn divider(k: &Kit, key: &str) -> El {
    rune::el()
        .key(key)
        .w_full()
        .h(1.0)
        .fill(k.c.border_muted)
}

pub fn stat_tile(k: &Kit, key: &str, label: &str, value: &str) -> El {
    col()
        .key(key)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(1.0)
        .radius(k.radius.sm)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_muted)
        .px(7.0)
        .py(5.0)
        .child(
            text(label)
                .key("label")
                .font(k.ty.small)
                .color(k.c.text_muted),
        )
        .child(
            text(value)
                .key("value")
                .font(k.ty.small_medium)
                .color(k.c.text_base),
        )
}
