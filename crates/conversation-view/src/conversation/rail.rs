//! Shortcuts to the thread's questions, those in rows not loaded yet too, so
//! a page that lands changes no mark. The list lays out first, so the marks
//! can follow its visible rows in the same frame, including during a resize,
//! without moving the list or asking for another layout.

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::{ActiveTheme as _, Disableable as _, StyledExt as _, v_flex};
use gpui_kit::*;
use tern_conversation::message_context::{answer_text, display_text};
use tern_conversation::{Author, markdown, user_message};
use tern_core::label_text::composed;
use tern_l10n::Locale;
use tern_protocol::context_links::without_cut_link;
use tern_protocol::thread::ThreadQuestion;
use tern_ui::look::{self, Lucide};
use tern_ui::room::in_room;
use tern_ui::scroller::ScrollerState;

use crate::rows::GUTTER;
use crate::text::{t, text};

use super::{Conversation, Row};
use gesture::Gesture;

pub(super) mod gesture;

const STRIP: Pixels = px(28.);
const MARK_INSET: Pixels = px(2.);
const REST_LENGTH: f32 = 8.;
const LONGEST: f32 = 24.;
const GAP: Pixels = px(10.);
/// What the marks leave free of the pane's height, and their room in a low
/// one, as T3 Code's.
const ENDS: Rems = rems(14.75);
const LEAST_ROOM: Rems = rems(4.);
/// How little of a turn's end at the top of the viewport does not light its
/// mark: a page that lands shows as much of the row before the reader's, in the
/// room the list had above its first one.
const END: Rems = rems(0.5);
const BUTTON: Pixels = px(24.);
const ARROW_WIDTH: Rems = rems(1.25);
const CARD_WIDTH: Pixels = px(320.);
const GROUP: &str = "message-rail";
/// How near to the first loaded question a gesture asks for the page before
/// it, in questions, so that it lands by the time the gesture is there.
const AHEAD: usize = 10;
/// How long the pointer is on the marks before the card shows. One on its way
/// from the sidebar to the conversation is over them for less.
pub(super) const REST: Duration = Duration::from_millis(300);
/// How long the card stays once the pointer has left it and the marks, which
/// one on its way from one to the other can do.
pub(super) const GRACE: Duration = Duration::from_millis(150);

#[derive(Default)]
pub(super) struct Rail {
    /// Every question, oldest first: those not loaded, then those in the
    /// rows. Rebuilt when either change, never on a scroll or a streaming
    /// text update.
    ids: Vec<SharedString>,
    by_id: HashMap<SharedString, usize>,
    /// The rows of those loaded, the last of `ids`.
    rows: Vec<usize>,
    hover: Option<Hover>,
    /// Whether the card shows for `hover`: the pointer has been on the marks
    /// for [`REST`], or a step came before that. It lasts until the pointer
    /// has left both the marks and the card.
    rested: bool,
    resting: Option<Task<()>>,
    /// Where the pointer was when it was last on the marks or the card. While
    /// it has not moved since, a card that got lower under it is not left.
    over: Option<Point<Pixels>>,
    leaving: Option<Leaving>,
    /// Where the card was drawn last, in the window.
    card: Rc<Cell<Option<Bounds<Pixels>>>>,
    selection: Option<Selection>,
    /// The question to go to once the pages up to it are loaded, and
    /// [`ScrollerState::scrolls`] when it was picked: a scroll since then
    /// calls it off.
    wanted: Option<(SharedString, usize)>,
    gesture: Gesture,
    motion: Motion,
}

// A jump near the end can leave several earlier questions above its target.
// Keep stepping from that target until the body moves independently.
struct Selection {
    id: SharedString,
    top: Option<ListOffset>,
}

/// The pointer on neither the marks nor the card, which still shows.
struct Leaving {
    since: Instant,
    /// How far from the card it was then.
    away: f32,
    _look_again: Task<()>,
}

struct Hover {
    id: SharedString,
    y: Pixels,
    remainder: f32,
    stepped: bool,
}

impl Rail {
    pub(super) fn dismiss(&mut self) {
        self.leave();
        self.selection = None;
        self.motion = Motion::default();
    }

    /// Forgets the pointer, which is on neither the marks nor the card.
    fn leave(&mut self) {
        self.hover = None;
        self.rested = false;
        self.resting = None;
        self.over = None;
        self.leaving = None;
    }

