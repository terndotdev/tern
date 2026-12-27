//! The steps of the open run, or of a workflow in the library, as a flow from
//! left to right, as GitHub Actions draws one: a card for each step, with lines
//! for the ways between them. The threads of an open coordinator are drawn the
//! same way ([`super::coordination`]). Where each sits,
//! `tern_scheduled::workflows::layout` says.
//!
//! It has all the room that the inspector beside it leaves
//! ([`super::inspector`]). The cards are large enough to read, however long the
//! flow is. One that is too large for the room is moved around in it and zoomed
//! ([`FlowView`]), with a map of where that is ([`map`]).

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::workflow::{WorkflowRunDetail, WorkflowThread};
use tern_scheduled::workflows::layout::{self, Flow, Metrics, Node};
use tern_scheduled::workflows::steps::{self, Step, StepState};
use tern_scheduled::workflows::viewport::{Extent, Room, Viewport, Zoom};
use tern_ui::zoom::zoomed;

use super::menus::{self, Press};
use super::rows::{Place, Rows};
use super::steps::{INDENT, Shown, render_state};
use super::stops::Stops;
use super::text::t;
use super::{WorkflowsPage, agents, marks, names};

pub(super) use view::{FlowView, PressBeside};

use map::Drawn;

mod map;
mod view;

/// A flow at its full size, with 16px text.
pub(super) const METRICS: Metrics = Metrics {
    step_width: 200.,
    step_height: 86.,
    column_gap: 40.,
    row_gap: 28.,
};

/// Around the flow in its room.
const PADDING: f32 = 18.;

/// How much of what is beside a step comes into the frame with it: the line to
/// the next one and the start of that.
const AROUND: f32 = 64.;

/// How round a line turns.
const TURN: f32 = 8.;

/// How long the head of a line is, and how far it goes to either side.
const HEAD: [f32; 2] = [7., 4.];

/// The step that an arrow, `key`, leads to in `flow` from the one that goes by
/// `from`, which `id` tells of each.
pub(super) fn beside<S>(
    flow: &Flow<S>,
    id: impl Fn(&S) -> &str,
    from: &str,
    key: &str,
) -> Option<String> {
    let at = flow.nodes.iter().position(|node| id(&node.step) == from)?;
    let to = match key {
        "left" => flow.left_of(at)?,
        "right" => flow.right_of(at)?,
        _ => return None,
    };
    Some(id(&flow.nodes[to].step).to_owned())
}

/// What a flow is drawn from besides itself and its cards.
pub(super) struct Around<'a> {
    /// What its list of steps goes by.
    pub(super) label: &'static str,
    /// The room it has, all of which it takes.
    pub(super) room: gpui_kit::Size<Pixels>,
    /// Its steps under the keyboard, in the flow's order.
    pub(super) steps: &'a Rows<String>,
    pub(super) view: &'a Rc<FlowView>,
    pub(super) stops: &'a Stops,
    /// The step the user picked, whose lines stand out.
    pub(super) picked: Option<usize>,
    /// The step that is in the frame when the flow opens, else the first.
    pub(super) opens_at: Option<usize>,
    /// What tells the state of each on the map, as on its card.
    pub(super) colors: Vec<Hsla>,
    pub(super) press_beside: PressBeside,
}

/// The surface that a flow is on, all of the `room` for it. It stays while the
/// flow is on its way.
pub(super) fn surface(room: gpui_kit::Size<Pixels>, cx: &App) -> Div {
    v_flex()
        .flex_none()
        .w(room.width)
        .h(room.height)
        .overflow_hidden()
        .bg(cx.theme().muted)
}

