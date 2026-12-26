//! Shortcuts to the loaded questions. The list lays out first, so the
//! marks can follow its visible rows in the same frame, including during
//! a resize, without moving the list or asking for another layout.

use std::collections::HashMap;
use std::ops::Range;

use gpui_kit::component::{ActiveTheme as _, StyledExt as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::Author;
use tern_ui::room::in_room;

use super::{Conversation, Host, Row};

const STRIP: Pixels = px(28.);
const GAP: Pixels = px(10.);
const STEP: Pixels = px(14.);
const CARD_WIDTH: Pixels = px(368.);
const ENTRY: Pixels = px(94.);

#[derive(Default)]
pub(super) struct Rail {
    /// In display order. Only a splice (history, new rows, folding work)
    /// changes the index. Streaming text and wheel events reuse it.
    questions: Vec<usize>,
    by_id: HashMap<SharedString, usize>,
    hover: Option<Hover>,
}

/// Keep the choices under the pointer by identity, even if a page lands
/// between opening the preview and clicking it.
struct Hover {
    mark: usize,
    ids: Vec<SharedString>,
}

impl Rail {
    pub(super) fn dismiss(&mut self) {
        self.hover = None;
    }

    pub(super) fn read(&mut self, rows: &[Row]) {
        self.questions.clear();
        self.by_id.clear();
        for (index, row) in rows.iter().enumerate() {
            if let Row::Message {
                author: Author::User,
                id,
                ..
            } = row
            {
                self.by_id.insert(id.clone(), self.questions.len());
                self.questions.push(index);
            }
        }
        if self
            .hover
            .as_ref()
            .is_some_and(|hover| hover.ids.iter().any(|id| !self.by_id.contains_key(id)))
        {
            self.hover = None;
        }
    }

    fn row(&self, id: &SharedString) -> Option<usize> {
        self.questions.get(*self.by_id.get(id)?).copied()
    }

    fn point_at(&mut self, mark: usize, group: Range<usize>, rows: &[Row]) -> bool {
        if self.hover.as_ref().is_some_and(|hover| hover.mark == mark) {
            return false;
        }
        let ids = self.questions[group]
            .iter()
            .map(|&i| rows[i].id().clone())
            .collect();
        self.hover = Some(Hover { mark, ids });
        true
    }
}

struct Layout {
    left: Pixels,
    top: Pixels,
    marks: usize,
}

impl Layout {
    fn new(area: Size<Pixels>, width: Option<Pixels>, count: usize) -> Option<Self> {
        let margin = (area.width - width?) / 2.;
        // Leave room for the sidebar's resize handle on the other side.
        if count < 2 || margin < STRIP + GAP + px(10.) || area.height < px(66.) {
            return None;
        }
        let marks = count.min(((area.height - px(24.)) / STEP).floor() as usize);
        Some(Self {
            left: margin - STRIP - GAP,
            top: (area.height - STEP * marks as f32) / 2.,
            marks,
        })
    }

    fn group(&self, mark: usize, count: usize) -> Range<usize> {
        mark * count / self.marks..(mark + 1) * count / self.marks
    }

    fn card(&self, mark: usize, entries: usize, height: Pixels) -> Bounds<Pixels> {
        let h = (ENTRY * entries as f32 + px(2.))
            .min(height - px(6.))
            .min(ENTRY * 3.5 + px(2.));
        let top = (self.top + STEP * mark as f32 - px(20.)).clamp(px(3.), height - h - px(3.));
        Bounds::new(point(self.left + STRIP, top), size(CARD_WIDTH, h))
    }
}

/// The questions whose turns intersect the viewport. An answer, its work
/// and changes belong to the preceding question even when it is off screen.
fn visible(
    questions: &[usize],
    rows: Range<usize>,
    viewport: Bounds<Pixels>,
    bounds: impl Fn(usize) -> Option<Bounds<Pixels>>,
) -> Range<usize> {
    let mut seen = rows
        .map_while(|i| bounds(i).map(|b| (i, b)))
        .take_while(|(_, b)| b.top() < viewport.bottom())
        .filter(|(_, b)| b.bottom() > viewport.top())
        .map(|(i, _)| i);
    let Some(first) = seen.next() else {
        return 0..0;
    };
    let last = seen.last().unwrap_or(first);
    let start = questions.partition_point(|&q| q <= first).saturating_sub(1);
    start..questions.partition_point(|&q| q <= last)
}

pub(super) fn overlay<V: Host>(width: Option<Pixels>, cx: &Context<V>) -> impl IntoElement {
    div().absolute().inset_0().child(in_room(cx.processor(
        move |view, area: Bounds<Pixels>, window, cx| {
            let conversation = view.conversation_mut();
            let rail = &mut conversation.rail;
            let count = rail.questions.len();
            let Some(layout) = Layout::new(area.size, width, count) else {
                rail.hover = None;
                return div();
            };
            let state = conversation.scroller.read(cx);
            let lit = visible(
                &rail.questions,
                state.logical_scroll_top().item_ix..state.item_count(),
                state.viewport(),
                |i| state.item_bounds(i),
            );
            let pointer = window.mouse_position() - area.origin;
            let strip = Bounds::new(
                point(layout.left, layout.top),
                size(STRIP, STEP * layout.marks as f32),
            );
            // A prepend can move a different mark under a stationary
            // pointer. Keep the open preview and its click target together.
            if let Some(hover) = &mut rail.hover
                && strip.contains(&pointer)
            {
                hover.mark =
                    (((pointer.y - layout.top) / STEP).floor() as usize).min(layout.marks - 1);
            }
            if let Some(hover) = &rail.hover
                && (hover.mark >= layout.marks
                    || (!strip.contains(&pointer)
                        && !layout
                            .card(hover.mark, hover.ids.len(), area.size.height)
                            .contains(&pointer)))
            {
                rail.hover = None;
            }

            let mut body = div().size_full();
            for mark in 0..layout.marks {
                let group = layout.group(mark, count);
                let hover = rail.hover.as_ref().filter(|h| h.mark == mark);
                let first = hover.map_or_else(
                    || conversation.rows[rail.questions[group.start]].id().clone(),
                    |h| h.ids[0].clone(),
                );
                let active = group.start < lit.end && lit.start < group.end;
                let pointed = hover.is_some();
                let color = if pointed {
                    cx.theme().primary
                } else if active {
                    cx.theme().foreground
                } else {
                    cx.theme().muted_foreground.opacity(0.45)
                };
                let length = if pointed {
                    22.
                } else if active {
                    16.
                } else {
                    10.
                };
                let dash = move || div().h(px(2.)).w(px(length)).rounded_full().bg(color);
                body = body.child(
                    v_flex()
                        .id(("question-mark", mark))
                        .absolute()
                        .left(layout.left)
                        .top(layout.top + STEP * mark as f32)
                        .w(STRIP)
                        .h(STEP)
                        .justify_center()
                        .items_center()
                        .gap(px(2.))
                        .cursor_pointer()
                        .child(dash())
                        .when(group.len() > 1, |this| this.child(dash()))
                        .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                            let c = view.conversation_mut();
                            if event.pressed_button.is_none()
                                && group.end <= c.rail.questions.len()
                                && c.rail.point_at(mark, group.clone(), &c.rows)
                            {
                                cx.notify();
                            }
                        }))
                        .on_hover(cx.listener(|_, over: &bool, _, cx| {
                            if !over {
                                cx.notify()
                            }
                        }))
                        .on_click(cx.listener(move |view, _, _, cx| jump(view, &first, cx))),
                );
            }
            if let Some(hover) = &conversation.rail.hover {
                let card = layout.card(hover.mark, hover.ids.len(), area.size.height);
                body = body.child(preview(conversation, hover, card, lit, cx));
            }
            body
        },
    )))
}

