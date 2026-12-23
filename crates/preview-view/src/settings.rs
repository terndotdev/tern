//! The setting of where web links open (`tern_preview::links`), where the
//! panel has a browser tab to open them in.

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
