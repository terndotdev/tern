//! A short notice that a file could not open, at the window's top right
//! where upstream's error toasts show: the file's name on one line, with the
//! reason and the whole path in its tooltip.

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_core::label_text::composed;
use tern_ui::look::{self, Lucide};

use crate::text::t;

/// How long a notice stays before it goes on its own.
pub const SHOWN_FOR: std::time::Duration = std::time::Duration::from_secs(8);

/// The widest a notice grows; a longer name is cut short.
const MAX_WIDTH: f32 = 360.;

/// A file that could not open, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNotice {
    pub path: SharedString,
    pub reason: SharedString,
}

impl FileNotice {
    pub fn new(path: impl Into<SharedString>, reason: impl Into<SharedString>) -> Self {
        Self {
            path: path.into(),
            reason: reason.into(),
        }
    }
}

/// `notice`, placed at the window's top right below the title bar, with a
/// button that calls `on_dismiss`.
pub fn render(
    notice: &FileNotice,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let t = t(cx);
    let theme = cx.theme();
    let name = std::path::Path::new(notice.path.as_ref())
        .file_name()
        .map_or_else(
            || notice.path.to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
    let title = (t.could_not_open_file)(&composed(&name));
    let details: SharedString = format!("{}\n{}", notice.reason, notice.path).into();
    div()
        .absolute()
        .top(px(look::TOP_BAR_HEIGHT + 8.))
        .right(px(16.))
        .child(
            h_flex()
                .id("file-notice")
                .max_w(px(MAX_WIDTH))
                .gap_2()
                .pl_3()
                .pr_1()
                .py_1()
                .rounded(px(look::RADIUS_LG))
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .shadow_lg()
                .text_sm()
                .text_color(theme.popover_foreground)
                .child(
                    Icon::new(Lucide::CircleAlert)
                        .size_4()
                        .flex_none()
                        .text_color(theme.danger),
                )
                .child(div().flex_1().min_w_0().truncate().child(title))
                .child(
                    look::row_icon_button("file-notice-dismiss", Lucide::X, t.dismiss_notice)
                        .on_click(move |_, window, cx| on_dismiss(window, cx)),
                )
                .tooltip(move |window, cx| Tooltip::new(details.clone()).build(window, cx)),
        )
}
