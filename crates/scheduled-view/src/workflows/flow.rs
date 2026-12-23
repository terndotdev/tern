//! The open run's steps as a flow from left to right, as GitHub Actions draws
//! one: a card for each step, with lines for the ways between them. Where each
//! sits, `tern_scheduled::workflows::layout` says.
//!
//! A flow wider than the page scrolls sideways in its box. It opens at the
//! step the run is at, and stays where the user scrolled it while the run goes
//! on.

use std::ops::Range;

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::workflow::WorkflowRunDetail;
use tern_scheduled::workflows::layout::{self, Flow, Metrics, Node};
use tern_scheduled::workflows::steps::StepState;

use super::run::WIDTH;
use super::steps::{INDENT, Shown, render_state};
use super::text::t;
use super::{LIST_WIDTH, NARROW, WorkflowsPage, marks};

/// The least room for the run that its flow shows in: as much as the run has
/// beside the list. With less, its steps are a list.
const ROOM: f32 = NARROW - LIST_WIDTH;

/// Three columns fit in the width of the run's lines.
const METRICS: Metrics = Metrics {
    step_width: 200.,
    step_height: 78.,
    column_gap: 40.,
    row_gap: 28.,
};

/// Around the flow in its box.
const PADDING: f32 = 18.;

/// How much shows beside a step that was scrolled to: some of the way to the
/// next one.
const BESIDE: f32 = 32.;

/// How round a line turns.
const TURN: f32 = 8.;

/// Where the flow was last drawn.
#[derive(Default)]
pub(super) struct FlowView {
    pub(super) scroll: ScrollHandle,
    /// Which part of the run it is.
    part: usize,
    /// Its steps by name, from the top left of the flow. Empty while the
    /// steps are a list.
    steps: Vec<(String, Bounds<Pixels>)>,
}

impl FlowView {
    /// Whether the steps show as a flow, and not as a list.
    pub(super) fn shows(&self) -> bool {
        !self.steps.is_empty()
    }

    pub(super) fn hide(&mut self) {
        self.steps.clear();
    }

    /// Scrolls sideways to the step named `step`.
    pub(super) fn show(&self, step: &str) {
        let (Some(at), Some(flow)) = (self.step(step), self.scroll.bounds_for_item(0)) else {
            return;
        };
        let mut offset = self.scroll.offset();
        let left = flow.left() + at.left() + offset.x;
        let view = self.scroll.bounds();
        let shift = into_view(left..left + at.size.width, view.left()..view.right());
        offset.x += shift;
        self.scroll.set_offset(offset);
    }

    /// Scrolls to the step named `step`, sideways and in `run`, which the flow
    /// is a part of.
    pub(super) fn show_in(&self, run: &ScrollHandle, step: &str) {
        self.show(step);
        let (Some(at), Some(flow), Some(part)) = (
            self.step(step),
            self.scroll.bounds_for_item(0),
            run.bounds_for_item(self.part),
        ) else {
            return;
        };
        let mut offset = run.offset();
        let inset = flow.top() - self.scroll.bounds().top();
        let top = part.top() + inset + at.top() + offset.y;
        let view = run.bounds();
        offset.y += into_view(top..top + at.size.height, view.top()..view.bottom());
        run.set_offset(offset);
    }

    fn step(&self, name: &str) -> Option<Bounds<Pixels>> {
        let (_, at) = self.steps.iter().find(|(step, _)| step == name)?;
        Some(*at)
    }
}

/// How far to move `item` for it to show in `view` with some room beside it:
/// not at all where it does, and to its start where it is larger.
fn into_view(item: Range<Pixels>, view: Range<Pixels>) -> Pixels {
    let (start, end) = (item.start - px(BESIDE), item.end + px(BESIDE));
    if start < view.start || end - start > view.end - view.start {
        view.start - start
    } else if end > view.end {
        view.end - end
    } else {
        px(0.)
    }
}

/// Whether a run drawn `width` wide has room for its flow.
pub(super) fn fits(width: Pixels) -> bool {
    width >= px(ROOM)
}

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

