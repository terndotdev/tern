//! The card after a turn's last row that says what it changed in the files,
//! which opens those changes. The thread view shows them in the Changes tab
//! and hears of it through [`Host`].

use gpui_kit::component::*;
use gpui_kit::*;
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};

use crate::Uses;
use crate::rows::Changes;
use crate::text::t;

/// The view the card shows in, which opens a turn's changes.
pub trait Host: Sized + 'static {
    /// Shows what the turn `turn_count` names changed.
    fn show_changes(&mut self, turn_count: u64, cx: &mut Context<Self>);
}

/// The card of a turn: how many files it changed and the lines it added and
/// removed. Clicking it shows those changes.
pub fn card<V: Host>(changes: &Changes, view: &WeakEntity<V>, uses: &Uses, cx: &App) -> AnyElement {
    let Changes {
        id,
        turn_count,
        files,
        additions,
        deletions,
    } = changes.clone();
    let view = view.clone();
    let theme = cx.theme();
    h_flex()
        .child(
            h_flex()
                .id(id)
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
                .live_tooltip(t(cx).show_changes_tooltip)
                .child(Icon::new(Lucide::FileText).size_3p5())
                .child((t(cx).files_changed)(files))
                .child((uses.counts)(additions, deletions, cx))
                .on_click(move |_, _, cx| {
                    // The view outlives its list, so the update only fails while it closes.
                    let _ = view.update(cx, |view, cx| view.show_changes(turn_count, cx));
                }),
        )
        .into_any_element()
}