    /// Follows the pointer as the rail is drawn. Once it has left the marks
    /// and the card, the card goes after [`GRACE`], unless it is back by then
    /// or has come nearer to the card.
    fn follow(&mut self, pointer: Point<Pixels>, on_marks: bool, cx: &Context<Conversation>) {
        let card = self.card.take();
        let shows = self.hover.is_some() && self.rested;
        let on_card = shows
            && (card.is_some_and(|card| card.contains(&pointer)) || self.over == Some(pointer));
        if on_marks || on_card {
            self.over = Some(pointer);
            self.leaving = None;
            return;
        }
        let Some(card) = card.filter(|_| shows) else {
            self.leave();
            return;
        };
        let now = cx.background_executor().now();
        let away = distance(card, pointer);
        if let Some(leaving) = &self.leaving {
            if now.duration_since(leaving.since) < GRACE {
                return;
            }
            if away >= leaving.away {
                self.leave();
                return;
            }
        }
        self.leaving = Some(Leaving {
            since: now,
            away,
            _look_again: cx.spawn(async move |view, cx| {
                cx.background_executor().timer(GRACE).await;
                let _ = view.update(cx, |_, cx| cx.notify());
            }),
        });
    }

    /// Calls off going to a question that is not loaded.
    pub(super) fn stay(&mut self) {
        self.wanted = None;
    }

    /// Whether the questions not loaded are still `older`.
    pub(super) fn follows(&self, older: &[ThreadQuestion]) -> bool {
        self.ids[..self.not_loaded()]
            .iter()
            .map(SharedString::as_ref)
            .eq(older
                .iter()
                .map(|question| question.source_item_id.as_str()))
    }

    pub(super) fn read(&mut self, older: &[ThreadQuestion], rows: &[Row]) {
        self.rows.clear();
        self.ids.clear();
        self.ids.extend(
            older
                .iter()
                .map(|question| SharedString::from(question.source_item_id.0.clone())),
        );
        for (index, row) in rows.iter().enumerate() {
            if let Row::Message {
                author: Author::User,
                id,
                ..
            } = row
            {
                self.ids.push(id.clone());
                self.rows.push(index);
            }
        }
        self.by_id = self.ids.iter().cloned().zip(0..).collect();
        if self
            .hover
            .as_ref()
            .is_some_and(|h| !self.by_id.contains_key(&h.id))
        {
            self.dismiss();
        }
    }

    /// How many questions are not loaded.
    pub(super) fn not_loaded(&self) -> usize {
        self.ids.len() - self.rows.len()
    }

    pub(super) fn loaded(&self) -> usize {
        self.rows.len()
    }

    /// The row of a question, once it is loaded.
    fn row(&self, question: usize) -> Option<usize> {
        self.rows
            .get(question.checked_sub(self.not_loaded())?)
            .copied()
    }

    /// How many questions there are up to a row, with it.
    fn up_to(&self, row: usize) -> usize {
        self.not_loaded() + self.rows.partition_point(|&q| q <= row)
    }

    fn point_at(&mut self, layout: Layout, y: Pixels) -> bool {
        // The same pointer position can come through again after a prepend
        // or a wheel event. Keep the question the reader actually saw.
        if self.hover.as_ref().is_some_and(|h| h.y == y) {
            return false;
        }
        let index = layout.index(y, self.ids.len());
        self.hover = Some(Hover {
            id: self.ids[index].clone(),
            y,
            remainder: self.hover.as_ref().map_or(0., |h| h.remainder),
            stepped: false,
        });
        true
    }

    fn select(&mut self, id: SharedString) {
        self.selection = Some(Selection { id, top: None });
    }

    fn moved(&mut self, state: &ScrollerState) {
        let top = state.logical_scroll_top();
        self.selection
            .take_if(|s| s.top.is_some_and(|previous| previous != top));
        self.wanted
            .take_if(|(_, scrolls)| *scrolls != state.scrolls());
    }

    fn current(&self, first: usize) -> usize {
        let wanted = self.wanted.as_ref().map(|(id, _)| id);
        wanted
            .or(self.selection.as_ref().map(|s| &s.id))
            .and_then(|id| self.by_id.get(id).copied())
            .unwrap_or(first)
    }

