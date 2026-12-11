//! A card that opens beside a row the pointer rests on, as upstream's thread
//! hover card: its title, its lines, and sections under a divider.
//!
//! Ported from `ThreadHoverCard` in
//! `upstream/apps/web/src/components/ThreadHoverCard.tsx`, the glass tooltip
//! in `ui/tooltip.tsx` that draws it, and the timing of the shared tooltip
//! in `ui/shared-tooltip.tsx`. One card shows at a time, as upstream's shared
//! tooltip does, and a row builds its card only while it shows.

use std::time::{Duration, Instant};

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{ActiveTheme as _, Icon, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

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
}

impl Global for HoverState {}

fn hover_state(cx: &mut App) -> &mut HoverState {
    cx.default_global::<HoverState>()
}

/// Whether the card of the row `id` shows.
pub fn is_open(id: &ElementId, cx: &App) -> bool {
    cx.try_global::<HoverState>()
        .is_some_and(|state| state.open.as_ref() == Some(id))
}

/// Closes the card that shows, as a press or a scroll does.
pub fn dismiss(window: &mut Window, cx: &mut App) {
    let state = hover_state(cx);
    state.timer = None;
    if state.open.take().is_some() {
        window.refresh();
    }
}

fn show(id: ElementId, window: &mut Window, cx: &mut App) {
    let state = hover_state(cx);
    state.timer = None;
    state.open = Some(id);
    state.over_card = false;
    window.refresh();
}

fn close(window: &mut Window, cx: &mut App) {
    let state = hover_state(cx);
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
    hover_state(cx).timer = Some(timer);
}

fn hover_row(id: &ElementId, hovered: bool, window: &mut Window, cx: &mut App) {
    let state = hover_state(cx);
    if hovered {
        state.over_row = Some(id.clone());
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
            if hover_state(cx).over_row.as_ref() == Some(&id) {
                show(id, window, cx);
            }
        });
        return;
    }
    if state.over_row.as_ref() == Some(id) {
        state.over_row = None;
    }
    if state.open.as_ref() != Some(id) {
        // It left before its card opened.
        if state.open.is_none() {
            state.timer = None;
        }
        return;
    }
    close_unless_over(window, cx);
}

fn hover_card(hovered: bool, window: &mut Window, cx: &mut App) {
    let state = hover_state(cx);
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
        let state = hover_state(cx);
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
    hover_card_on_side(row, id.into(), on_rest, card, false, cx)
}

/// Gives a row at the right edge of the window room for its card on the left.
pub fn hover_card_on_left(
    row: Stateful<Div>,
    id: impl Into<ElementId>,
    card: impl FnOnce(&App) -> Option<AnyElement>,
    cx: &App,
) -> Stateful<Div> {
    hover_card_on_side(row, id.into(), None, card, true, cx)
}

fn hover_card_on_side(
    row: Stateful<Div>,
    id: ElementId,
    on_rest: Option<OnRest>,
    card: impl FnOnce(&App) -> Option<AnyElement>,
    left: bool,
    cx: &App,
) -> Stateful<Div> {
    let card = is_open(&id, cx).then(|| card(cx)).flatten();
    let hover_id = id.clone();
    row.on_hover(move |hovered, window, cx| {
        if *hovered && let Some(on_rest) = &on_rest {
            on_rest(window, cx);
        }
        hover_row(&hover_id, *hovered, window, cx)
    })
    .on_mouse_down(MouseButton::Left, |_, window, cx| dismiss(window, cx))
    .on_mouse_down(MouseButton::Right, |_, window, cx| dismiss(window, cx))
    .on_scroll(|_, window, cx| dismiss(window, cx))
    .children(card.map(|card| {
        let (edge, anchor, offset) = if left {
            (div().left_0(), Anchor::TopRight, -SIDE_OFFSET)
        } else {
            (div().right_0(), Anchor::TopLeft, SIDE_OFFSET)
        };
        // Drawn over the rest of the window and outside the list's clip.
        edge.absolute().top_0().child(
            deferred(
                anchored()
                    .anchor(anchor)
                    .offset(point(px(offset), px(0.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id(ElementId::NamedChild(Arc::new(id), "hover-card".into()))
                            .occlude()
                            .on_hover(|hovered, window, cx| hover_card(*hovered, window, cx))
                            .child(card),
                    ),
            )
            .with_priority(1),
        )
    }))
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
