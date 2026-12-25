//! The map of a flow that its frame shows a part of, on a card over the lower
//! right corner of the frame, as a picture in the picture: the steps with the
//! lines between them, and a frame around what is in view. A press or a drag on
//! it moves the flow there.

use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_scheduled::workflows::layout::{self, Flow};
use tern_scheduled::workflows::viewport::{Extent, Map, Viewport};

use super::super::text::t;
use super::view::FlowView;
use super::{PADDING, length};

/// The most and the least room that a map takes, with 16px text.
const MOST: Extent = Extent {
    width: 300.,
    height: 120.,
};
const LEAST: Extent = Extent {
    width: 72.,
    height: 44.,
};

/// The most that a map takes of the width and the height the page has for the
/// flow.
const SHARE: [f32; 2] = [0.4, 0.25];

/// Around the map on its card, with the card's border, and around the card.
const INSIDE: f32 = 9.;
const MARGIN: f32 = 12.;

/// The least that a block and the frame around what is in view measure, in a
/// flow of any length.
const BLOCK: f32 = 1.5;
const SEEN: f32 = 6.;

/// How far that frame goes around what is in view.
const OUTSIDE: f32 = 2.;

/// How a flow is drawn on its map.
pub(super) struct Drawn {
    map: Map,
    /// Where each step is on it, and each line between them.
    steps: Vec<layout::Point>,
    step: Extent,
    lines: Vec<Vec<layout::Point>>,
}

impl Drawn {
    /// `flow`, which is `full` large with its padding, on a page with `room`
    /// for its frame at least. `None` on a page too narrow for a map.
    pub(super) fn new<S>(flow: &Flow<S>, full: Extent, room: Extent, rem: Pixels) -> Option<Self> {
        let [across, down] = SHARE;
        let least = Extent {
            width: length(LEAST.width, rem),
            height: length(LEAST.height, rem),
        };
        let width = (room.width * across).min(length(MOST.width, rem));
        if width < least.width {
            return None;
        }
        let height = (room.height * down).min(length(MOST.height, rem));
        let most = Extent {
            width,
            height: height.max(least.height),
        };
        let map = Map::new(full, most, least);
        let on_map = |x: f32, y: f32| {
            map.on_map(layout::Point {
                x: length(x + PADDING, rem),
                y: length(y + PADDING, rem),
            })
        };
        let across = |across: f32| (length(across, rem) * map.scale()).max(BLOCK);
        let lines = flow.edges.iter().map(|edge| {
            let points = edge.points.iter();
            points.map(|point| on_map(point.x, point.y)).collect()
        });
        let steps = flow.nodes.iter().map(|node| on_map(node.x, node.y));
        Some(Self {
            map,
            steps: steps.collect(),
            step: Extent {
                width: across(flow.metrics.step_width),
                height: across(flow.metrics.step_height),
            },
            lines: lines.collect(),
        })
    }

    /// What its card takes of the frame's corner, with the space beside it.
    pub(super) fn takes(&self) -> Extent {
        let size = self.map.size();
        Extent {
            width: size.width + 2. * (INSIDE + MARGIN),
            // The flow has a padding of its own over it.
            height: size.height + 2. * INSIDE + MARGIN,
        }
    }