    /// The questions whose turns intersect the viewport. An answer, its work
    /// and changes belong to the preceding question even when it is off screen
    /// or not loaded.
    fn visible(
        &self,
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
        self.up_to(first).saturating_sub(1)..self.up_to(last)
    }

    /// How many questions a turn of the wheel goes on by, back when negative.
    fn notch(&mut self, lines: f32) -> isize {
        let Some(h) = &mut self.hover else {
            return 0;
        };
        // One notch can report several lines. Accumulate fractional lines
        // in units of one question.
        h.remainder = if lines.abs() >= 1. {
            -lines.signum()
        } else {
            h.remainder - lines
        };
        let steps = h.remainder as isize;
        h.remainder -= steps as f32;
        steps
    }

    /// Moves the preview `steps` questions on from the reader's, back to
    /// `first` at most. Returns the reader's and the one it came to.
    fn step(
        &mut self,
        steps: isize,
        first: usize,
        state: &ScrollerState,
    ) -> Option<(usize, usize)> {
        // Ignore the sliver of the preceding row left by a prepend. At
        // the bottom reading_row reports the last row, but we want the
        // question at the top even when several fit on the last screen.
        self.moved(state);
        let top = state.logical_scroll_top();
        let reading = if state.is_scrolled_up() {
            state.reading_row().unwrap_or(top.item_ix)
        } else {
            top.item_ix
        };
        let current = self.current(self.up_to(reading).saturating_sub(1));
        let h = self.hover.as_mut().filter(|_| steps != 0)?;
        let next = current.saturating_add_signed(steps).min(self.ids.len() - 1);
        let next = next.max(first.min(current));
        h.id = self.ids[next].clone();
        h.stepped = true;
        self.rested = true;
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

/// How far a point is from the nearest side of `bounds` around it.
fn distance(bounds: Bounds<Pixels>, point: Point<Pixels>) -> f32 {
    let x = (bounds.left() - point.x).max(point.x - bounds.right());
    let y = (bounds.top() - point.y).max(point.y - bounds.bottom());
    f32::from(x.max(px(0.))).hypot(f32::from(y.max(px(0.))))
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

// A 1.25rem row button centered on the resting mark extends left of
// the strip. Include that part of both buttons in the hover group.
fn button_overhang(rem: Pixels) -> Pixels {
    ARROW_WIDTH.to_pixels(rem) / 2. - MARK_INSET - px(REST_LENGTH / 2.)
}

fn controls(
    rail: &Rail,
    area: Bounds<Pixels>,
    layout: Layout,
    lit: Range<usize>,
    rem: Pixels,
    cx: &Context<Conversation>,
) -> impl IntoElement {
    let count = rail.ids.len();
    let first = rail.current(lit.start);
    let overhang = button_overhang(rem);
    let t = t(cx);
    let arrow = |name: &'static str, icon, label: &'static str, index: Option<usize>| {
        let id = index.and_then(|i| rail.ids.get(i)).cloned();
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
                            view.jump_to(id, cx);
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
            let rail = &mut view.rail;
            if event.pressed_button.is_none()
                && rail.ids.len() == count
                && rail.point_at(layout, event.position.y - area.top())
            {
                view.rest_on_marks(cx);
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
            let rail = &mut view.rail;
            if rail.hover.is_none() && rail.ids.len() == count {
                rail.point_at(layout, event.position.y - area.top());
            }
            view.scroll_rail(event, window, cx);
        }))
        .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
            let rail = &view.rail;
            let id = if let Some(h) = &rail.hover {
                h.id.clone()
            } else if rail.ids.len() == count {
                let i = layout.index(event.position().y - area.top(), count);
                rail.ids[i].clone()
            } else {
                return;
            };
            view.jump_to(&id, cx);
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

impl Conversation {
    /// The message rail, to draw over the [`body`](Conversation::body) and the composer, which
    /// keep the same room beside them. The pane goes on `above` over the view.
    pub fn message_rail(above: Pixels, cx: &Context<Self>) -> impl IntoElement + use<> {
        div().absolute().inset_0().child(in_room(cx.processor(
            move |conversation, area: Bounds<Pixels>, window, cx| {
                let (gutter, rem) = (conversation.gutter(), window.rem_size());
                let width = conversation.look.width;
                let rail = &mut conversation.rail;
                let count = rail.ids.len();
                let Some(layout) = Layout::new(area.size, above, width, gutter, rem, count) else {
                    rail.dismiss();
                    return div();
                };
                let state = conversation.scroller.read(cx);
                let top = state.logical_scroll_top();
                rail.moved(state);
                if let Some(selection) = &mut rail.selection {
                    selection.top = Some(top);
                }
                // With a pixel of rounding.
                let end = END.to_pixels(rem) + px(1.);
                let mut viewport = state.viewport();
                viewport.origin.y += end;
                viewport.size.height -= end;
                let lit = rail.visible(top.item_ix..state.item_count(), viewport, |i| {
                    state.item_bounds(i)
                });
                let pointer = window.mouse_position();
                let on_marks = layout.strip().contains(&(pointer - area.origin));
                rail.follow(pointer, on_marks, cx);
                let card = rail.hover.as_ref().filter(|_| rail.rested);
                let card = card.map(|h| layout.card(h.y, area.size.height));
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
                let buttons = controls(&conversation.rail, area, layout, lit, rem, cx);
                let mut body = div().size_full().child(hear_gestures(cx)).child(buttons);
                if let Some((h, card)) = conversation.rail.hover.as_ref().zip(card) {
                    body = body.child(preview(conversation, h, card, cx));
                }
                body
            },
        )))
    }

    /// Has the card show once the pointer has been on the marks for [`REST`].
    fn rest_on_marks(&mut self, cx: &mut Context<Self>) {
        let rail = &mut self.rail;
        if rail.rested || rail.resting.is_some() {
            return;
        }
        rail.resting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let _ = this.update(cx, |this, cx| {
                this.rail.rested = true;
                cx.notify();
            });
        }));
    }
}

