//! The message rail beside the conversation, in place of its scrollbar: a
//! tick per prompt, lit while its turn is on screen, that takes the reader
//! to it. Ported from upstream's timeline minimap.

use std::cell::RefCell;
use std::ops::Range;

use tern_conversation::message_rail;
use tern_ui::scroller::ScrollerState;

use super::*;

/// What the rail was drawn with and what the view measured once it was laid
/// out, so a rail drawn with an old height or old rows on screen draws again
/// in the next frame rather than at the next event.
#[derive(Default)]
pub(super) struct Measured {
    /// The height of the whole view, the conversation and the composer
    /// together, which the rail is centered in and sized for.
    frame_height: Pixels,
    /// The rows on screen when the list last laid them out.
    on_screen: Option<Range<usize>>,
    /// The height and the rows on screen the rail was last drawn with, while
    /// there is a rail.
    drawn: Option<(Pixels, Option<Range<usize>>)>,
}

impl Measured {
    /// Forgets the rows on screen of the thread before.
    pub(super) fn forget_rows(&mut self) {
        self.on_screen = None;
    }

    /// Notes that no rail is drawn, so there is nothing to draw again for.
    pub(super) fn no_rail(&mut self) {
        self.drawn = None;
    }
}

pub(super) type Measures = Rc<RefCell<Measured>>;

