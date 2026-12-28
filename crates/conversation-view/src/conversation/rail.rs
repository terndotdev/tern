//! Shortcuts to the loaded questions. The list lays out first, so the
//! marks can follow its visible rows in the same frame, including during
//! a resize, without moving the list or asking for another layout.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::{ActiveTheme as _, Disableable as _, StyledExt as _, v_flex};
use gpui_kit::*;
use tern_conversation::Author;
use tern_ui::look::{self, Lucide};
use tern_ui::room::in_room;
use tern_ui::scroller::ScrollerState;

use crate::rows::GUTTER;
use crate::text::t;

use super::{Conversation, Host, Row};

const STRIP: Pixels = px(28.);
const MARK_INSET: Pixels = px(2.);
const REST_LENGTH: f32 = 8.;
const LONGEST: f32 = 24.;
const GAP: Pixels = px(10.);
/// What the marks leave free of the pane's height, and their room in a low
/// one, as T3 Code's.
const ENDS: Rems = rems(14.75);
const LEAST_ROOM: Rems = rems(4.);
const BUTTON: Pixels = px(24.);
const ARROW_WIDTH: Rems = rems(1.25);
const CARD_WIDTH: Pixels = px(320.);
const GROUP: &str = "message-rail";

#[derive(Default)]
pub(super) struct Rail {
    /// Rebuilt on splices only, never on a scroll or a streaming text update.
    questions: Vec<usize>,
    by_id: HashMap<SharedString, usize>,
    hover: Option<Hover>,
    selection: Option<Selection>,
    motion: Motion,
}

// A jump near the end can leave several earlier questions above its target.
// Keep stepping from that target until the body moves independently.
struct Selection {
    id: SharedString,
    top: Option<ListOffset>,
}

struct Hover {
    id: SharedString,
    y: Pixels,
    remainder: f32,
    stepped: bool,
}

impl Rail {
    pub(super) fn dismiss(&mut self) {
        self.hover = None;
        self.selection = None;
        self.motion = Motion::default();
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
            .is_some_and(|h| !self.by_id.contains_key(&h.id))
        {
            self.dismiss();
        }
    }

    fn point_at(&mut self, layout: Layout, y: Pixels, rows: &[Row]) -> bool {
        // The same pointer position can come through again after a prepend
        // or a wheel event. Keep the question the reader actually saw.
        if self.hover.as_ref().is_some_and(|h| h.y == y) {
            return false;
        }
        let index = layout.index(y, self.questions.len());
        self.hover = Some(Hover {
            id: rows[self.questions[index]].id().clone(),
            y,
            remainder: self.hover.as_ref().map_or(0., |h| h.remainder),
            stepped: false,
        });
        true
    }

    fn select(&mut self, id: SharedString) {
        self.selection = Some(Selection { id, top: None });
    }

    fn moved(&mut self, top: ListOffset) {
        if let Some(selection) = &self.selection
            && selection.top.is_some_and(|previous| previous != top)
        {
            self.selection = None;
        }
    }

    fn current(&self, first: usize) -> usize {
        self.selection
            .as_ref()
            .and_then(|s| self.by_id.get(&s.id).copied())
            .unwrap_or(first)
    }

    fn step(&mut self, lines: f32, rows: &[Row], state: &ScrollerState) -> Option<(usize, usize)> {
        // Ignore the sliver of the preceding row left by a prepend. At
        // the bottom reading_row reports the last row, but we want the
        // question at the top even when several fit on the last screen.
        let top = state.logical_scroll_top();
        self.moved(top);
        let reading = if state.is_scrolled_up() {
            state.reading_row().unwrap_or(top.item_ix)
        } else {
            top.item_ix
        };
        let first = self
            .questions
            .partition_point(|&row| row <= reading)
            .saturating_sub(1);
        let current = self.current(first);
        let h = self.hover.as_mut()?;
        // One notch can report several lines. Accumulate fractional lines
        // in units of one question.
        h.remainder = if lines.abs() >= 1. {
            -lines.signum()
        } else {
            h.remainder - lines
        };
        let steps = h.remainder as isize;
        if steps == 0 {
            return None;
        }
        h.remainder -= steps as f32;
        let next = current
            .saturating_add_signed(steps)
            .min(self.questions.len() - 1);
        let id = rows[self.questions[next]].id().clone();
        h.id = id.clone();
        h.stepped = true;
        if next != current {
            self.select(id);
        }
        Some((current, next))
    }
}

