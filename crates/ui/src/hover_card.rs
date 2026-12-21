//! A card that opens beside a row the pointer rests on, as upstream's thread
//! hover card: its title, its lines, and sections under a divider.
//!
//! Ported from `ThreadHoverCard` in
//! `upstream/apps/web/src/components/ThreadHoverCard.tsx`, the glass tooltip
//! in `ui/tooltip.tsx` that draws it, and the timing of the shared tooltip
//! in `ui/shared-tooltip.tsx`. One card shows at a time in each window, and
//! a row builds its card only while it shows.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::{ActiveTheme as _, Icon, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

#[cfg(test)]
mod tests;

/// How long the pointer rests on a row before its card opens.
const OPEN_DELAY: Duration = Duration::from_millis(600);
/// Right after a card closed, the next one opens at once.
const REOPEN_WINDOW: Duration = Duration::from_millis(400);
/// Time to travel from the row into its card before it closes.
const CLOSE_GRACE: Duration = Duration::from_millis(100);
/// The card's widest, `max-w-80`.
const MAX_WIDTH: f32 = 320.;
/// The room between the row and its card, upstream's `sideOffset`.
const SIDE_OFFSET: f32 = 4.;

/// Which row's card shows, and the timer that opens or closes one.
#[derive(Default)]
struct HoverState {
    open: Option<ElementId>,
    /// The row the pointer is on.
    over_row: Option<ElementId>,
    /// Whether the pointer is on the open card.
    over_card: bool,
    closed_at: Option<Instant>,
    timer: Option<Task<()>>,
    /// Where the open card's row is in the window, for a card that opens
    /// under it ([`Side::BelowStart`], [`Side::BelowEnd`]). The row records
    /// it as it draws.
    row_bounds: Option<(ElementId, Bounds<Pixels>)>,
}

/// Where a row's card opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// To the right of the row, their tops aligned.
    Right,
    /// To the left of the row, their tops aligned, for a row at the
    /// window's right edge.
    Left,
    /// Under the row, their left edges aligned, or over it when the window
    /// has no room below. It never covers the row.
    BelowStart,
    /// Under the row, their right edges aligned, or over it when the window
    /// has no room below. It never covers the row.
    BelowEnd,
}

#[derive(Default)]
struct HoverStates(HashMap<WindowId, HoverState>);

impl Global for HoverStates {}

fn hover_states(cx: &mut App) -> &mut HashMap<WindowId, HoverState> {
    if !cx.has_global::<HoverStates>() {
        cx.on_window_closed(|cx, id| {
            cx.global_mut::<HoverStates>().0.remove(&id);
        })
        .detach();
    }
    &mut cx.default_global::<HoverStates>().0
}

fn hover_state<'a>(window: &Window, cx: &'a mut App) -> &'a mut HoverState {
    hover_states(cx)
        .entry(window.window_handle().window_id())
        .or_default()
}

/// Dismisses hover cards and calls `on_exit` when the pointer leaves the
/// window. Add once at the window root.
pub fn window_exit_listener(
    on_exit: impl Fn(&MouseExitEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, (), window, _| {
            window.on_mouse_event(move |event: &MouseExitEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    dismiss_window(window, cx);
                    on_exit(event, window, cx);
                }
            });
        },
    )
    .absolute()
    .size_full()
}

/// Clears a window's hover state when the pointer leaves or the window deactivates.
pub fn dismiss_window(window: &mut Window, cx: &mut App) {
    if cx.has_global::<HoverStates>()
        && hover_states(cx)
            .remove(&window.window_handle().window_id())
            .is_some_and(|state| state.open.is_some())
    {
        window.refresh();
    }
}

/// Closes the card that shows, as a press or a scroll does.
fn dismiss(window: &mut Window, cx: &mut App) {
    let state = hover_state(window, cx);
    state.timer = None;
    if state.open.take().is_some() {
        window.refresh();
    }
}