/// `flow` in the room there is `around` it, with one of `cards` for each of its
/// steps.
pub(super) fn render<S>(
    flow: &Flow<S>,
    cards: impl IntoIterator<Item = Stateful<Div>>,
    around: Around,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let (rem, view) = (window.rem_size(), around.view);
    let (viewport, map) = viewport(flow, around.room, rem);
    let viewport = viewport.zoomed(view.zoom());
    view.draw(viewport);
    // Each says once what it is asked for.
    let opens_at = view.opens().then(|| around.opens_at.unwrap_or(0));
    let picked = view.picks(around.picked);
    let came_to = view.came_to(around.steps.focused(window), window);
    let shows = came_to.or(picked).or(opens_at);
    if let Some(node) = shows.and_then(|index| flow.nodes.get(index)) {
        let corner = layout::Point {
            x: length(node.x + PADDING, rem),
            y: length(node.y + PADDING, rem),
        };
        let step = Extent {
            width: length(flow.metrics.step_width, rem),
            height: length(flow.metrics.step_height, rem),
        };
        view.reveal(corner, step, length(AROUND, rem));
    }

    let at = |full: f32| px(length(full, rem) * viewport.scale());
    let (origin, content) = (viewport.origin(), viewport.content());
    let theme = cx.theme();
    let steps = div()
        .id("workflow-flow-list")
        .role(Role::List)
        .aria_label(around.label)
        .absolute()
        .left(px(origin.x) + at(PADDING))
        .top(px(origin.y) + at(PADDING))
        .w(at(flow.width))
        .h(at(flow.height))
        .child(lines(flow, at(1.), around.picked, cx))
        .children(flow.nodes.iter().zip(cards).map(|(node, card)| {
            card.rounded(theme.radius_lg * viewport.scale())
                .absolute()
                .left(at(node.x))
                .top(at(node.y))
                .w(at(flow.metrics.step_width))
                .h(at(flow.metrics.step_height))
        }));
    // On the map, the picked step is told by its color alone.
    let mut colors = around.colors;
    for (index, color) in colors.iter_mut().enumerate() {
        *color = match around.picked == Some(index) {
            true => theme.foreground,
            false => color.opacity(0.7),
        };
    }
    let map = map.and_then(|map| map.render(view, &viewport, colors, cx));
    let content = div()
        .relative()
        .w(px(content.width))
        .h(px(content.height))
        .child(zoomed(at(16.), steps));
    surface(around.room, cx)
        .debug_selector(|| "workflow-flow".into())
        .child(view.frame(&viewport, content, map, around.press_beside))
        .children(view.controls(&viewport, around.stops, cx))
        .into_any_element()
}

/// As many pixels as `full` of a flow's own are at its full size, where one rem
/// is `rem`.
fn length(full: f32, rem: Pixels) -> f32 {
    f32::from(rem) * full / 16.
}

/// `flow` as it opens in the `room` for it, and its map where that has room for
/// one.
fn viewport<S>(
    flow: &Flow<S>,
    room: gpui_kit::Size<Pixels>,
    rem: Pixels,
) -> (Viewport, Option<Drawn>) {
    let padded = |across: f32| length(across + 2. * PADDING, rem);
    let most = Extent {
        width: room.width.into(),
        height: room.height.into(),
    };
    let full = Extent {
        width: padded(flow.width),
        height: padded(flow.height),
    };
    let map = Drawn::new(flow, full, most, rem);
    let room = Room {
        most,
        step: padded(flow.metrics.step_height),
        controls: view::CONTROLS,
        map: map.as_ref().map_or_else(Extent::default, Drawn::takes),
    };
    (Viewport::new(full, room, Zoom::Opening), map)
}

/// The base of a step's card.
pub(super) fn card() -> Div {
    v_flex().px_2p5().py_2p5().gap_1()
}

/// `card` with the look all cards share: `border` is what the step's state asks
/// for, or else says whether it is picked.
pub(super) fn frame(
    card: Stateful<Div>,
    picked: bool,
    border: Option<Hsla>,
    tooltip: SharedString,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let border = border.unwrap_or(match picked {
        true => theme.ring,
        false => theme.border,
    });
    // As strong as the sidebar's picked row, whose own fill is a card's white in
    // light.
    let fill = match (picked, theme.is_dark()) {
        (false, _) => theme.popover,
        (true, false) => theme.popover.blend(theme.accent),
        (true, true) => theme.popover.blend(theme.sidebar_accent),
    };
    // Outside the border, which tells the picked step and its state.
    let ring = BoxShadow {
        color: theme.ring.opacity(0.6),
        offset: Point::default(),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: false,
    };
    // The flow under it takes what is pressed beside the cards.
    card.on_click(|_, _, cx| cx.stop_propagation())
        .border_1()
        .border_color(border)
        .bg(fill)
        .focus_visible(move |style| style.shadow(vec![ring]))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
}

/// The first line of a card: an icon and the step's name in `color`.
pub(super) fn headline(icon: AnyElement, name: String, color: Hsla) -> Div {
    h_flex().flex_none().h_6().gap_2().child(icon).child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_sm()
            .font_medium()
            .text_color(color)
            .child(name),
    )
}

