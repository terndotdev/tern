//! How much of a flow a page shows at once, and how large, as GitHub Actions
//! does it: in a frame that the user moves the flow around in, larger or
//! smaller. Where each step sits in the flow, [`super::layout`] says.
//!
//! - A flow opens large enough to read, however long it is. One that is only a
//!   little too large for the page is drawn that much smaller, so all of it
//!   shows. Of any other, the frame shows a part at its full size.
//! - The frame follows from the flow and the room on the page alone. So
//!   nothing around it moves while the user zooms.
//! - A flow that shows whole from the start has nothing to move or to zoom.
//! - Of one that does not, a [`Map`] tells which part is in the frame, from
//!   the lower right corner of it. What it covers there, the user can move the
//!   flow out from under it.

use super::layout::Point;

pub use map::Map;

mod map;

/// The least of its full size that a flow opens at for all of it to show. Its
/// smallest text is 12px at full size.
const READABLE: f32 = 0.9;

/// How much of a step's height the frame of a flow that zooms has at least, over
/// its map: a flow of one row stays in sight at 150%.
const ROOMY: f32 = 1.5;

/// The sizes that a step of the zoom goes through.
const LEVELS: [f32; 7] = [0.25, 0.5, 0.75, 1., 1.25, 1.5, 2.];

/// How much of its full size the smallest and the largest of [`LEVELS`] are.
const SMALLEST: f32 = LEVELS[0];
const LARGEST: f32 = LEVELS[LEVELS.len() - 1];

/// Sizes that are no whole numbers do not add up exactly.
const SLACK: f32 = 0.5;

/// A width and a height, in pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Extent {
    pub width: f32,
    pub height: f32,
}

/// How large the user has a flow.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Zoom {
    /// As it opened.
    #[default]
    Opening,
    /// Small enough for all of it to show, readable or not, and at most its
    /// full size.
    Whole,
    /// This much of its full size.
    At(f32),
}

/// What a page has for the frame of a flow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Room {
    /// The largest the frame can be.
    pub most: Extent,
    /// The smallest it gets. Its width gives way to a narrower page.
    pub least: Extent,
    /// What the controls of the zoom take of the height, where there are any.
    pub controls: f32,
    /// What the map takes of the frame's lower right corner, with the space
    /// around it. Nothing where there is no map.
    pub map: Extent,
}

/// A flow in its frame. Places in it are from the top left of all that can be
/// moved into the frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// The flow at its full size, with the padding around it.
    full: Extent,
    frame: Extent,
    /// How much of its full size the flow opens at.
    opening: f32,
    /// Whether all of it shows then.
    opens_whole: bool,
    /// What the map takes of the lower right corner while it shows.
    map: Extent,
    zoom: Zoom,
}

impl Viewport {
    /// A flow that is `full` large with the padding around it, as the user
    /// has it.
    pub fn new(full: Extent, room: Room, zoom: Zoom) -> Self {
        // A page can be made too small for anything.
        let mut most = Extent {
            width: room.most.width.max(1.),
            height: room.most.height.max(room.least.height).max(1.),
        };
        let mut opening = opening(full, most);
        let opens_whole = fits(full, opening, most);
        let (mut map, mut height) = (Extent::default(), full.height * opening);
        if !opens_whole {
            most.height = (most.height - room.controls).max(room.least.height).max(1.);
            // A low page has its room for a step.
            if room.least.height + room.map.height <= most.height {
                map = room.map;
            }
            let over_map = Extent {
                height: most.height - map.height,
                ..most
            };
            opening = self::opening(full, over_map);
            let roomy = room.least.height * ROOMY;
            height = (full.height * opening).max(roomy) + map.height;
        }
        Self {
            full,
            frame: Extent {
                width: (full.width * opening).max(room.least.width).min(most.width),
                height: height.min(most.height),
            },
            opening,
            opens_whole,
            map,
            zoom,
        }
    }

    /// The same flow and frame at another zoom.
    pub fn zoomed(self, zoom: Zoom) -> Self {
        Self { zoom, ..self }
    }

    /// Whether the user can zoom, and has controls for it.
    pub fn zooms(&self) -> bool {
        !self.opens_whole
    }

    pub fn frame(&self) -> Extent {
        self.frame
    }

    /// How much of its full size the flow is drawn at.
    pub fn scale(&self) -> f32 {
        match self.zoom {
            _ if self.opens_whole => self.opening,
            Zoom::Opening => self.opening,
            Zoom::Whole => self.whole(),
            Zoom::At(scale) => scale.clamp(SMALLEST.min(self.whole()), LARGEST),
        }
    }

    fn whole(&self) -> f32 {
        let across = self.frame.width / self.full.width;
        across.min(self.frame.height / self.full.height).min(1.)
    }

