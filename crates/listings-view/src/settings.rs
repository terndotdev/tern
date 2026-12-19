//! The setting of which project the Pull Requests and Issues pages open on
//! (`tern_listings::opening`), the app's own row at the top of the Source
//! Control settings section, over the server's GitHub settings.

use gpui_kit::*;
use tern_listings::opening::OpenOn;
use tern_ui::look;

use crate::text::t;

/// The row's label, what it does, and words it is also found by.
pub fn texts(cx: &App) -> [&'static str; 3] {
    let t = t(cx);
    [
        t.setting_open_on,
        t.setting_open_on_help,
        t.setting_open_on_keywords,
    ]
}

/// The row, showing `current`, which `choose` sets and saves.
pub fn row(current: OpenOn, choose: fn(OpenOn, &mut App), cx: &App) -> AnyElement {
    let t = t(cx);
    let [label, help, _] = texts(cx);
    let control = look::picker(
        "listings-open-on",
        OpenOn::ALL
            .map(|open_on| {
                let label = match open_on {
                    OpenOn::CurrentProject => t.current_project,
                    OpenOn::AllProjects => t.all_projects,
                };
                (open_on, label.into())
            })
            .to_vec(),
        current,
        choose,
    );
    look::setting_row(label, Some(look::with_code(help, cx)), control, cx)
}
