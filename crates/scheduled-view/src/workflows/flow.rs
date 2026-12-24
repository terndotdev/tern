//! The open run's steps as a flow from left to right, as GitHub Actions draws
//! one: a card for each step, with lines for the ways between them. Where each
//! sits, `tern_scheduled::workflows::layout` says.
//!
//! All of it shows at once: a flow with no room at its full size is drawn
//! smaller, its text with it, and grows back with the page. What a card then
//! says too small to read, its tooltip and the step's own box say.

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::workflow::WorkflowRunDetail;
use tern_scheduled::workflows::layout::{self, Flow, Metrics, Node};
use tern_scheduled::workflows::steps::{self, StepState};
use tern_ui::zoom::zoomed;

use super::rows::Place;
use super::run::{VIEW_PADDING, WIDTH};
use super::steps::{INDENT, Shown, render_state};
use super::text::t;
use super::{WorkflowsPage, agents, marks};

/// A flow at its full size, with 16px text. Three columns fit in the width of
/// the run's lines.
const METRICS: Metrics = Metrics {
    step_width: 200.,
    step_height: 78.,
    column_gap: 40.,
    row_gap: 28.,
};

/// Around the flow in its box.
const PADDING: f32 = 18.;

/// The box's borders, which stay as wide as they are.
const BORDERS: Pixels = px(2.);

/// How round a line turns.
const TURN: f32 = 8.;

/// The step that an arrow, `key`, leads to in the flow of `detail` from the one
/// named `from`.
pub(super) fn beside(detail: &WorkflowRunDetail, from: &str, key: &str) -> Option<String> {
    let flow = Flow::new(detail, &METRICS);
    let at = flow.nodes.iter().position(|node| node.step.name == from)?;
    let to = match key {
        "left" => flow.left_of(at)?,
        "right" => flow.right_of(at)?,
        _ => return None,
    };
    Some(flow.nodes[to].step.name.to_owned())
}

/// How much of its `full` size a flow is drawn at for all of it to show in
/// `room`: at most all of it.
fn fit(full: gpui_kit::Size<Pixels>, room: gpui_kit::Size<Pixels>) -> f32 {
    // A page can be made too small for anything.
    let of = |room: Pixels, full: Pixels| room.max(px(1.)) / full;
    of(room.width, full.width)
        .min(of(room.height, full.height))
        .min(1.)
}

impl WorkflowsPage {
    /// The steps of `detail` as a flow, drawn after `before` parts of the run.
    pub(super) fn render_flow(
        &mut self,
        detail: &WorkflowRunDetail,
        shown: &Shown,
        before: usize,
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
            .draw(names, Place::In(before), picked.as_ref(), window, cx);
        let rem = window.rem_size();
        let zoom = self.zoom(&flow, rem);
        let at = |length: f32| rem * (length / 16. * zoom);
        let theme = cx.theme();
        div()
            .id("workflow-flow")
            .debug_selector(|| "workflow-flow".into())
            .role(Role::List)
            .aria_label(t(cx).steps)
            .w_full()
            .max_w((at(flow.width + 2. * PADDING) + BORDERS).max(px(WIDTH)))
            .mx_auto()
            .p(at(PADDING))
            .flex()
            .justify_center()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .child(zoomed(
                at(16.),
                div()
                    .relative()
                    .flex_none()
                    .w(at(flow.width))
                    .h(at(flow.height))
                    .child(lines(&flow, at(1.), cx))
                    .children(flow.nodes.iter().zip(focuses).map(|(node, focus)| {
                        self.render_card(node, shown, focus, cx)
                            .rounded(theme.radius_lg * zoom)
                            .absolute()
                            .left(at(node.x))
                            .top(at(node.y))
                            .w(at(METRICS.step_width))
                            .h(at(METRICS.step_height))
                    })),
            ))
            .into_any_element()
    }

    /// How much of its full size `flow` is drawn at, where one rem is `rem`.
    fn zoom(&self, flow: &Flow, rem: Pixels) -> f32 {
        let view = self.view.size;
        let full = |length: f32| rem * ((length + 2. * PADDING) / 16.);
        let around = VIEW_PADDING.map(|padding| rem * padding + BORDERS);
        fit(
            size(full(flow.width), full(flow.height)),
            size(view.width - around[0], view.height - around[1]),
        )
    }