fn jump<V: Host>(view: &mut V, id: &SharedString, cx: &mut Context<V>) {
    let c = view.conversation_mut();
    c.rail.hover = None;
    if let Some(row) = c.rail.row(id) {
        c.scroller
            .update(cx, |state, cx| state.scroll_to_item(row, cx));
    }
    cx.notify();
}

/// Shape only a short prefix, including when an answer spans many screens.
fn excerpt(text: &str) -> SharedString {
    text.trim_start()
        .chars()
        .take(160)
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect::<String>()
        .into()
}

fn texts(rows: &[Row], turn: Range<usize>) -> (SharedString, Option<SharedString>) {
    let Row::Message {
        text,
        attachments,
        images,
        ..
    } = &rows[turn.start]
    else {
        return (SharedString::default(), None);
    };
    let question = if text.trim().is_empty() {
        attachments
            .clone()
            .or_else(|| images.first().map(|i| i.name.clone()))
            .unwrap_or_default()
    } else {
        excerpt(text)
    };
    // Opening a turn's work can reveal earlier assistant notes. Keep
    // showing the start of the final answer in either state.
    let answer = rows[turn.start + 1..turn.end]
        .iter()
        .rev()
        .find_map(|row| match row {
            Row::Message { text, .. } if !text.trim().is_empty() => Some(excerpt(text)),
            Row::Plan { markdown, .. } => Some(excerpt(markdown)),
            _ => None,
        });
    (question, answer)
}