/// A further line of a card. The rows keep their heights when the borders,
/// which never shrink, take a part of the padding below: those of all cards
/// stay in line.
pub(super) fn line(cx: &App) -> Div {
    h_flex()
        .flex_none()
        .h_4()
        .pl(rems(INDENT / 16.))
        .gap_2()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
}

/// The step whose card the right button was pressed on, with its thread, for the
/// menu that opens then.
type Pressed = Rc<RefCell<Option<(String, WorkflowThread)>>>;

impl WorkflowsPage {
    /// The steps of `detail` as a flow in the `room` for it.
    pub(super) fn render_flow(
        &mut self,
        detail: &WorkflowRunDetail,
        shown: &Shown,
        room: gpui_kit::Size<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let flow = Flow::new(detail, &METRICS);
        // Workers take the place of the step that stood for them, and one of
        // them its focus.
        if let Some(focused) = self.steps.focused_key(window)
            && let Some(worker) = steps::in_place_of(detail, focused)
        {
            self.steps.rename(&focused.clone(), worker.name.to_owned());
        }
        let names = flow.nodes.iter();
        let names = names.map(|node| node.step.name.to_owned()).collect();
        let picked = shown.picked.map(str::to_owned);
        let focuses = self
            .steps
            .draw(names, Place::Flow, picked.as_ref(), window, cx);
        let pressed = Pressed::default();
        let cards = flow.nodes.iter().zip(focuses);
        let cards: Vec<_> = cards
            .map(|(node, focus)| {
                let card = self.render_card(node, shown, focus, cx);
                let thread = node.step.taken.and_then(|taken| taken.thread.clone());
                card.when_some(thread, |card, thread| {
                    let on = (node.step.name.to_owned(), thread);
                    let pressed = pressed.clone();
                    card.on_mouse_down(MouseButton::Right, move |_, _, _| {
                        *pressed.borrow_mut() = Some(on.clone());
                    })
                })
            })
            .collect();
        let named = |name: &str| flow.nodes.iter().position(|node| node.step.name == name);
        let picked = shown.picked.and_then(named);
        let current = || detail.run.current_steps.iter().find_map(|step| named(step));
        let states = flow.nodes.iter().map(|node| node.step.state);
        let colors = states.map(|state| marks::step_color(state, cx)).collect();
        let around = Around {
            label: t(cx).steps,
            room,
            steps: &self.steps,
            view: &self.flow,
            stops: &self.fixed,
            picked,
            opens_at: picked.or_else(current),
            colors,
            press_beside: Box::new(cx.listener(|page, _, _, cx| page.press_step(None, cx))),
        };
        let drawn = render(&flow, cards, around, window, cx);
        self.with_menu(drawn, pressed, shown, cx)
    }

    /// `flow` with the menu of the step that is `pressed`. It is not on the cards,
    /// which are zoomed: a menu of theirs would be too.
    fn with_menu(
        &self,
        flow: AnyElement,
        pressed: Pressed,
        shown: &Shown,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (app, page) = (self.app.clone(), cx.weak_entity());
        let workflow = shown.run.workflow.clone();
        // The menu goes with the run it was opened on.
        let id = format!("workflow-flow-{}", shown.run.run_id);
        let flow = div().id(SharedString::from(id)).child(flow);
        let flow = flow.context_menu(move |menu, window, cx| {
            // A press beside the cards, or on a step without a thread, has none.
            let Some((step, thread)) = pressed.take() else {
                return menu;
            };
            let name = names(&workflow, cx).step(&step).into_owned();
            let open: Press = {
                let (app, thread) = (app.clone(), thread.clone());
                Rc::new(move |_, window, cx| app.open_thread(thread.clone(), window, cx))
            };
            let page = page.clone();
            let show: Press = Rc::new(move |_, _, cx| {
                // The page can have gone.
                let _ = page.update(cx, |page, cx| page.show_step(step.clone(), cx));
            });
            menus::of_thread(menu, &app, &thread, &name, &[open, show], window, cx)
        });
        flow.into_any_element()
    }