    /// The card, with each step in its color of `colors`, while `viewport`
    /// shows a part of the flow only.
    pub(super) fn render(
        self,
        view: &Rc<FlowView>,
        viewport: &Viewport,
        colors: Vec<Hsla>,
        cx: &App,
    ) -> Option<AnyElement> {
        if !viewport.has_map() {
            return None;
        }
        let (text, theme) = (t(cx), cx.theme());
        let (corner, seen) = self.map.seen(viewport, view.at());
        let (size, map) = (self.map.size(), self.map);
        let frame = div()
            .debug_selector(|| "workflow-map-seen".into())
            .absolute()
            .left(px(corner.x - OUTSIDE))
            .top(px(corner.y - OUTSIDE))
            .w(px(seen.width.max(SEEN) + 2. * OUTSIDE))
            .h(px(seen.height.max(SEEN) + 2. * OUTSIDE))
            .rounded(px(4.))
            .border_2()
            .border_color(theme.info);
        let picture = div()
            .debug_selector(|| "workflow-map-picture".into())
            .relative()
            .w(px(size.width))
            .h(px(size.height))
            .child(self.paint(colors, (corner, seen), cx))
            .child(frame);
        let moves = text.map_moves;
        let card = div()
            .id("workflow-flow-map")
            .debug_selector(|| "workflow-flow-map".into())
            .role(Role::Image)
            .aria_label(text.map)
            .absolute()
            .right(px(MARGIN))
            .bottom(px(MARGIN))
            .p(px(INSIDE - 1.))
            .rounded(theme.radius_lg)
            .border_1()
            // It can be over a step's card, which has the same surface.
            .border_color(theme.ring.opacity(0.6))
            .bg(theme.popover)
            .shadow_md()
            // No step under it is pressed, but the wheel still moves the flow.
            .block_mouse_except_scroll()
            .cursor_pointer()
            .tooltip(move |window, cx| Tooltip::new(moves).build(window, cx))
            .child(picture)
            .child(view.clone().move_by_map(map));
        Some(card.into_any_element())
    }

    /// The lines and the steps, fainter outside of what is `seen`.
    fn paint(
        self,
        colors: Vec<Hsla>,
        (corner, seen): (layout::Point, Extent),
        cx: &App,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let line = theme.muted_foreground.opacity(0.6);
        let (tint, shade) = (theme.info.opacity(0.14), theme.popover.opacity(0.5));
        let all = self.map.size();
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                let at = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
                let (right, bottom) = (corner.x + seen.width, corner.y + seen.height);
                let inside = Bounds::from_corners(at(corner.x, corner.y), at(right, bottom));
                window.paint_quad(fill(inside, tint));
                for points in &self.lines {
                    let Some((first, rest)) = points.split_first() else {
                        continue;
                    };
                    let mut path = PathBuilder::stroke(px(1.));
                    path.move_to(at(first.x, first.y));
                    for point in rest {
                        path.line_to(at(point.x, point.y));
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, line);
                    }
                }
                let step = size(px(self.step.width), px(self.step.height));
                for (place, color) in self.steps.iter().zip(colors) {
                    let step = Bounds::new(at(place.x, place.y), step);
                    window.paint_quad(fill(step, color).corner_radii(px(1.)));
                }
                for (from, to) in [
                    ((0., 0.), (all.width, corner.y)),
                    ((0., bottom), (all.width, all.height)),
                    ((0., corner.y), (corner.x, bottom)),
                    ((right, corner.y), (all.width, bottom)),
                ] {
                    let outside = Bounds::from_corners(at(from.0, from.1), at(to.0, to.1));
                    window.paint_quad(fill(outside, shade));
                }
            },
        )
        .absolute()
        .size_full()
    }
}

impl FlowView {
    /// Moves the flow to where the pointer is pressed on `map`, which is in the
    /// middle of this, and wherever it goes until the button comes up.
    fn move_by_map(self: Rc<Self>, map: Map) -> impl IntoElement {
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                let size = map.size();
                let corner = bounds.center() - point(px(size.width / 2.), px(size.height / 2.));
                let on = move |pointer: Point<Pixels>| layout::Point {
                    x: f32::from(pointer.x - corner.x),
                    y: f32::from(pointer.y - corner.y),
                };
                let view = self.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    let left = event.button == MouseButton::Left;
                    if phase.bubble() && left && hitbox.is_hovered(window) {
                        view.hold_map(true);
                        view.center(&map, on(event.position), cx);
                    }
                });
                let view = self.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if !phase.bubble() || !view.holds_map() {
                        return;
                    }
                    match event.pressed_button {
                        Some(MouseButton::Left) => view.center(&map, on(event.position), cx),
                        // It was let go of where the window does not hear of it.
                        _ => view.hold_map(false),
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, _| {
                    if phase.bubble() && event.button == MouseButton::Left {
                        self.hold_map(false);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }
}
