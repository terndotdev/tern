//! Where web links open and what the browser tabs keep.

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_preview::links::OpenLinksWith;
use tern_ui::look;

use crate::text::t;

/// The row's label, what it does, and words it is also found by.
pub fn texts(cx: &App) -> [&'static str; 3] {
    let t = t(cx);
    [
        t.setting_open_links,
        t.setting_open_links_help,
        t.setting_open_links_keywords,
    ]
}

/// The row, showing `current`, which `choose` sets and saves.
pub fn row(current: OpenLinksWith, choose: fn(OpenLinksWith, &mut App), cx: &App) -> AnyElement {
    let t = t(cx);
    let [label, help, _] = texts(cx);
    let control = look::picker(
        "open-links",
        OpenLinksWith::ALL
            .map(|place| {
                let label = match place {
                    OpenLinksWith::Tern => t.open_links_in_tern,
                    OpenLinksWith::Browser => t.open_links_in_default_browser,
                };
                (place, label.into())
            })
            .to_vec(),
        current,
        choose,
    );
    look::setting_row(label, Some(look::with_code(help, cx)), control, cx)
}

/// The browser data row and its search terms.
pub fn data_texts(cx: &App) -> [&'static str; 3] {
    let t = t(cx);
    [t.setting_data, t.setting_data_help, t.setting_data_keywords]
}

/// Works before any tab opens and after the last one closes.
pub fn data_row(cx: &App) -> AnyElement {
    let t = t(cx);
    let buttons = h_flex()
        .gap_2()
        .child(
            Button::new("clear-cookies")
                .outline()
                .small()
                .label(t.clear_cookies)
                .on_click(crate::data::cookies),
        )
        .child(
            Button::new("clear-cache")
                .outline()
                .small()
                .label(t.clear_cache)
                .on_click(crate::data::cache),
        )
        .into_any_element();
    look::setting_row(
        t.setting_data,
        Some(look::with_code(t.setting_data_help, cx)),
        buttons,
        cx,
    )
}