#[derive(Clone, Copy)]
struct Layout {
    left: Pixels,
    top: Pixels,
    step: Pixels,
    marks: usize,
    /// How wide the strip is, which ends before the text.
    width: Pixels,
}

impl Layout {
    /// Around the middle of the pane, which goes on `above` over `area` and
    /// has the composer in it, so nothing that shows there moves the rail.
    /// `gutter` is the least room at each side of the text.
    fn new(
        area: Size<Pixels>,
        above: Pixels,
        width: Option<Pixels>,
        gutter: Rems,
        rem: Pixels,
        count: usize,
    ) -> Option<Self> {
        let least = gutter.to_pixels(rem);
        let margin = width.map_or(least, |w| ((area.width - w) / 2.).max(least));
        let narrow = margin < STRIP + GAP + px(10.);
        let pane = area.height + above;
        // Reserve both buttons even when hidden so entering the rail never
        // moves a mark. They stay below the top bar in a low pane too.
        let clear = pane - (above + BUTTON + px(4.)) * 2.;
        let room = (pane - ENDS.to_pixels(rem))
            .max(LEAST_ROOM.to_pixels(rem))
            .min(clear);
        if count < 2 || narrow && gutter != GUTTER || room < px(10.) {
            return None;
        }
        let marks = count.min((room / px(5.)) as usize);
        let step = (room / marks as f32).min(px(8.));
        // At the narrowest a mark rests midway between the pane's side and
        // the text.
        let midway = (least - px(REST_LENGTH)) / 2. - MARK_INSET;
        let left = (margin - STRIP - GAP).max(midway);
        Some(Self {
            left,
            top: (pane - step * marks as f32) / 2. - above,
            step,
            marks,
            width: STRIP.min(margin - left),
        })
    }

    fn group(self, mark: usize, count: usize) -> Range<usize> {
        mark * count / self.marks..(mark + 1) * count / self.marks
    }

    // Inverse of group, including when groups differ in size.
    fn question_mark(self, index: usize, count: usize) -> usize {
        ((index + 1) * self.marks - 1) / count
    }

    fn mark(self, y: Pixels) -> usize {
        (((y - self.top) / self.step) as usize).min(self.marks - 1)
    }

    fn index(self, y: Pixels, count: usize) -> usize {
        let mark = self.mark(y);
        let group = self.group(mark, count);
        let within = (y - self.top) / self.step - mark as f32;
        (group.start + (within * group.len() as f32) as usize).min(group.end - 1)
    }

    fn strip(self) -> Bounds<Pixels> {
        Bounds::new(
            point(self.left, self.top),
            size(self.width, self.step * self.marks as f32),
        )
    }

