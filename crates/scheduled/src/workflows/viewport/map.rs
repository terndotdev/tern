//! A small picture of a whole flow, which tells the part of it that is in the
//! frame, and moves the flow to another.

use super::super::layout::Point;
use super::{Extent, Viewport};

/// The largest that a flow is on its map, of its full size. The steps of a flow
/// that hardly leaves its frame would look like buttons.
const LARGEST: f32 = 0.14;

/// The picture of a flow, in the shape that the flow has. Places on it are in
/// its own pixels, from its top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Map {
    size: Extent,
    /// Where the flow starts with its padding.
    flow: Point,
    scale: f32,
}

impl Map {
    /// The map of a flow that is `full` large with the padding around it, in a
    /// place of at most `most`. It is `least` large at least, with the flow in
    /// the middle of it.
    pub fn new(full: Extent, most: Extent, least: Extent) -> Self {
        let scale = (most.width / full.width).min(most.height / full.height);
        let scale = scale.clamp(0., LARGEST);
        let (width, height) = (full.width * scale, full.height * scale);
        let size = Extent {
            width: width.max(least.width),
            height: height.max(least.height),
        };
        Self {
            size,
            flow: Point {
                x: (size.width - width) / 2.,
                y: (size.height - height) / 2.,
            },
            scale,
        }
    }

    pub fn size(&self) -> Extent {
        self.size
    }

    /// Where what is at `place` in the flow is, which counts from the start of
    /// the padding at the flow's full size.
    pub fn on_map(&self, place: Point) -> Point {
        Point {
            x: self.flow.x + place.x * self.scale,
            y: self.flow.y + place.y * self.scale,
        }
    }

    /// How much of the flow's full size it has.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// What `viewport` shows with `at` at the top left of its frame, also of
    /// what is around the flow: the top left of that on the map, and how large
    /// it is there. It ends where the map does.
    pub fn seen(&self, viewport: &Viewport, at: Point) -> (Point, Extent) {
        let (at, origin) = (viewport.within(at), viewport.origin());
        let on_map = |x: f32, y: f32| {
            let place = self.on_map(Point {
                x: (x - origin.x) / viewport.scale(),
                y: (y - origin.y) / viewport.scale(),
            });
            Point {
                x: place.x.clamp(0., self.size.width),
                y: place.y.clamp(0., self.size.height),
            }
        };
        let frame = viewport.frame;
        let start = on_map(at.x, at.y);
        let end = on_map(at.x + frame.width, at.y + frame.height);
        let size = Extent {
            width: end.x - start.x,
            height: end.y - start.y,
        };
        (start, size)
    }

    /// The nearest place for the top left of `viewport`'s frame that has what
    /// is at `on` in the middle of it, over the map.
    pub fn center(&self, viewport: &Viewport, on: Point) -> Point {
        let (origin, middle) = (viewport.origin(), viewport.middle());
        let along = |on: f32, flow: f32, origin: f32, middle: f32| {
            origin + (on - flow) / self.scale * viewport.scale() - middle
        };
        viewport.within(Point {
            x: along(on.x, self.flow.x, origin.x, middle.x),
            y: along(on.y, self.flow.y, origin.y, middle.y),
        })
    }
}