fn preview<V: Host>(
    c: &Conversation,
    hover: &Hover,
    card: Bounds<Pixels>,
    lit: Range<usize>,
    cx: &Context<V>,
) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .id((ElementId::from("question-preview"), hover.ids[0].clone()))
        .absolute()
        .left(card.left())
        .top(card.top())
        .w(card.size.width)
        .h(card.size.height)
        .occlude()
        .overflow_y_scroll()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow_lg()
        .text_sm()
        .line_height(px(20.))
        .text_color(theme.popover_foreground)
        .on_hover(cx.listener(|_, over: &bool, _, cx| {
            if !over {
                cx.notify()
            }
        }))
        .children(hover.ids.iter().filter_map(|id| {
            let index = *c.rail.by_id.get(id)?;
            let questions = &c.rail.questions;
            let end = questions.get(index + 1).copied().unwrap_or(c.rows.len());
            let (question, answer) = texts(&c.rows, questions[index]..end);
            let id = id.clone();
            Some(
                v_flex()
                    .debug_selector(|| format!("preview-{id}"))
                    .id(id.clone())
                    .h(ENTRY)
                    .flex_none()
                    .justify_center()
                    .gap(px(2.))
                    .px_3()
                    .cursor_pointer()
                    .when(lit.contains(&index), |this| this.bg(theme.muted))
                    .hover(|this| this.bg(theme.accent))
                    .child(
                        div()
                            .line_clamp(2)
                            .text_ellipsis()
                            .font_medium()
                            .child(question),
                    )
                    .children(answer.map(|answer| {
                        div()
                            .line_clamp(2)
                            .text_ellipsis()
                            .text_color(theme.muted_foreground)
                            .child(answer)
                    }))
                    .on_click(cx.listener(move |view, _, _, cx| jump(view, &id, cx))),
            )
        }))
}

#[cfg(test)]
mod tests {
    use super::{Layout, STEP, visible};
    use gpui_kit::{Bounds, Pixels, point, px, size};

    fn rect(top: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(top)), size(px(900.), px(height)))
    }

    #[test]
    fn a_small_scroll_from_the_bottom_keeps_every_intersecting_turn_lit() {
        let questions = [0, 2, 4, 6, 8, 10];
        let viewport = rect(100., 240.);
        for shift in [0., 4., 30.] {
            let lit = visible(&questions, 6..12, viewport, |i| {
                Some(rect(40. + (i - 6) as f32 * 50. + shift, 50.))
            });
            assert_eq!(lit, 3..6);
        }
        // Rows merely touching either edge and measured overdraw do not count.
        assert_eq!(
            visible(&questions, 5..12, rect(100., 200.), |i| {
                Some(rect((i - 4) as f32 * 50., 50.))
            }),
            3..5
        );
    }

    #[test]
    fn a_streaming_answer_spanning_screens_keeps_its_offscreen_question_lit() {
        for height in [1600., 3200., 6400.] {
            for top in [0., -850., 400. - height] {
                let lit = visible(&[0, 4, 7], 8..9, rect(0., 400.), |i| {
                    assert_eq!(i, 8);
                    Some(rect(top, height))
                });
                assert_eq!(lit, 2..3);
            }
        }
    }

    #[test]
    fn the_rail_needs_two_questions_and_room_and_groups_without_omissions() {
        let width = Some(px(736.));
        let area = size(px(832.), px(400.));
        assert!(Layout::new(area, width, 1).is_none());
        assert!(Layout::new(area, None, 2).is_none());
        assert!(Layout::new(size(px(831.), px(400.)), width, 2).is_none());
        for n in [2, 26, 27, 300, 1000] {
            let layout = Layout::new(area, width, n).unwrap();
            assert_eq!(layout.top * 2. + STEP * layout.marks as f32, area.height);
            let all = (0..layout.marks).flat_map(|mark| layout.group(mark, n));
            assert!(all.eq(0..n));
        }
    }
}
