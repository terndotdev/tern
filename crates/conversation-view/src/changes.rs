//! The card after a turn's last row that says what it changed in the files,
//! which opens those changes in the Changes tab.

use gpui_kit::component::*;
use gpui_kit::*;
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};

use crate::conversation::Ask;
use crate::rows::{Changes, RowAsk, RowContext};
use crate::text::t;

/// The card of a turn: how many files it changed and the lines it added and
/// removed. Clicking it shows those changes.
pub fn card(changes: &Changes, context: &RowContext, cx: &App) -> AnyElement {
    let Changes {
        id,
        turn_count,
        files,
        additions,
        deletions,
    } = changes.clone();
    let asks = context.asks.clone();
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
                .child((context.uses.counts)(additions, deletions, cx))
                .on_click(move |_, _, cx| {
                    let show = Ask::ShowChanges(turn_count);
                    asks.send(RowAsk::Window(show), cx);
                }),
        )
        .into_any_element()
}