fn show(id: ElementId, window: &mut Window, cx: &mut App) {
    let state = hover_state(window, cx);
    state.timer = None;
    state.open = Some(id);
    state.over_card = false;
    // Where the row was when its card last showed may be stale.
    state.row_bounds = None;
    window.refresh();
}

fn close(window: &mut Window, cx: &mut App) {
    let state = hover_state(window, cx);
    state.timer = None;
    if state.open.take().is_some() {
        state.closed_at = Some(Instant::now());
        window.refresh();
    }
}

/// Runs `then` after `delay`, unless another timer replaces this one.
fn after(
    delay: Duration,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let timer = window.spawn(cx, async move |cx| {
        cx.background_executor().timer(delay).await;
        let _ = cx.update(|window, cx| then(window, cx));
    });
    hover_state(window, cx).timer = Some(timer);
}

fn enter_row(id: &ElementId, on_rest: Option<&OnRest>, window: &mut Window, cx: &mut App) {
    let state = hover_state(window, cx);
    if state.over_row.as_ref() == Some(id) {
        return;
    }
    state.over_row = Some(id.clone());

    if let Some(on_rest) = on_rest {
        on_rest(window, cx);
    }
    let state = hover_state(window, cx);
    if state.open.as_ref() == Some(id) {
        state.timer = None;
        return;
    }
    // Moving from one card's row to the next, or right after a card
    // closed, opens the next at once.
    let recent = state
        .closed_at
        .is_some_and(|at| at.elapsed() < REOPEN_WINDOW);
    if state.open.is_some() || recent {
        show(id.clone(), window, cx);
        return;
    }
    let id = id.clone();
    after(OPEN_DELAY, window, cx, move |window, cx| {
        if hover_state(window, cx).over_row.as_ref() == Some(&id) {
            show(id, window, cx);
        }
    });
}

fn leave_row(id: &ElementId, window: &mut Window, cx: &mut App) {
    let Some(state) = hover_states(cx).get_mut(&window.window_handle().window_id()) else {
        return;
    };
    if state.over_row.as_ref() == Some(id) {
        state.over_row = None;
        if state.open.is_none() {
            // This row was still waiting to open.
            state.timer = None;
        }
    }
    if state.open.as_ref() == Some(id) {
        close_unless_over(window, cx);
    }
}

fn hover_card(id: &ElementId, hovered: bool, window: &mut Window, cx: &mut App) {
    let Some(state) = hover_states(cx).get_mut(&window.window_handle().window_id()) else {
        return;
    };
    if state.open.as_ref() != Some(id) {
        return;
    }
    state.over_card = hovered;
    if hovered {
        state.timer = None;
    } else {
        close_unless_over(window, cx);
    }
}

/// Closes the card after the grace, unless the pointer is back on its row or
/// on the card by then.
fn close_unless_over(window: &mut Window, cx: &mut App) {
    after(CLOSE_GRACE, window, cx, |window, cx| {
        let state = hover_state(window, cx);
        let on_row = state.over_row.is_some() && state.over_row == state.open;
        if !on_row && !state.over_card {
            close(window, cx);
        }
    });
}

/// What a row does as soon as the pointer comes to rest on it, before its
/// card opens, such as asking for what the card will show.
pub type OnRest = Rc<dyn Fn(&mut Window, &mut App)>;

/// Gives `row`, whose id is `id`, a card that opens beside it, to its
/// right, once the pointer rests on it. `card` builds the card, only while
/// it shows. A press or a scroll closes it.
pub fn hover_card_on(
    row: Stateful<Div>,
    id: impl Into<ElementId>,
    on_rest: Option<OnRest>,
    card: impl FnOnce(&App) -> Option<AnyElement>,
    cx: &App,
) -> Stateful<Div> {
    hover_card_on_side(row, id.into(), on_rest, card, Side::Right, cx)
}