    fn card(self, y: Pixels, height: Pixels) -> Bounds<Pixels> {
        let h = px(106.).min(height - px(6.));
        let top = (y - h / 2.).clamp(px(3.), height - h - px(3.));
        Bounds::new(point(self.left + self.width, top), size(CARD_WIDTH, h))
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

/// Interpolate from the lengths on screen, even if the pointer crosses
/// several marks before the previous transition finishes.
#[derive(Clone, Default)]
struct Motion {
    center: Option<usize>,
    start: Option<(Instant, Rc<[f32]>)>,
}

impl Motion {
    fn length(&self, mark: usize, now: Instant) -> f32 {
        let target = match self.center.map(|i| i.abs_diff(mark)) {
            Some(0) => LONGEST,
            Some(1) => 16.,
            Some(2) => 10.,
            _ => REST_LENGTH,
        };
        let Some((start, lengths)) = &self.start else {
            return target;
        };
        let remaining = (1. - now.duration_since(*start).as_secs_f32() / 0.15).max(0.);
        let from = lengths.get(mark).copied().unwrap_or(REST_LENGTH);
        target + (from - target) * remaining * remaining
    }

    fn follow(&mut self, center: Option<usize>, marks: usize, now: Instant) {
        if center != self.center {
            self.start = Some((now, (0..marks).map(|i| self.length(i, now)).collect()));
            self.center = center;
        } else if self
            .start
            .as_ref()
            .is_some_and(|(start, _)| now.duration_since(*start).as_millis() >= 150)
        {
            self.start = None;
        }
    }
}

fn marks(layout: Layout, count: usize, lit: Range<usize>, motion: Motion) -> impl IntoElement {
    // One hit area and one paint pass, regardless of history length.
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            let now = Instant::now();
            let theme = cx.theme();
            // A narrow strip has less room to grow in.
            let longest = (bounds.size.width - MARK_INSET - px(2.)).min(px(LONGEST));
            let growth = (longest - px(REST_LENGTH)) / (LONGEST - REST_LENGTH);
            for mark in 0..layout.marks {
                let group = layout.group(mark, count);
                let color = if motion.center == Some(mark) {
                    theme.primary
                } else if group.start < lit.end && lit.start < group.end {
                    theme.foreground
                } else {
                    theme.muted_foreground.opacity(0.45)
                };
                let y = bounds.top() + layout.step * (mark as f32 + 0.5) - px(1.);
                let grown = motion.length(mark, now) - REST_LENGTH;
                let dash = Bounds::new(
                    point(bounds.left() + MARK_INSET, y.round()),
                    size(px(REST_LENGTH) + growth * grown, px(2.)),
                );
                window.paint_quad(fill(dash, color).corner_radii(px(1.)));
            }
            if motion.start.is_some() {
                window.request_animation_frame();
            }
        },
    )
    .size_full()
}

/// The message rail of a conversation with rows `width` wide, for its view to
/// draw over the [`body`](super::body) and the composer, which keep the same
/// room beside them. The pane goes on `above` over the view.
pub fn overlay<V: Host>(
    width: Option<Pixels>,
    above: Pixels,
    cx: &Context<V>,
) -> impl IntoElement + use<V> {
    div().absolute().inset_0().child(in_room(cx.processor(
        move |view, area: Bounds<Pixels>, window, cx| {
            let (gutter, rem) = (view.gutter(), window.rem_size());
            let conversation = view.conversation_mut();
            let rail = &mut conversation.rail;
            let count = rail.questions.len();
            let Some(layout) = Layout::new(area.size, above, width, gutter, rem, count) else {
                rail.dismiss();
                return div();
            };
            let state = conversation.scroller.read(cx);
            let top = state.logical_scroll_top();
            rail.moved(top);
            if let Some(selection) = &mut rail.selection {
                selection.top = Some(top);
            }
            let lit = visible(
                &rail.questions,
                top.item_ix..state.item_count(),
                state.viewport(),
                |i| state.item_bounds(i),
            );
            let pointer = window.mouse_position() - area.origin;
            if let Some(h) = &rail.hover
                && !layout.strip().contains(&pointer)
                && !layout.card(h.y, area.size.height).contains(&pointer)
            {
                rail.hover = None;
            }
            // The card stays under the pointer. The mark follows its question,
            // even after a prepend changes the groups under that pointer.
            let center = rail
                .hover
                .as_ref()
                .map(|h| layout.question_mark(rail.by_id[&h.id], count));
            if rail.hover.as_ref().is_some_and(|h| h.stepped) {
                rail.motion = Motion {
                    center,
                    start: None,
                };
            } else {
                rail.motion.follow(center, layout.marks, Instant::now());
            }
            let buttons = controls(conversation, area, layout, lit, rem, cx);
            let mut body = div().size_full().child(buttons);
            if let Some(h) = &conversation.rail.hover {
                let card = layout.card(h.y, area.size.height);
                body = body.child(preview(conversation, h, card, cx));
            }
            body
        },
    )))
}

