//! The message rail beside the conversation, in place of its scrollbar: a
//! tick per prompt, with the one of the turn being read lit, that takes the
//! reader to it. Ported from upstream's timeline minimap.

use std::cell::RefCell;

use tern_conversation::message_rail;
use tern_ui::scroller::ScrollerState;

use super::*;

/// What the rail was drawn with and what the view measured once it was laid
/// out, so a rail drawn with an old height or an old row read draws again in
/// the next frame rather than at the next event.
#[derive(Default)]
pub(super) struct Measured {
    /// The height of the conversation, from the top bar to what shows above
    /// the composer, which the rail is centered in and sized for.
    area_height: Pixels,
    /// The row the reader was at when the list last laid the rows out.
    reading: Option<usize>,
    /// The height and the row read the rail was last drawn with, while there
    /// is a rail.
    drawn: Option<(Pixels, Option<usize>)>,
}

impl Measured {
    /// Forgets the row read in the thread before.
    pub(super) fn forget_rows(&mut self) {
        self.reading = None;
    }

    /// Notes that no rail is drawn, so there is nothing to draw again for.
    pub(super) fn no_rail(&mut self) {
        self.drawn = None;
    }
}

pub(super) type Measures = Rc<RefCell<Measured>>;

/// Over the conversation, after the list: measures the conversation and
/// reads the row the reader is at once the list has laid the rows out, and
/// draws the view again when the rail was drawn with anything else, such as
/// after the composer grew or shrank.
pub(super) fn probe(
    measures: &Measures,
    scroller: &Entity<ScrollerState>,
    view: EntityId,
) -> impl IntoElement {
    let (measures, scroller) = (measures.clone(), scroller.clone());
    canvas(
        move |bounds, _, cx| {
            let reading = scroller.read(cx).reading_row();
            let mut measured = measures.borrow_mut();
            measured.area_height = bounds.size.height;
            if reading.is_some() {
                measured.reading = reading;
            }
            let now = (measured.area_height, measured.reading);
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
    /// The row the reader is at: where the list laid the rows out, read now
    /// so a scroll moves the lit tick in the same frame, or the row read when
    /// it last laid them out while it has not laid out the rows that changed.
    fn reading_row(&self, cx: &App) -> Option<usize> {
        self.scroller
            .read(cx)
            .reading_row()
            .or(self.measures.borrow().reading)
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
        let area_height = self.measures.borrow().area_height;
        let reading = self.reading_row(cx);
        let turn_rows: Vec<usize> = prompts.iter().map(|(index, _)| *index).collect();
        let rail = message_rail::rail(&turn_rows, reading, f32::from(area_height))?;
        self.measures.borrow_mut().drawn = Some((area_height, reading));
        let theme = cx.theme();
        // Upstream's strips: muted at a quarter, the pointed one stronger,
        // and the one of the turn being read in the text color over them.
        let (unlit, pointed, lit) = (
            theme.muted_foreground.opacity(0.25),
            theme.muted_foreground.opacity(0.6),
            theme.foreground.opacity(0.55),
        );
        let reach = (rail.height / rail.ticks.len().max(2) as f32).clamp(4., 8.);
        let view = cx.weak_entity();
        let hovered = self.rail_hover.or_else(debug_hover);
        let popover = hovered.and_then(|index| rail.ticks.get(index)).map(|tick| {
            let (row, text) = &prompts[tick.turn];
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
        // and centered on the conversation top to bottom. It follows the
        // column in the frame the view is resized in, rather than a frame
        // later, and its middle follows the composer's top in the frame the
        // composer grows or shrinks in; its height follows in the next.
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
                        let row = prompts[tick.turn].0;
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
                                    view.scroller.update(cx, |scroller, cx| {
                                        scroller.scroll_to_item(row, cx)
                                    });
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
                                .debug_selector(|| RAIL_SELECTOR.into())
                                // Drawn after the composer below the
                                // conversation, so a card beside a tick near
                                // the bottom of a short conversation stays
                                // over the composer rather than under it.
                                .children(popover.map(deferred))
                                .child(ticks),
                            column_width(cx),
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

/// The rail's ticks, for a test to find where they were laid out.
const RAIL_SELECTOR: &str = "message-rail";

#[cfg(test)]
mod tests {
    // Named, not globbed: a glob brings in the kit's `test` macro in place
    // of the built-in one its expansion uses.
    use gpui_kit::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext, px, size};
    use tern_conversation::outbox::Intent;
    use tern_protocol::ids::{MessageId, ThreadId};

    use tern_conversation::message_rail;

    use super::{Place, RAIL_SELECTOR, ThreadView};
    use crate::prefs::{ChatWidth, Prefs};

    /// A thread of `turns` prompts sent from this window, more than the
    /// rail has room for, so it is as long as it gets.
    fn long_thread(
        cx: &mut TestAppContext,
        turns: usize,
    ) -> (Entity<ThreadView>, &mut VisualTestContext) {
        cx.update(gpui_kit::component::init);
        thread_in(cx, turns, px(1200.))
    }

    /// A thread of `turns` prompts sent from a new window `width` wide.
    fn thread_in(
        cx: &mut TestAppContext,
        turns: usize,
        width: Pixels,
    ) -> (Entity<ThreadView>, &mut VisualTestContext) {
        let (view, cx) = cx.add_window_view(ThreadView::new);
        cx.simulate_resize(size(width, px(900.)));
        view.update(cx, |view, _| {
            let thread = ThreadId("thread".into());
            view.open = Some(thread.clone());
            view.place = Some(Place::Thread(thread));
        });
        send(&view, cx, 0..turns);
        (view, cx)
    }

    /// Sends the prompts numbered `turns` in the open thread.
    fn send(view: &Entity<ThreadView>, cx: &mut VisualTestContext, turns: std::ops::Range<usize>) {
        view.update(cx, |view, cx| {
            let thread = view.open.clone().expect("a thread is open");
            for turn in turns {
                let text = format!("Prompt {turn}");
                view.show_sent(
                    thread.clone(),
                    MessageId(format!("message-{turn}")),
                    text.clone(),
                    text,
                    Vec::new(),
                    Vec::new(),
                    Intent::Turn,
                    cx,
                );
            }
        });
        cx.run_until_parked();
    }

    /// Where the rail and the composer were laid out.
    fn laid_out(
        view: &Entity<ThreadView>,
        cx: &mut VisualTestContext,
    ) -> (Bounds<Pixels>, Bounds<Pixels>) {
        let rail = cx
            .debug_bounds(RAIL_SELECTOR)
            .expect("a thread of many prompts has a rail");
        let composer = view.read_with(cx, |view, _| view.composer_bounds());
        (rail, composer)
    }

    /// The rail ends above the composer and is centered on the conversation
    /// above it, which starts at the top of the view.
    fn assert_beside_conversation(rail: Bounds<Pixels>, composer: Bounds<Pixels>) {
        let above = rail.top();
        let below = composer.top() - rail.bottom();
        assert!(
            below >= px(0.),
            "the rail runs {:?} past the composer's top",
            -below
        );
        assert!(
            (above - below).abs() <= px(1.),
            "the rail is not centered on the conversation: {above:?} above it, {below:?} below"
        );
    }

    /// The column and the composer keep their width and place when a thread
    /// gets its second prompt and with it a rail, so switching between a
    /// thread with a rail and one without moves neither, and the rail sits
    /// beside them inside the window, in a narrow window as in a wide one
    /// and at every chat width.
    #[gpui_kit::test]
    fn the_column_keeps_its_width_when_the_rail_appears(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        for chat_width in ChatWidth::ALL {
            cx.update(|cx| {
                cx.set_global(Prefs {
                    chat_width,
                    ..Prefs::default()
                })
            });
            for width in [px(560.), px(1200.), px(2400.)] {
                let (view, cx) = thread_in(cx, 1, width);
                assert!(
                    cx.debug_bounds(RAIL_SELECTOR).is_none(),
                    "a thread of one prompt has no rail"
                );
                let without = view.read_with(cx, |view, _| view.composer_bounds());

                send(&view, cx, 1..2);
                let (rail, with) = laid_out(&view, cx);
                let case = format!("{chat_width:?} in a window {width:?} wide");
                assert_eq!(
                    (with.left(), with.right()),
                    (without.left(), without.right()),
                    "the composer moved when the rail appeared, {case}"
                );
                assert_eq!(
                    (rail.left(), rail.right()),
                    (with.left(), with.right()),
                    "the rows' column and the composer's differ, {case}"
                );
                let ticks_end = rail.right() + px(message_rail::GAP + message_rail::WIDTH);
                assert!(
                    ticks_end <= width,
                    "the rail runs out of the window, to {ticks_end:?}, {case}"
                );
            }
        }
    }

    #[gpui_kit::test]
    fn the_longest_rail_is_centered_on_the_conversation_above_the_composer(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = long_thread(cx, 200);
        let (rail, composer) = laid_out(&view, cx);
        assert_beside_conversation(rail, composer);
    }

    #[gpui_kit::test]
    fn the_rail_follows_the_composer_as_it_grows_and_shrinks(cx: &mut TestAppContext) {
        let (view, cx) = long_thread(cx, 200);
        let (rail, composer) = laid_out(&view, cx);

        // Lines typed and a notice above the composer make it taller.
        view.update_in(cx, |view, window, cx| {
            view.composer.update(cx, |composer, cx| {
                composer.set_value("one\ntwo\nthree\nfour\nfive\nsix\nseven", window, cx)
            });
            view.queue_notice = Some("A notice above the composer".into());
            cx.notify();
        });
        cx.run_until_parked();
        let (taller_rail, taller) = laid_out(&view, cx);
        assert!(taller.top() < composer.top(), "the composer grew");
        assert!(
            taller_rail.size.height < rail.size.height,
            "the rail got shorter"
        );
        assert_beside_conversation(taller_rail, taller);

        // Cleared, it gives the rail its room back.
        view.update_in(cx, |view, window, cx| {
            view.composer
                .update(cx, |composer, cx| composer.set_value("", window, cx));
            view.queue_notice = None;
            cx.notify();
        });
        cx.run_until_parked();
        let (again_rail, again) = laid_out(&view, cx);
        assert_eq!(again.top(), composer.top());
        assert_eq!(again_rail, rail);
    }
}