    /// A step: its name and the thread it works in, then how far it is and
    /// since when, or how many it stands for, then what it is, on which attempt, and whether it takes
    /// another agent.
    fn render_card(
        &self,
        node: &Node<Step>,
        shown: &Shown,
        focus: FocusHandle,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let text = t(cx);
        let theme = cx.theme();
        let step = &node.step;
        let border = match step.state {
            StepState::NeedsYou | StepState::Interrupted => Some(theme.warning.opacity(0.6)),
            StepState::Failed => Some(theme.danger.opacity(0.6)),
            _ => None,
        };
        let name = match step.state {
            StepState::NeverRan => theme.muted_foreground,
            _ => theme.foreground,
        };
        let attempts = step.taken.map_or(0, |taken| taken.attempts);
        let model = shown.model(step);
        let kind = model.unwrap_or_else(|| (text.step_kind)(step.kind).to_owned());
        // Its tooltip says why it takes no other agent, or that it does.
        let agent = agents::mark(shown.agent(step), shown);
        // The card may cut some of it, or be too small to read.
        let tooltip = SharedString::from(shown.said_of(step, cx).join("\n"));
        let picked = shown.picked == Some(step.name);
        let card = self.step(card(), step, shown, focus, cx);
        frame(card, picked, border, tooltip, cx)
            .child(
                headline(marks::step_icon(step.state, cx), shown.name(step, cx), name)
                    .children(self.thread_button(step, cx)),
            )
            .child(
                line(cx).child(render_state(step, cx).flex_1()).children(
                    shown
                        .elapsed(step)
                        .map(text.elapsed)
                        .or_else(|| shown.stands_for(step, cx))
                        .map(|beside| div().flex_none().child(beside)),
                ),
            )
            .child(
                line(cx)
                    .gap_1p5()
                    .child(Icon::new(marks::kind_icon(step.kind)).size_3().flex_none())
                    .child(div().flex_1().min_w_0().truncate().child(kind))
                    .children(
                        (attempts > 1).then(|| div().flex_none().child((text.attempt)(attempts))),
                    )
                    .children(agent),
            )
    }
}

/// The ways between the steps: those the run went, over those it did not, and
/// those to and from the `picked` one over either. Each of the flow's own
/// pixels is as large as `unit`.
fn lines<S>(
    flow: &Flow<S>,
    unit: Pixels,
    picked: Option<usize>,
    cx: &App,
) -> impl IntoElement + use<S> {
    let theme = cx.theme();
    let went = theme.muted_foreground;
    // Opaque, so that it is no stronger where two of them meet.
    let surface = theme.background.blend(theme.muted);
    let other = surface.blend(went.opacity(0.6));
    let mut lines: Vec<(bool, bool, Vec<layout::Point>)> = flow
        .edges
        .iter()
        .map(|edge| {
            let of_picked = picked == Some(edge.from) || picked == Some(edge.to);
            (of_picked, edge.taken, edge.points.clone())
        })
        .collect();
    lines.sort_by_key(|(of_picked, taken, _)| (*of_picked, *taken));
    let stands_out = theme.foreground;
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            for (of_picked, taken, points) in &lines {
                let color = match (of_picked, taken) {
                    (true, _) => stands_out,
                    (false, true) => went,
                    (false, false) => other,
                };
                paint_line(points, bounds.origin, unit, color, window);
            }
        },
    )
    .absolute()
    .size_full()
}

/// Paints a line through `points` from `origin`, round where it turns, with a
/// dot where it leaves a step and a head where it reaches one.
fn paint_line(
    points: &[layout::Point],
    origin: Point<Pixels>,
    unit: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    let at = |x: f32, y: f32| origin + point(unit * x, unit * y);
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return;
    };
    let [length, side] = HEAD;
    let mut line = PathBuilder::stroke((unit * 1.5).max(px(0.5)));
    line.move_to(at(first.x, first.y));
    for turn in points.windows(3) {
        let [before, corner, after] = turn else {
            continue;
        };
        let beside = |other: &layout::Point| {
            let (x, y) = (other.x - corner.x, other.y - corner.y);
            // One of them is zero. Half the way is left to the next turn.
            let share = (TURN / (x.abs() + y.abs())).min(0.5);
            at(corner.x + x * share, corner.y + y * share)
        };
        line.line_to(beside(before));
        line.curve_to(beside(after), at(corner.x, corner.y));
    }
    line.line_to(at(last.x - length, last.y));
    let mut head = PathBuilder::fill();
    head.move_to(at(last.x, last.y));
    head.line_to(at(last.x - length, last.y - side));
    head.line_to(at(last.x - length, last.y + side));
    head.close();
    for path in [line, head] {
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
    let dot = Bounds::centered_at(at(first.x, first.y), size(unit * 7., unit * 7.));
    window.paint_quad(fill(dot, color).corner_radii(unit * 3.5));
}