    /// The zoom a step larger, if there is one.
    pub fn larger(&self) -> Option<Zoom> {
        let mut levels = LEVELS.into_iter();
        let next = levels.find(|level| *level > self.scale() + 0.01);
        next.map(Zoom::At)
    }

    /// The zoom a step smaller, if there is one.
    pub fn smaller(&self) -> Option<Zoom> {
        let mut levels = LEVELS.into_iter().rev();
        let next = levels.find(|level| *level < self.scale() - 0.01);
        next.map(Zoom::At)
    }

    /// The zoom that is `times` as large.
    pub fn times(&self, times: f32) -> Zoom {
        Zoom::At(self.zoomed(Zoom::At(self.scale() * times)).scale())
    }

    /// Whether a part of the flow is out of sight, so that it moves and has its
    /// map.
    pub fn moves(&self) -> bool {
        !fits(self.full, self.scale(), self.frame)
    }

    /// Whether the map shows in the frame.
    pub fn has_map(&self) -> bool {
        self.map.height > 0. && self.moves()
    }

    /// What the map takes of the lower right corner now.
    fn map(&self) -> Extent {
        match self.has_map() {
            true => self.map,
            false => Extent::default(),
        }
    }

    /// The middle of the frame over the map.
    pub fn middle(&self) -> Point {
        Point {
            x: self.frame.width / 2.,
            y: (self.frame.height - self.map().height) / 2.,
        }
    }

    /// All that can be moved into the frame, which is as large as the frame at
    /// least. Under the flow is room for the map.
    pub fn content(&self) -> Extent {
        let drawn = self.drawn();
        Extent {
            width: drawn.width.max(self.frame.width),
            height: (drawn.height + self.map().height).max(self.frame.height),
        }
    }

    fn drawn(&self) -> Extent {
        Extent {
            width: self.full.width * self.scale(),
            height: self.full.height * self.scale(),
        }
    }

    /// Where the flow starts with its padding: in the middle of the frame over
    /// the map where it is smaller.
    pub fn origin(&self) -> Point {
        let (content, drawn) = (self.content(), self.drawn());
        Point {
            x: (content.width - drawn.width) / 2.,
            y: (content.height - self.map().height - drawn.height) / 2.,
        }
    }

    /// The place that is at the frame's top left with the flow moved as far as
    /// it goes.
    fn last(&self) -> Point {
        let content = self.content();
        Point {
            x: content.width - self.frame.width,
            y: content.height - self.frame.height,
        }
    }

    /// The nearest to `at` that can be at the frame's top left.
    pub fn within(&self, at: Point) -> Point {
        let last = self.last();
        Point {
            x: at.x.clamp(0., last.x.max(0.)),
            y: at.y.clamp(0., last.y.max(0.)),
        }
    }

    /// What is at the frame's top left once this takes the place of `before`,
    /// which had `at` there: what was at `fixed` in the frame stays there.
    pub fn keep(&self, before: &Self, at: Point, fixed: Point) -> Point {
        let grown = self.scale() / before.scale();
        let (from, to) = (before.origin(), self.origin());
        self.within(Point {
            x: (at.x + fixed.x - from.x) * grown + to.x - fixed.x,
            y: (at.y + fixed.y - from.y) * grown + to.y - fixed.y,
        })
    }

    /// The nearest to `at` that has the step at `corner` in the frame and not
    /// under the map, with as much as `around` of what is beside it. The place,
    /// the size and what is around are those at the flow's full size.
    pub fn reveal(&self, at: Point, corner: Point, step: Extent, around: f32) -> Point {
        let (scale, origin) = (self.scale(), self.origin());
        let along = |at: f32, frame: f32, start: f32, length: f32| {
            let around = (around * scale).min((frame - length) / 2.).max(0.);
            // Of a step larger than the frame, its start shows.
            at.max(start + length + around - frame).min(start - around)
        };
        let (left, width) = (origin.x + corner.x * scale, step.width * scale);
        let x = along(at.x, self.frame.width, left, width);
        let x = self.within(Point { x, y: at.y }).x;
        let map = self.map();
        let height = match left + width - x > self.frame.width - map.width {
            true => self.frame.height - map.height,
            false => self.frame.height,
        };
        let top = origin.y + corner.y * scale;
        self.within(Point {
            x,
            y: along(at.y, height, top, step.height * scale),
        })
    }
}

/// How much of its `full` size a flow opens at in a frame of at most `most`: a
/// little less than all where that saves moving it that way.
fn opening(full: Extent, most: Extent) -> f32 {
    let along = |most: f32, full: f32| match most / full {
        fits if fits >= READABLE => fits.min(1.),
        _ => 1.,
    };
    along(most.width, full.width).min(along(most.height, full.height))
}

fn fits(full: Extent, scale: f32, most: Extent) -> bool {
    full.width * scale <= most.width + SLACK && full.height * scale <= most.height + SLACK
}

#[cfg(test)]
mod tests;
