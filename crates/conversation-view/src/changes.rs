//! The card after a turn's last row that says what it changed in the files,
//! which opens those changes. The thread view shows them in the Changes tab
//! and counts their lines as that tab does; it gives both through [`Host`].

use gpui_kit::component::*;
use gpui_kit::*;
use tern_ui::look::{self, Lucide};

use crate::text::t;

/// The view the card shows in: it opens a turn's changes and draws their
/// counts.
pub trait Host: Sized + 'static {
    /// Shows what the turn `turn_count` names changed.
    fn show_changes(&mut self, turn_count: u64, cx: &mut Context<Self>);

    /// The lines added and removed, as the Changes tab shows them.
    fn counts(additions: u64, deletions: u64, cx: &App) -> AnyElement;
}

/// The card of the turn `turn_count` names: how many `files` it changed and
/// the lines it added and removed. Clicking it shows those changes.
pub fn card<V: Host>(
    id: &SharedString,
    turn_count: u64,
    files: u64,
    additions: u64,
    deletions: u64,
    view: &WeakEntity<V>,
    cx: &App,
) -> AnyElement {
    let view = view.clone();
    let theme = cx.theme();
    h_flex()
        .child(
            h_flex()
                .id(id.clone())
                .gap_1p5()
                .h_7()
                .px_2p5()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|style| style.bg(look::hover_fill(cx)).text_color(theme.foreground))
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(t(cx).show_changes_tooltip)
                        .build(window, cx)
                })
                .child(Icon::new(Lucide::FileText).size_3p5())
                .child((t(cx).files_changed)(files))
                .child(V::counts(additions, deletions, cx))
                .on_click(move |_, _, cx| {
                    // The view outlives its list, so the update only fails while it closes.
                    let _ = view.update(cx, |view, cx| view.show_changes(turn_count, cx));
                }),
        )
        .into_any_element()
}