/// Gives a row at the right edge of the window room for its card on the left.
pub fn hover_card_on_left(
    row: Stateful<Div>,
    id: impl Into<ElementId>,
    card: impl FnOnce(&App) -> Option<AnyElement>,
    cx: &App,
) -> Stateful<Div> {
    hover_card_on_side(row, id.into(), None, card, Side::Left, cx)
}

/// Gives `row` a card that opens on `side` of it, as [`hover_card_on`]
/// does to its right.
pub fn hover_card_on_side(
    row: Stateful<Div>,
    id: ElementId,
    on_rest: Option<OnRest>,
    card: impl FnOnce(&App) -> Option<AnyElement>,
    side: Side,
    cx: &App,
) -> Stateful<Div> {
    let card = cx
        .try_global::<HoverStates>()
        .is_some_and(|states| {
            states
                .0
                .values()
                .any(|state| state.open.as_ref() == Some(&id))
        })
        .then(|| card(cx))
        .flatten();
    let move_id = id.clone();
    let leave_id = id.clone();
    row.on_mouse_move(move |event, window, cx| {
        // A redraw can report hover at the last pointer position after it
        // leaves the window. Start an open only on actual pointer movement.
        if window.is_window_active() && event.pressed_button.is_none() && !cx.has_active_drag() {
            enter_row(&move_id, on_rest.as_ref(), window, cx);
        }
    })
    .on_hover(move |hovered, window, cx| {
        if !*hovered {
            leave_row(&leave_id, window, cx);
        }
    })
    .on_mouse_down(MouseButton::Left, |_, window, cx| dismiss(window, cx))
    .on_mouse_down(MouseButton::Right, |_, window, cx| dismiss(window, cx))
    .on_scroll(|_, window, cx| dismiss(window, cx))
    .when(matches!(side, Side::BelowStart | Side::BelowEnd), |row| {
        row.child(row_bounds_recorder(id.clone()))
    })
    .children(card.map(|card| WindowCard { id, side, card }))
}

/// Records where the row whose card is open sits in the window, for a card
/// that opens under it, and draws again once it moved, so the card follows.
fn row_bounds_recorder(id: ElementId) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let state = hover_state(window, cx);
            if state.open.as_ref() != Some(&id) {
                return;
            }
            let known = state
                .row_bounds
                .as_ref()
                .is_some_and(|(row, at)| *row == id && *at == bounds);
            if !known {
                state.row_bounds = Some((id, bounds));
                // A refresh while the window draws is dropped, so it waits
                // for the next turn.
                window
                    .spawn(cx, async move |cx| {
                        let _ = cx.update(|window, _| window.refresh());
                    })
                    .detach();
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Rows are built with the app context, and can share IDs across windows.
/// Check the drawing window before attaching the card.
#[derive(IntoElement)]
struct WindowCard {
    id: ElementId,
    side: Side,
    card: AnyElement,
}

impl RenderOnce for WindowCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, side, card } = self;
        let Some(state) = cx
            .try_global::<HoverStates>()
            .and_then(|states| states.0.get(&window.window_handle().window_id()))
            .filter(|state| state.open.as_ref() == Some(&id))
        else {
            return Empty.into_any_element();
        };
        let row_bounds = state
            .row_bounds
            .as_ref()
            .filter(|(row, _)| *row == id)
            .map(|(_, bounds)| *bounds);
        let placed = match side {
            Side::Right => anchored()
                .anchor(Anchor::TopLeft)
                .offset(point(px(SIDE_OFFSET), px(0.))),
            Side::Left => anchored()
                .anchor(Anchor::TopRight)
                .offset(point(px(-SIDE_OFFSET), px(0.))),
            // Until the row has drawn once, it is not known where it is.
            Side::BelowStart | Side::BelowEnd => {
                let Some(row_bounds) = row_bounds else {
                    return Empty.into_any_element();
                };
                let (corner, anchor) = if side == Side::BelowStart {
                    (Anchor::BottomLeft, Anchor::TopLeft)
                } else {
                    (Anchor::BottomRight, Anchor::TopRight)
                };
                // Attached, it moves over the row when the window has no
                // room below.
                anchored()
                    .attach(row_bounds, corner)
                    .anchor(anchor)
                    .offset(point(px(0.), px(SIDE_OFFSET)))
            }
        };
        let edge = match side {
            Side::Left => div().left_0(),
            _ => div().right_0(),
        };
        let hover_id = id.clone();
        // Drawn over the rest of the window and outside the list's clip.
        edge.absolute()
            .top_0()
            .child(
                deferred(
                    placed.snap_to_window_with_margin(px(8.)).child(
                        div()
                            .id(ElementId::NamedChild(Arc::new(id), "hover-card".into()))
                            .occlude()
                            .on_hover(move |hovered, window, cx| {
                                hover_card(&hover_id, *hovered, window, cx);
                            })
                            .child(card),
                    ),
                )
                .with_priority(1),
            )
            .into_any_element()
    }
}