    /// A step: its name and the thread it works in, then how far it is and
    /// since when, or how many it stands for, then what it is, on which attempt, and whether it takes
    /// another agent.
    fn render_card(
        &self,
        node: &Node,
        shown: &Shown,
        focus: FocusHandle,
        cx: &App,
    ) -> Stateful<Div> {
        let text = t(cx);
        let theme = cx.theme();
        let step = &node.step;
        let picked = shown.picked == Some(step.name);
        let border = match step.state {
            StepState::NeedsYou | StepState::Interrupted => theme.warning.opacity(0.6),
            StepState::Failed => theme.danger.opacity(0.6),
            _ if picked => theme.ring,
            _ => theme.border,
        };
        // As strong as the sidebar's picked row, whose own fill is a card's
        // white in light.
        let fill = match (picked, theme.is_dark()) {
            (false, _) => theme.popover,
            (true, false) => theme.popover.blend(theme.accent),
            (true, true) => theme.popover.blend(theme.sidebar_accent),
        };
        let attempts = step.taken.map_or(0, |taken| taken.attempts);
        let model = shown.model(step);
        let kind = model.unwrap_or_else(|| (text.step_kind)(step.kind).to_owned());
        // Its tooltip says why it takes no other agent, or that it does.
        let agent = agents::mark(shown.agent(step), shown);
        // The card may cut some of it, or be too small to read.
        let tooltip = SharedString::from(shown.said_of(step, cx).join("\n"));
        // Outside the border, which tells the picked step and its state.
        let ring = BoxShadow {
            color: theme.ring.opacity(0.6),
            offset: Point::default(),
            blur_radius: px(0.),
            spread_radius: px(2.),
            inset: false,
        };
        let muted = theme.muted_foreground;
        // The rows keep their heights when the borders, which never shrink,
        // take a part of the padding below: those of all cards stay in line.
        let line = || {
            h_flex()
                .flex_none()
                .h_4()
                .pl(rems(INDENT / 16.))
                .gap_2()
                .text_xs()
                .text_color(muted)
        };
        let card = v_flex().px_2p5().py_2().gap_0p5();
        self.step(card, step, shown, focus, cx)
            .border_1()
            .border_color(border)
            .bg(fill)
            .focus_visible(move |style| style.shadow(vec![ring]))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .child(
                h_flex()
                    .flex_none()
                    .h_6()
                    .gap_2()
                    .child(marks::step_icon(step.state, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_medium()
                            .text_color(match step.state {
                                StepState::NeverRan => muted,
                                _ => theme.foreground,
                            })
                            .child(shown.name(step, cx)),
                    )
                    .children(self.thread_button(step, cx)),
            )
            .child(
                line().child(render_state(step, cx).flex_1()).children(
                    shown
                        .elapsed(step)
                        .map(text.elapsed)
                        .or_else(|| shown.stands_for(step, cx))
                        .map(|beside| div().flex_none().child(beside)),
                ),
            )
            .child(
                line()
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

/// The ways between the steps: those the run went, over those it did not. Each
/// of the flow's own pixels is as large as `unit`.
fn lines(flow: &Flow, unit: Pixels, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let went = theme.muted_foreground;
    // Opaque, so that it is no stronger where two of them meet.
    let surface = theme.background.blend(theme.muted);
    let other = surface.blend(went.opacity(0.4));
    let mut lines: Vec<(bool, Vec<layout::Point>)> = flow
        .edges
        .iter()
        .map(|edge| (edge.taken, edge.points.clone()))
        .collect();
    lines.sort_by_key(|(taken, _)| *taken);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            for (taken, points) in &lines {
                let color = if *taken { went } else { other };
                paint_line(points, bounds.origin, unit, color, window);
            }
        },
    )
    .absolute()
    .size_full()
}

/// Paints a line through `points` from `origin`, round where it turns, with a
/// dot where it leaves a step and where it reaches one.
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
    line.line_to(at(last.x, last.y));
    if let Ok(line) = line.build() {
        window.paint_path(line, color);
    }
    for end in [first, last] {
        let dot = Bounds::centered_at(at(end.x, end.y), size(unit * 7., unit * 7.));
        window.paint_quad(fill(dot, color).corner_radii(unit * 3.5));
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{px, size};

    use super::fit;

    #[test]
    fn a_flow_is_as_large_as_all_of_it_can_be() {
        let fit =
            |width: f32, height: f32| fit(size(px(800.), px(200.)), size(px(width), px(height)));
        assert_eq!(fit(800., 200.), 1.);
        assert_eq!(fit(1600., 900.), 1.);
        assert_eq!(fit(400., 900.), 0.5);
        assert_eq!(fit(1600., 50.), 0.25);
        assert_eq!(fit(400., 50.), 0.25);
        // It is never gone or turned over.
        assert!(fit(-20., 900.) > 0.);
    }
}