/// The flow's sizes, which grow with the text in its cards.
fn metrics(window: &Window) -> Metrics {
    let scale = window.rem_size() / px(16.);
    Metrics {
        step_width: METRICS.step_width * scale,
        step_height: METRICS.step_height * scale,
        column_gap: METRICS.column_gap * scale,
        row_gap: METRICS.row_gap * scale,
    }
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
        let metrics = metrics(window);
        let flow = Flow::new(detail, &metrics);
        let card = size(px(metrics.step_width), px(metrics.step_height));
        let place = |node: &Node| Bounds::new(point(px(node.x), px(node.y)), card);
        let nodes = flow.nodes.iter();
        self.flow.part = before;
        self.flow.steps = nodes
            .map(|node| (node.step.name.to_owned(), place(node)))
            .collect();
        let names = flow.nodes.iter();
        let names = names.map(|node| node.step.name.to_owned()).collect();
        let picked = shown.picked.map(str::to_owned);
        let focuses = self.steps.draw(names, None, picked.as_ref(), window, cx);
        let theme = cx.theme();
        // The border's 1px included.
        let width = flow.width + 2. * (PADDING + 1.);
        div()
            .relative()
            .w_full()
            .max_w(px(width.max(WIDTH)))
            .mx_auto()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .debug_selector(|| "workflow-flow".into())
            .child(
                div()
                    .id("workflow-flow")
                    .role(Role::List)
                    .aria_label(t(cx).steps)
                    .w_full()
                    .flex()
                    // A swipe up or down over the flow scrolls the page.
                    .overflow_x_scroll()
                    .lock_scroll_axis()
                    .track_scroll(&self.flow.scroll)
                    .p(px(PADDING))
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .mx_auto()
                            .w(px(flow.width))
                            .h(px(flow.height))
                            .child(lines(&flow, cx))
                            .children(flow.nodes.iter().zip(focuses).map(|(node, focus)| {
                                self.render_card(node, shown, focus, cx)
                                    .absolute()
                                    .left(px(node.x))
                                    .top(px(node.y))
                                    .w(card.width)
                                    .h(card.height)
                            })),
                    ),
            )
            .horizontal_scrollbar(&self.flow.scroll)
            .into_any_element()
    }

    /// A step: its name and the thread it works in, then how far it is and
    /// since when, then what it is and on which attempt.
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
            _ if picked => theme.foreground,
            StepState::NeedsYou | StepState::Interrupted => theme.warning.opacity(0.6),
            StepState::Failed => theme.danger.opacity(0.6),
            _ => theme.border,
        };
        let attempts = step.taken.map_or(0, |taken| taken.attempts);
        let model = shown.model(step);
        let kind = model.unwrap_or_else(|| (text.step_kind)(step.kind).to_owned());
        // The card may cut both.
        let tooltip = SharedString::from(format!("{}\n{kind}", step.name));
        // Outside the border, which tells the picked step.
        let ring = BoxShadow {
            color: theme.ring.opacity(0.6),
            offset: Point::default(),
            blur_radius: px(0.),
            spread_radius: px(2.),
            inset: false,
        };
        let muted = theme.muted_foreground;
        let line = || {
            h_flex()
                .h_4()
                .pl(px(INDENT))
                .gap_2()
                .text_xs()
                .text_color(muted)
        };
        let card = v_flex().px(px(10.)).py(px(8.)).gap_0p5();
        self.step(card, step, shown, focus, cx)
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(border)
            .bg(theme.popover)
            .focus_visible(move |style| style.shadow(vec![ring]))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .child(
                h_flex()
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
                            .child(step.name.to_owned()),
                    )
                    .children(self.thread_button(step, cx)),
            )
            .child(
                line().child(render_state(step, cx).flex_1()).children(
                    shown
                        .elapsed(step)
                        .map(|elapsed| div().flex_none().child((text.elapsed)(elapsed))),
                ),
            )
            .child(
                line()
                    .gap_1p5()
                    .child(Icon::new(marks::kind_icon(step.kind)).size_3().flex_none())
                    .child(div().flex_1().min_w_0().truncate().child(kind))
                    .children(
                        (attempts > 1).then(|| div().flex_none().child((text.attempt)(attempts))),
                    ),
            )
    }
}

/// The ways between the steps: those the run went, over those it did not.
fn lines(flow: &Flow, cx: &App) -> impl IntoElement + use<> {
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
                paint_line(points, bounds.origin, color, window);
            }
        },
    )
    .absolute()
    .size_full()
}

/// Paints a line through `points` from `origin`, round where it turns, with a
/// dot where it leaves a step and where it reaches one.
fn paint_line(points: &[layout::Point], origin: Point<Pixels>, color: Hsla, window: &mut Window) {
    let at = |x: f32, y: f32| origin + point(px(x), px(y));
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return;
    };
    let mut line = PathBuilder::stroke(px(1.5));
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
        let dot = Bounds::centered_at(at(end.x, end.y), size(px(7.), px(7.)));
        window.paint_quad(fill(dot, color).corner_radii(px(3.5)));
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::px;

    use super::into_view;

    #[test]
    fn a_step_moves_only_as_far_as_it_takes_to_show() {
        let shift = |start: f32, end: f32| into_view(px(start)..px(end), px(100.)..px(500.));
        assert_eq!(shift(150., 350.), px(0.));
        assert_eq!(shift(-50., 150.), px(182.));
        assert_eq!(shift(400., 600.), px(-132.));
        // Its start shows when not all of it can.
        assert_eq!(shift(0., 390.), px(132.));
        assert_eq!(shift(300., 690.), px(-168.));
    }
}