/// Has the rail follow the trackpad wherever the pointer is. A gesture can go
/// on over the rail that began elsewhere, and the other way around.
fn hear_gestures(cx: &Context<Conversation>) -> impl IntoElement + use<> {
    let view = cx.weak_entity();
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            window.on_mouse_event(move |event: &ScrollEvent, phase, _, cx| {
                let Some(distance) = gesture::distance(event).filter(|_| phase.capture()) else {
                    return;
                };
                let now = cx.background_executor().now();
                let over = view.update(cx, |view, _| {
                    let gesture = &mut view.rail.gesture;
                    gesture.hear(distance, event.touch_phase, now)
                });
                if over.unwrap_or(false) {
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .size_full()
}

impl Conversation {
    fn scroll_rail(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let now = cx.background_executor().now();
        let gesture = gesture::distance(event)
            .and_then(|distance| self.rail.gesture.step(distance, event.touch_phase, now));
        let steps = match (gesture, event.delta) {
            (Some(steps), _) => return self.glide(steps, cx),
            (None, ScrollDelta::Lines(lines)) => self.rail.notch(lines.y),
            // It scrolls as it does over the text, whatever scrolls in the rows
            // behind the card.
            (None, ScrollDelta::Pixels(delta)) => {
                self.scroller
                    .update(cx, |state, cx| state.scroll_by(-delta.y, cx));
                cx.notify();
                return;
            }
        };
        let Some((current, index)) = self.rail.step(steps, 0, self.scroller.read(cx)) else {
            return;
        };
        // At either boundary leave the reader's place in a long answer intact.
        if current != index {
            self.go_to_question(index, cx);
        }
        // The rail consumes the wheel before it reaches the list. Fetch at
        // the boundary, keeping the same question until the next wheel step.
        if index == 0 && self.reading.older_to_come() {
            self.load_older(cx);
        }
        cx.notify();
    }

    /// Goes `steps` questions on with a gesture. The card never goes without the
    /// conversation: where no more are loaded, both wait for the next page, as a
    /// scroll of the text does.
    fn glide(&mut self, steps: isize, cx: &mut Context<Self>) {
        if steps == 0 {
            return;
        }
        // It goes from where the reader is, not on to a question picked before.
        self.stay_here(cx);
        let first = self.rail.not_loaded();
        let Some((current, index)) = self.rail.step(steps, first, self.scroller.read(cx)) else {
            return;
        };
        if current != index {
            self.go_to_question(index, cx);
        }
        if steps < 0 && index < first + AHEAD && self.reading.older_to_come() {
            self.load_older(cx);
        }
        cx.notify();
    }

    pub(super) fn jump_to(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let rail = &mut self.rail;
        rail.hover = None;
        if let Some(&index) = rail.by_id.get(id) {
            self.go_to_question(index, cx);
        }
        cx.notify();
    }

    /// Scrolls to a question. One that is not loaded stays wanted while the pages
    /// up to it load, one after another, and the reader stays where they are.
    fn go_to_question(&mut self, question: usize, cx: &mut Context<Self>) {
        let id = self.rail.ids[question].clone();
        if let Some(row) = self.rail.row(question) {
            self.rail.wanted = None;
            self.rail.select(id);
            self.scroller
                .update(cx, |state, cx| state.scroll_to_item(row, cx));
        } else {
            let state = self.scroller.read(cx);
            // The scrollbar can be on its way to another place.
            state.cancel_drag();
            self.rail.wanted = Some((id, state.scrolls()));
            self.load_older(cx);
        }
    }

    /// Goes on to the question wanted once a page landed. After one that failed
    /// it goes to the first message instead, where why shows, with the retry.
    pub(super) fn go_on_to_wanted(&mut self, cx: &mut Context<Self>) {
        self.rail.moved(self.scroller.read(cx));
        let Some((id, _)) = &self.rail.wanted else {
            return;
        };
        let question = self.rail.by_id.get(id).copied();
        if self.reading.thread.older_error().is_some() {
            self.rail.wanted = None;
            self.scroller
                .update(cx, |state, cx| state.scroll_to_item(0, cx));
        } else if let Some(question) = question {
            self.go_to_question(question, cx);
        } else {
            // A rewind took it away meanwhile.
            self.rail.wanted = None;
        }
    }
}

/// How much of an answer its card reads, in characters: what the server sends
/// of one that is not loaded (`reads/questions.rs` in `tern-server-projection`),
/// so the card says the same once it is.
const ANSWER_CHARS: usize = 200;

/// The start of an answer or a plan as it reads. `None` while it shows no
/// text.
fn answer_excerpt(text: &str) -> Option<SharedString> {
    let text = text.trim_start();
    let last = text.char_indices().nth(ANSWER_CHARS - 1);
    let start = match last {
        Some((at, last)) => without_cut_link(&text[..at + last.len_utf8()]),
        None => text,
    };
    let reads = markdown::excerpt(&answer_text(start), last.is_some());
    (!reads.is_empty()).then(|| excerpt(&reads))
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

/// The start of a question and of its answer, for its card.
pub(super) fn texts(c: &Conversation, question: usize) -> (SharedString, Option<SharedString>) {
    let next = c.rail.row(question + 1).unwrap_or(c.rows.len());
    let Some(row) = c.rail.row(question) else {
        let Some(asked) = c.reading.thread.older_questions().get(question) else {
            return (SharedString::default(), None);
        };
        // The end of its turn can be loaded, with more of its answer by now. A
        // plan there counts last, as the answer can be before what is loaded.
        let loaded = if question + 1 == c.rail.not_loaded() {
            &c.rows[..next]
        } else {
            &[]
        };
        let answer = written(loaded)
            .or(asked.answer.as_deref())
            .or_else(|| plan(loaded));
        return (
            older_question(asked, question, c.reading.locale),
            answer.and_then(answer_excerpt),
        );
    };
    let Row::Message {
        text,
        attachments,
        images,
        ..
    } = &c.rows[row]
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
    // As the server picks the answer of one that is not loaded.
    let turn = &c.rows[row + 1..next];
    let answer = written(turn).or_else(|| plan(turn));
    (question, answer.and_then(answer_excerpt))
}

/// What the agent last wrote in the rows of a turn. Opening a turn's work can
/// reveal earlier assistant notes. Keep the final answer in either state.
fn written(rows: &[Row]) -> Option<&str> {
    rows.iter().rev().find_map(|row| match row {
        Row::Message { text, .. } if !text.trim().is_empty() => Some(text.as_ref()),
        _ => None,
    })
}

/// The last plan in the rows of a turn, which a finished one folds away with
/// its work.
fn plan(rows: &[Row]) -> Option<&str> {
    rows.iter().rev().find_map(|row| match row {
        Row::Plan { markdown, .. } if !markdown.trim().is_empty() => Some(markdown.as_ref()),
        Row::Turn { plan, .. } => plan.as_deref(),
        _ => None,
    })
}

/// The start of a question that is not loaded, as its row will show it.
fn older_question(asked: &ThreadQuestion, index: usize, locale: Locale) -> SharedString {
    let t = text(locale);
    let Some(text) = &asked.text else {
        return (t.earlier_question)(index + 1).into();
    };
    let (text, _) = user_message::presentation(
        text,
        asked.message_id.as_ref().map_or("", |id| &id.0),
        asked.created_by.as_deref(),
        None,
        asked.scheduled,
    );
    let shown = display_text(text);
    if !shown.trim().is_empty() {
        return excerpt(&shown);
    }
    let (images, files): (Vec<_>, Vec<_>) = asked
        .attachments
        .iter()
        .partition(|sent| sent.kind == "image");
    if files.is_empty() {
        let image = images.first().map(|sent| sent.name.clone());
        return image.unwrap_or_default().into();
    }
    let names: Vec<_> = files.iter().map(|sent| sent.name.as_str()).collect();
    (t.attached)(&composed(&names.join(", "))).into()
}

fn preview(
    c: &Conversation,
    hover: &Hover,
    card: Bounds<Pixels>,
    cx: &Context<Conversation>,
) -> impl IntoElement {
    let theme = cx.theme();
    let id = hover.id.clone();
    let (question, answer) = texts(c, c.rail.by_id[&id]);
    let drawn = c.rail.card.clone();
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
            if view.rail.leaving.is_none() {
                cx.notify();
            }
        }))
        // The card can get lower under the pointer from one question to the
        // next. What goes on there without a move is still the rail's.
        .on_scroll(cx.listener(|view, event: &ScrollEvent, window, cx| {
            if view.rail.over == Some(event.position) {
                view.scroll_rail(event, window, cx);
            }
        }))
        .child(
            // What hides its overflow has its border left out of where it
            // takes the pointer. The card is one element further in, so that
            // its border is part of it.
            v_flex()
                .id("question-preview")
                .debug_selector(|| format!("preview-{id}"))
                .relative()
                .min_h_0()
                .cursor_pointer()
                .occlude()
                .on_hover(cx.listener(|_, over: &bool, _, cx| {
                    if !over {
                        cx.notify();
                    }
                }))
                .on_scroll(cx.listener(Conversation::scroll_rail))
                .on_click(cx.listener(move |view, _, _, cx| view.jump_to(&id, cx)))
                .child(
                    canvas(
                        move |bounds, _, _| drawn.set(Some(bounds)),
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .child(
                    v_flex()
                        .min_h_0()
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
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::{
        ARROW_WIDTH, BUTTON, GUTTER, Layout, MARK_INSET, Motion, REST_LENGTH, Rail, button_overhang,
    };
    use gpui_kit::{Bounds, Pixels, point, px, rems, size};
    use std::time::{Duration, Instant};

    fn rect(top: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(top)), size(px(900.), px(height)))
    }

    /// A rail with no more questions than those in `rows`.
    fn loaded(rows: &[usize]) -> Rail {
        Rail {
            ids: vec!["question".into(); rows.len()],
            rows: rows.to_vec(),
            ..Rail::default()
        }
    }

    #[test]
    fn a_small_scroll_from_the_bottom_keeps_every_intersecting_turn_lit() {
        let rail = loaded(&[0, 2, 4, 6, 8, 10]);
        let viewport = rect(100., 240.);
        for shift in [0., 4., 30.] {
            let lit = rail.visible(6..12, viewport, |i| {
                Some(rect(40. + (i - 6) as f32 * 50. + shift, 50.))
            });
            assert_eq!(lit, 3..6);
        }
        // Rows merely touching either edge and measured overdraw do not count.
        assert_eq!(
            rail.visible(5..12, rect(100., 200.), |i| {
                Some(rect((i - 4) as f32 * 50., 50.))
            }),
            3..5
        );
    }

    #[test]
    fn a_streaming_answer_spanning_screens_keeps_its_offscreen_question_lit() {
        let rail = loaded(&[0, 4, 7]);
        for height in [1600., 3200., 6400.] {
            for top in [0., -850., 400. - height] {
                let lit = rail.visible(8..9, rect(0., 400.), |i| {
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