// A 1.25rem row button centered on the resting mark extends left of
// the strip. Include that part of both buttons in the hover group.
fn button_overhang(rem: Pixels) -> Pixels {
    ARROW_WIDTH.to_pixels(rem) / 2. - MARK_INSET - px(REST_LENGTH / 2.)
}

fn controls<V: Host>(
    conversation: &Conversation,
    area: Bounds<Pixels>,
    layout: Layout,
    lit: Range<usize>,
    rem: Pixels,
    cx: &Context<V>,
) -> impl IntoElement {
    let rail = &conversation.rail;
    let count = rail.questions.len();
    let first = rail.current(lit.start);
    let overhang = button_overhang(rem);
    let t = t(cx);
    let arrow = |name: &'static str, icon, label: &'static str, index: Option<usize>| {
        let id = index
            .and_then(|i| rail.questions.get(i))
            .map(|&row| conversation.rows[row].id().clone());
        div()
            .id(name)
            .w(ARROW_WIDTH)
            .h(BUTTON)
            .flex_none()
            // Clear the button tint even when the pointer stays in the group.
            .on_hover(cx.listener(|_, over: &bool, _, cx| {
                if !over {
                    cx.notify();
                }
            }))
            .invisible()
            .group_hover(GROUP, |s| s.visible())
            .child(
                look::row_icon_button(name, icon, label)
                    .disabled(id.is_none())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(id) = &id {
                            jump(view, id, cx);
                        }
                    })),
            )
    };
    let strip = div()
        .id("rail-marks")
        .debug_selector(|| "rail-marks".into())
        .ml(overhang)
        .w(layout.width)
        .h(layout.strip().size.height)
        .flex_none()
        .cursor_pointer()
        .child(marks(layout, count, lit, rail.motion.clone()))
        .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
            let c = view.conversation_mut();
            if event.pressed_button.is_none()
                && c.rail.questions.len() == count
                && c.rail
                    .point_at(layout, event.position.y - area.top(), &c.rows)
            {
                cx.notify();
            }
        }))
        .on_hover(cx.listener(|_, over: &bool, _, cx| {
            if !over {
                cx.notify()
            }
        }))
        .on_scroll(cx.listener(move |view, event: &ScrollEvent, window, cx| {
            // A click dismisses the preview without moving the pointer.
            let c = view.conversation_mut();
            if c.rail.hover.is_none() && c.rail.questions.len() == count {
                c.rail
                    .point_at(layout, event.position.y - area.top(), &c.rows);
            }
            scroll(view, event, window, cx);
        }))
        .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
            let c = view.conversation();
            let id = if let Some(h) = &c.rail.hover {
                h.id.clone()
            } else if c.rail.questions.len() == count {
                let i = layout.index(event.position().y - area.top(), count);
                c.rows[c.rail.questions[i]].id().clone()
            } else {
                return;
            };
            jump(view, &id, cx);
        }));
    v_flex()
        .id(GROUP)
        .group(GROUP)
        .occlude()
        .absolute()
        .left(layout.left - overhang)
        .top(layout.top - BUTTON)
        .w(layout.width + overhang)
        .child(arrow(
            "rail-previous",
            Lucide::ChevronUp,
            t.rail_previous_question,
            first.checked_sub(1),
        ))
        .child(strip)
        .child(arrow(
            "rail-next",
            Lucide::ChevronDown,
            t.next_question,
            Some(first + 1),
        ))
}