/// A card's content: its title, its lines, and the sections under them.
/// The title wraps onto as many lines as it needs, so the card shows what
/// its row cuts short; upstream's cuts it.
#[derive(IntoElement)]
pub struct HoverCard {
    title: SharedString,
    lines: Vec<AnyElement>,
    sections: Vec<AnyElement>,
}

impl HoverCard {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            lines: Vec::new(),
            sections: Vec::new(),
        }
    }

    /// Adds a line under the title.
    pub fn line(mut self, line: impl IntoElement) -> Self {
        self.lines.push(line.into_any_element());
        self
    }

    /// Adds a section under a divider, below the lines.
    pub fn section(mut self, section: impl IntoElement) -> Self {
        self.sections.push(section.into_any_element());
        self
    }
}

impl RenderOnce for HoverCard {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let shadow = |y: f32, blur: f32, spread: f32| BoxShadow {
            color: crate::theme::hover_card_shadow(),
            offset: point(px(0.), px(y)),
            blur_radius: px(blur),
            spread_radius: px(spread),
            inset: false,
        };
        // The popup's `px-2 py-1` around the card's `px-1 py-2`.
        v_flex()
            .max_w(px(MAX_WIDTH))
            .px(px(12.))
            .py(px(12.))
            .gap_2()
            .rounded(px(crate::look::RADIUS_MD))
            .border_1()
            .border_color(theme.foreground.opacity(0.1))
            .bg(theme.popover)
            .shadow(vec![shadow(20., 25., -5.), shadow(8., 10., -6.)])
            .text_xs()
            .line_height(relative(1.375))
            .text_color(theme.popover_foreground)
            .child(
                div()
                    .min_w_0()
                    .line_height(relative(1.25))
                    .font_semibold()
                    .text_color(theme.foreground)
                    .child(self.title),
            )
            .when(!self.lines.is_empty(), |this| {
                this.child(
                    v_flex()
                        .min_w_0()
                        .gap(px(6.))
                        .pl(px(2.))
                        .text_color(theme.muted_foreground)
                        .children(self.lines),
                )
            })
            .children(self.sections.into_iter().map(|section| {
                div()
                    .min_w_0()
                    .pt_2()
                    .pl(px(2.))
                    .border_t_1()
                    .border_color(theme.border.opacity(0.6))
                    .text_color(theme.muted_foreground)
                    .child(section)
            }))
    }
}

/// A line of a card: a 12px icon and its words, which truncate.
pub fn line(icon: Icon, text: impl Into<SharedString>, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .min_w_0()
        .gap_2()
        .child(icon.size_3().flex_none())
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(theme.foreground.opacity(0.75))
                .child(text.into()),
        )
}

/// A warning line: its icon and words in `color`, the words wrapping.
pub fn note(icon: Icon, text: impl Into<SharedString>, color: Hsla) -> Div {
    h_flex()
        .min_w_0()
        .items_start()
        .gap_2()
        .text_color(color)
        .child(icon.size_3().flex_none().mt(px(2.)).text_color(color))
        .child(div().min_w_0().flex_1().child(text.into()))
}