/// Over the whole view, after the conversation: measures the view and reads
/// the rows on screen once the list has laid them out, and draws the view
/// again when the rail was drawn with anything else.
pub(super) fn probe(
    measures: &Measures,
    scroller: &Entity<ScrollerState>,
    view: EntityId,
) -> impl IntoElement {
    let (measures, scroller) = (measures.clone(), scroller.clone());
    canvas(
        move |bounds, _, cx| {
            let on_screen = scroller.read(cx).rows_on_screen();
            let mut measured = measures.borrow_mut();
            measured.frame_height = bounds.size.height;
            if on_screen.is_some() {
                measured.on_screen = on_screen;
            }
            let now = (measured.frame_height, measured.on_screen.clone());
            if measured.drawn.as_ref().is_some_and(|drawn| *drawn != now) {
                tern_ui::redraw::after_frame(view, cx);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

impl ThreadView {
    /// Whether the conversation has a rail, which the column narrows for.
    pub(super) fn has_rail(&self) -> bool {
        !self.rows.is_empty() && message_rail::shows(self.turns)
    }

    /// How much further in than the list's gutter the column and the
    /// composer sit on each side, to leave the rail its room.
    pub fn lane_inset(&self) -> Pixels {
        px(message_rail::side_room(self.has_rail()) - message_rail::GUTTER)
    }

    /// The rows on screen: where the list laid them out, read now so a
    /// scroll lights its turns in the same frame, or what it last laid out
    /// while it has not laid out the rows that changed.
    fn visible_rows(&self, cx: &App) -> Option<Range<usize>> {
        self.scroller
            .read(cx)
            .rows_on_screen()
            .or_else(|| self.measures.borrow().on_screen.clone())
    }

    /// The rail, or `None` when the thread has fewer than two prompts.
    pub(super) fn render_rail(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompts: Vec<(usize, SharedString)> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| match row {
                Row::Message {
                    author: Author::User,
                    text,
                    ..
                } => Some((index, text.clone())),
                _ => None,
            })
            .collect();
        // Prompts in pages not loaded yet come first.
        let older = self.turns.saturating_sub(prompts.len());
        let frame_height = self.measures.borrow().frame_height;
        let visible = self.visible_rows(cx);
        let turn_rows: Vec<usize> = prompts.iter().map(|(index, _)| *index).collect();
        let rail = message_rail::rail(
            self.turns,
            &turn_rows,
            visible.clone(),
            f32::from(frame_height),
        )?;
        self.measures.borrow_mut().drawn = Some((frame_height, visible));
        let theme = cx.theme();
        // Upstream's strips: muted at a quarter, the pointed one stronger,
        // and those of the turns on screen in the text color over them.
        let (unlit, pointed, lit) = (
            theme.muted_foreground.opacity(0.25),
            theme.muted_foreground.opacity(0.6),
            theme.foreground.opacity(0.55),
        );
        let reach = (rail.height / rail.ticks.len().max(2) as f32).clamp(4., 8.);
        let view = cx.weak_entity();
        let hovered = self.rail_hover.or_else(debug_hover);
        // A prompt not loaded has nothing to preview.
        let popover = hovered
            .and_then(|index| rail.ticks.get(index))
            .filter(|tick| tick.loaded)
            .map(|tick| {
                let (row, text) = &prompts[tick.turn - older];
                let title = message_rail::preview(text).to_owned();
                let answer = self.answer_after(*row);
                // Upstream's preview card: the prompt's first line, then the
                // start of the answer, beside the rail toward the column.
                v_flex()
                    .absolute()
                    .top(px(tick.top - 22.))
                    .right(px(4.))
                    .w(px(320.))
                    .p_3()
                    .rounded(px(look::RADIUS_XL))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .shadow_xl()
                    .text_sm()
                    .line_height(px(20.))
                    .text_color(theme.popover_foreground)
                    .child(div().min_w_0().truncate().font_medium().child(title))
                    .children(answer.map(|answer| {
                        div()
                            .mt_1()
                            .max_h(px(60.))
                            .overflow_hidden()
                            .text_color(theme.muted_foreground)
                            .child(answer)
                    }))
            });
        // The rail is laid out with the column, as the rows and the composer
        // are: centered in the list's gutter and the rail's room on each side,
        // and centered on the whole view top to bottom. It follows the column
        // in the frame the view is resized in, rather than a frame later.
        let ticks = div()
            .absolute()
            .top_0()
            .left(relative(1.))
            .pl(px(message_rail::GAP))
            .child(
                div()
                    .relative()
                    .w(px(message_rail::WIDTH))
                    .h(px(rail.height))
                    .children(rail.ticks.into_iter().enumerate().map(|(index, tick)| {
                        let row = tick.loaded.then(|| prompts[tick.turn - older].0);
                        let view = view.clone();
                        let hover_view = view.clone();
                        // The fisheye: the pointed strip at full width,
                        // its neighbours a little shorter.
                        let width = match hovered.map(|hovered| hovered.abs_diff(index)) {
                            Some(0) => 24.,
                            Some(1) => 16.,
                            Some(2) => 10.,
                            _ => 8.,
                        };
                        let base = if hovered == Some(index) {
                            pointed
                        } else {
                            unlit
                        };
                        div()
                            .id(("rail-tick", index))
                            .absolute()
                            .top(px(tick.top - reach / 2.))
                            .left_0()
                            .w(px(message_rail::WIDTH))
                            .h(px(reach))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .child(
                                div()
                                    .h(px(2.))
                                    .w(px(width))
                                    .rounded_full()
                                    .bg(base)
                                    .when(tick.lit, |this| {
                                        this.child(div().size_full().rounded_full().bg(lit))
                                    }),
                            )
                            .on_hover(move |hovering, _, cx| {
                                let hovering = *hovering;
                                let _ = hover_view.update(cx, |view, cx| {
                                    if hovering {
                                        view.rail_hover = Some(index);
                                    } else if view.rail_hover == Some(index) {
                                        view.rail_hover = None;
                                    }
                                    cx.notify();
                                });
                            })
                            .on_click(move |_, _, cx| {
                                // The view outlives its rail, so the update only fails while it closes.
                                let _ = view.update(cx, |view, cx| {
                                    // A prompt not loaded is above the
                                    // top, so the top goes up and the
                                    // page before it loads.
                                    view.scroller.update(cx, |scroller, cx| {
                                        scroller.scroll_to_item(row.unwrap_or(0), cx)
                                    });
                                    if row.is_none() {
                                        view.load_older(cx);
                                    }
                                    cx.notify();
                                });
                            })
                    })),
            );
        Some(
            v_flex()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .justify_center()
                .child(
                    div()
                        .flex_none()
                        .px(px(message_rail::GUTTER))
                        .child(in_lane(
                            div()
                                .relative()
                                .w_full()
                                .h(px(rail.height))
                                .children(popover)
                                .child(ticks),
                            column_width(cx),
                            self.lane_inset(),
                        )),
                )
                .into_any_element(),
        )
    }
}

impl ThreadView {
    /// The start of the answer to the prompt at `row`: its turn's last
    /// message from the agent, on one line.
    fn answer_after(&self, row: usize) -> Option<SharedString> {
        self.rows[row + 1..]
            .iter()
            .take_while(|row| {
                !matches!(
                    row,
                    Row::Message {
                        author: Author::User,
                        ..
                    }
                )
            })
            .filter_map(|row| match row {
                Row::Message {
                    author: Author::Assistant,
                    text,
                    ..
                } => Some(text),
                _ => None,
            })
            .last()
            .map(|text| message_rail::plain(text).into())
            .filter(|text: &SharedString| !text.is_empty())
    }
}

/// In a debug build, `TERN_DEBUG_RAIL_HOVER` names a tick to show as
/// pointed at, to check its preview without a pointer.
#[cfg(debug_assertions)]
fn debug_hover() -> Option<usize> {
    std::env::var("TERN_DEBUG_RAIL_HOVER").ok()?.parse().ok()
}

#[cfg(not(debug_assertions))]
fn debug_hover() -> Option<usize> {
    None
}