fn scroll<V: Host>(view: &mut V, event: &ScrollEvent, _: &mut Window, cx: &mut Context<V>) {
    cx.stop_propagation();
    let c = view.conversation_mut();
    let lines = match event.delta {
        // A trackpad scrolls as it does over the text, whatever scrolls in
        // the rows behind the card.
        ScrollDelta::Pixels(delta) => {
            c.scroller
                .update(cx, |state, cx| state.scroll_by(-delta.y, cx));
            cx.notify();
            return;
        }
        ScrollDelta::Lines(lines) => lines.y,
    };
    let Some((current, index)) = c.rail.step(lines, &c.rows, c.scroller.read(cx)) else {
        return;
    };
    // At either boundary leave the reader's place in a long answer intact.
    if current != index {
        let row = c.rail.questions[index];
        c.scroller
            .update(cx, |state, cx| state.scroll_to_item(row, cx));
    }
    // The rail consumes the wheel before it reaches the list. Fetch at
    // the boundary, keeping the same question until the next wheel step.
    if index == 0 && c.older_to_come() {
        super::load_older(view, cx);
    }
    cx.notify();
}

fn jump<V: Host>(view: &mut V, id: &SharedString, cx: &mut Context<V>) {
    let c = view.conversation_mut();
    c.rail.hover = None;
    if let Some(&index) = c.rail.by_id.get(id) {
        c.rail.select(id.clone());
        let row = c.rail.questions[index];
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
    cx: &Context<V>,
) -> impl IntoElement {
    let theme = cx.theme();
    let id = hover.id.clone();
    let i = c.rail.by_id[&id];
    let questions = &c.rail.questions;
    let end = questions.get(i + 1).copied().unwrap_or(c.rows.len());
    let (question, answer) = texts(&c.rows, questions[i]..end);
    v_flex()
        .id("preview-space")
        .absolute()
        .left(card.left())
        .top(card.top())
        .w(card.size.width)
        .h(card.size.height)
        .justify_center()
        // Only the card itself takes clicks. The transparent room above
        // and below a short answer still belongs to the conversation.
        .on_mouse_move(cx.listener(|view, _: &MouseMoveEvent, _, cx| {
            if view.conversation_mut().rail.hover.take().is_some() {
                cx.notify();
            }
        }))
        .child(
            v_flex()
                .id("question-preview")
                .debug_selector(|| format!("preview-{id}"))
                .cursor_pointer()
                .occlude()
                .on_hover(cx.listener(|_, over: &bool, _, cx| {
                    if !over {
                        cx.notify();
                    }
                }))
                .on_scroll(cx.listener(scroll))
                .on_click(cx.listener(move |view, _, _, cx| jump(view, &id, cx)))
                .overflow_hidden()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .shadow_md()
                .text_sm()
                .line_height(px(20.))
                .text_color(theme.popover_foreground)
                .px_3()
                .py_2()
                .gap_1()
                .child(div().truncate().font_medium().child(question))
                .children(answer.map(|a| {
                    div()
                        .line_clamp(3)
                        .text_ellipsis()
                        .text_color(theme.muted_foreground)
                        .child(a)
                })),
        )
}

#[cfg(test)]
mod tests {
    use super::{
        ARROW_WIDTH, BUTTON, GUTTER, Layout, MARK_INSET, Motion, REST_LENGTH, button_overhang,
        visible,
    };
    use gpui_kit::{Bounds, Pixels, point, px, rems, size};
    use std::time::{Duration, Instant};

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
        let layout = |width: f32, height: f32, gutter, count| {
            let area = size(px(width), px(height));
            Layout::new(area, px(0.), Some(px(736.)), gutter, px(16.), count)
        };
        let area = size(px(832.), px(400.));
        assert!(layout(832., 400., GUTTER, 1).is_none());
        assert!(layout(832., 65., GUTTER, 2).is_none());
        // Where the gutter is narrower, only a wide margin has it.
        assert!(layout(831., 400., GUTTER, 2).is_some());
        assert!(layout(831., 400., rems(0.75), 2).is_none());
        assert!(layout(832., 400., rems(0.75), 2).is_some());
        // T3 Code's 14.75rem stay free at the ends.
        for n in [2, 19, 20, 300, 1000] {
            let layout = layout(832., 400., GUTTER, n).unwrap();
            assert_eq!(
                layout.top * 2. + layout.step * layout.marks as f32,
                area.height
            );
            assert!((px(5.)..=px(8.)).contains(&layout.step));
            if n <= 20 {
                assert_eq!(layout.step, px(8.));
                assert_eq!(layout.marks, n);
            }
            for mark in 0..layout.marks {
                for index in layout.group(mark, n) {
                    assert_eq!(layout.question_mark(index, n), mark);
                }
                let y = layout.top + layout.step * (mark as f32 + 0.5);
                assert!(layout.group(mark, n).contains(&layout.index(y, n)));
                let card = layout.card(y, area.height);
                assert!(card.top() >= px(3.) && card.bottom() <= area.height - px(3.));
            }
            let all = (0..layout.marks).flat_map(|mark| layout.group(mark, n));
            assert!(all.eq(0..n));
        }
    }

    #[test]
    fn the_rail_is_around_the_middle_of_the_pane_and_below_the_top_bar() {
        let above = px(52.);
        for height in [180., 260., 500., 960.] {
            for count in [2, 10, 80, 300] {
                let area = size(px(784.), px(height));
                let layout =
                    Layout::new(area, above, Some(px(736.)), GUTTER, px(16.), count).unwrap();
                let strip = layout.strip();
                let middle = above + strip.center().y;
                assert_eq!(middle.round(), ((above + area.height) / 2.).round());
                assert!(strip.top() - BUTTON >= px(0.));
                assert!(strip.bottom() + BUTTON <= area.height);
            }
        }
    }

    #[test]
    fn the_rail_ends_before_the_text_in_any_margin() {
        for rem in [12., 16., 20.] {
            for margin in [0., 24., 30., 47., 48., 200.] {
                let (area, rem) = (size(px(736. + margin * 2.), px(400.)), px(rem));
                let layout = Layout::new(area, px(0.), Some(px(736.)), GUTTER, rem, 9).unwrap();
                let text = px(margin).max(GUTTER.to_pixels(rem));
                assert!(layout.left + layout.width <= text);
                let arrow = layout.left - button_overhang(rem);
                assert!(arrow > px(0.) && arrow + ARROW_WIDTH.to_pixels(rem) < text);
                // A mark at rest keeps clear of the pane's side and the text.
                let mark = layout.left + MARK_INSET;
                assert!(mark >= px(5.) && text - mark - px(REST_LENGTH) >= px(5.));
                if margin >= 48. {
                    assert_eq!((layout.width, text - layout.left), (px(28.), px(38.)));
                }
            }
        }
    }

    #[test]
    fn arrows_stay_centered_on_the_resting_mark_at_each_zoom() {
        let rest = Motion::default().length(0, Instant::now());
        let axis = MARK_INSET + px(rest / 2.);
        for (rem, button_width) in [(12., 15.), (16., 20.), (20., 25.)] {
            assert_eq!(px(button_width / 2.) - button_overhang(px(rem)), axis);
        }
    }

    #[test]
    fn only_nearby_marks_grow_and_a_change_of_direction_starts_where_they_are() {
        let mut motion = Motion::default();
        let start = Instant::now();
        motion.follow(Some(3), 8, start);
        assert_eq!(motion.length(3, start), 8.);
        let halfway = start + Duration::from_millis(75);
        let length = motion.length(3, halfway);
        assert!(length > 8. && length < 24.);
        motion.follow(Some(4), 8, halfway);
        assert_eq!(motion.length(3, halfway), length);
        let end = halfway + Duration::from_millis(150);
        motion.follow(Some(4), 8, end);
        assert!(motion.start.is_none());
        let lengths = (0..8).map(|i| motion.length(i, end)).collect::<Vec<_>>();
        assert_eq!(lengths, [8., 8., 10., 16., 24., 16., 10., 8.]);
        motion.follow(None, 8, end);
        assert_eq!(motion.length(4, end + Duration::from_millis(150)), 8.);
    }
}
