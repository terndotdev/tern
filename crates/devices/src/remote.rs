//! Where the remote of a floating player stands: beside the card and never over
//! it, as the rail stands beside a device in the panel. The card keeps room for
//! it also while it is not shown, so that nothing moves under the pointer as it
//! comes. Upstream's player has its buttons over the picture instead.
//!
//! Positions are in the conversation area's own coordinates, as the player's.

use crate::mini_player::{self, Area, EDGE_GAP, Edge, Frame, Point, Size, clamp_position, sane};

/// The space between the card and the remote.
pub const GAP: f32 = 8.;
/// A button of the remote, and the space between two.
pub const BUTTON: f32 = 28.;
pub const BUTTON_GAP: f32 = 4.;
/// The space around the buttons, with the border.
pub const PADDING: f32 = 9.;
/// How far past the card's edges the pointer is on it still, as its resize
/// handles are.
pub const CARD_REACH: f32 = 4.;

/// How far rounding to whole points can put an edge past where there is room for it. The
/// area's own edges need not be whole on a screen with more than one pixel to a point.
const ROUNDING: f32 = 0.51;

/// A side of the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    fn other(self) -> Self {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// A card and its remote, as they stand.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub card: Frame,
    pub remote: Frame,
    pub side: Side,
}

/// The card, which is at the same place in both, with its remote wanted on either
/// side. Where a side has no room, its remote stands on the other one too.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Both {
    left: Placed,
    right: Placed,
}

impl Both {
    /// Gives way for the remote first, and then leaves the card there whichever side
    /// it comes on, so that the card never moves as it does.
    pub fn new(card: Frame, aspect: f32, area: Area, remote: Size) -> Self {
        let Placed { card, .. } = place(card, aspect, area, remote, Side::Right);
        let on = |side| place(card, aspect, area, remote, side);
        Self {
            left: on(Side::Left),
            right: on(Side::Right),
        }
    }

    pub fn on(&self, side: Side) -> Placed {
        match side {
            Side::Left => self.left,
            Side::Right => self.right,
        }
    }

    pub fn card(&self) -> Frame {
        self.right.card
    }
}

/// The half of `card` that the pointer came in by, on its way `from` where it was last
/// `to` where it is, on the card. A quick one can be past the middle by then, so what
/// counts is where it crossed the edge. One that was not seen outside, such as when a
/// card opens under it, came in where it is.
pub fn entered(card: Frame, from: Option<Point>, to: Point) -> Side {
    let crossed = from.map_or(0., |from| {
        // How much of the way is before the card, from its left to its right, or from its
        // top to its bottom.
        let before = |from: f32, to: f32, start: f32, end: f32| {
            if from < start {
                (start - from) / (to - from)
            } else if from > end {
                (end - from) / (to - from)
            } else {
                0.
            }
        };
        let reached = reach(card);
        let across = before(from.x, to.x, reached.x, reached.right());
        let down = before(from.y, to.y, reached.y, reached.bottom());
        across.max(down)
    });
    let x = match from {
        Some(from) if crossed > 0. => from.x + (to.x - from.x) * crossed.min(1.),
        _ => to.x,
    };
    if x < card.x + card.width / 2. {
        Side::Left
    } else {
        Side::Right
    }
}

/// Where the pointer is on the card.
fn reach(card: Frame) -> Frame {
    Frame {
        x: card.x - CARD_REACH,
        y: card.y - CARD_REACH,
        width: card.width + 2. * CARD_REACH,
        height: card.height + 2. * CARD_REACH,
    }
}

impl Placed {
    /// Where the pointer has the remote shown: on the card, and while it is
    /// `shown` on the remote and on all of the way between the two. Where it
    /// is not shown it takes nothing of the conversation.
    pub fn ground(&self, shown: bool) -> Vec<Frame> {
        let Placed { card, remote, side } = *self;
        let mut ground = vec![reach(card)];
        if shown {
            let top = card.y.min(remote.y);
            let way = Frame {
                x: match side {
                    Side::Left => remote.right(),
                    Side::Right => card.right(),
                },
                y: top,
                width: GAP,
                height: card.bottom().max(remote.bottom()) - top,
            };
            ground.extend([way, remote]);
        }
        ground
    }
}

/// How big the remote is with `buttons`, the grip among them, in `area`. It is
/// one column, or more where the room above the composer is too low for one.
pub fn size(buttons: usize, area: Area) -> Size {
    let length = |buttons: usize| {
        let buttons = buttons as f32;
        buttons * BUTTON + (buttons - 1.) * BUTTON_GAP + 2. * PADDING
    };
    let room = lowest(area) - 2. * EDGE_GAP - 2. * PADDING;
    let fit = ((room + BUTTON_GAP) / (BUTTON + BUTTON_GAP))
        .floor()
        .max(1.) as usize;
    let rows = fit.min(buttons).max(1);
    Size {
        width: length(buttons.div_ceil(rows)),
        height: length(rows),
    }
}

/// Stands `remote` beside `card`, whose picture has `aspect`: on the `held` side
/// if that has room, else on the other one. Where neither has, the card moves or
/// shrinks as little as it can to make some.
pub fn place(card: Frame, aspect: f32, area: Area, remote: Size, held: Side) -> Placed {
    let sides = [held, held.other()];
    let beside = sides.into_iter().find_map(|side| {
        let remote = stand(card, side, area, remote)?;
        Some(Placed { card, remote, side })
    });
    beside.unwrap_or_else(|| make_room(card, aspect, area, remote, sides))
}

/// The card moved and, where it has to be, shrunk, with the remote on whichever
/// of `sides` that takes the least for.
fn make_room(card: Frame, aspect: f32, area: Area, remote: Size, sides: [Side; 2]) -> Placed {
    let aspect = sane(aspect);
    let beside = GAP + remote.width;
    let mut least: Option<(f32, Placed)> = None;
    for side in sides {
        // Above the composer too where it would stand under it, and the card with it.
        for floor in [area.height, lowest(area)] {
            let room = Size {
                width: area.width - 2. * EDGE_GAP - beside,
                height: floor - 2. * EDGE_GAP,
            };
            // Rounded down, so that it does not take from the remote what there is for it.
            let width = (card.width)
                .min(room.width.floor())
                .min((room.height * aspect).floor())
                .max(1.);
            let size = Size {
                width,
                height: (width / aspect).round(),
            };
            let x = match side {
                Side::Left => card.x.max(EDGE_GAP + beside),
                Side::Right => card.x.min(area.width - EDGE_GAP - beside - size.width),
            };
            let y = card.y.min(floor - EDGE_GAP - size.height);
            let moved = Frame::at(clamp_position(Point { x, y }, area, size), size);
            // Moved to the side it can stand over the composer, and be too tall for there.
            let clear = area.floor(moved.x, moved.width) - EDGE_GAP;
            if moved.bottom() > clear + ROUNDING {
                continue;
            }
            let Some(stands) = stand(moved, side, area, remote) else {
                continue;
            };
            let change = (moved.x - card.x).abs()
                + (moved.y - card.y).abs()
                + (moved.width - card.width).abs();
            if least.is_none_or(|(least, _)| change < least) {
                let placed = Placed {
                    card: moved,
                    remote: stands,
                    side,
                };
                least = Some((change, placed));
            }
        }
    }
    // An area too small for the two together has the remote at its edge.
    least.map_or_else(
        || Placed {
            card,
            remote: Frame::at(
                Point {
                    x: (area.width - EDGE_GAP - remote.width).max(0.),
                    y: EDGE_GAP,
                },
                remote,
            ),
            side: Side::Right,
        },
        |(_, placed)| placed,
    )
}

/// Where a resize from `edge` leaves the card and its remote, as
/// [`mini_player::resize`] does the card. The card grows only as far as the
/// remote keeps its room, so the edges across from `edge` stay put.
pub fn resize(
    start: Frame,
    edge: Edge,
    delta: Point,
    aspect: f32,
    area: Area,
    remote: Size,
) -> Frame {
    let has_room = |card: Frame| {
        let mut sides = [Side::Left, Side::Right].into_iter();
        sides.any(|side| stand(card, side, area, remote).is_some())
    };
    let wanted = mini_player::resize(start, edge, delta, aspect, area);
    if has_room(wanted) || !has_room(start) {
        return wanted;
    }
    let at = |width: f32| {
        let size = Size {
            width,
            height: (width / sane(aspect)).round(),
        };
        mini_player::resized_to(start, edge, size, area)
    };
    // Widths are whole, so a few halvings find the last one that has it.
    let (mut fits, mut lacks) = (start.width, wanted.width);
    while (lacks - fits).abs() > 1. {
        let middle = ((fits + lacks) / 2.).round();
        if has_room(at(middle)) {
            fits = middle;
        } else {
            lacks = middle;
        }
    }
    at(fits)
}

/// Where `remote` stands on this `side` of `card`, if that has room for it: inside
/// the area, above the composer, and along the card, so that the pointer gets from
/// one to the other. It is in the middle of the card unless an edge is in the way.
fn stand(card: Frame, side: Side, area: Area, remote: Size) -> Option<Frame> {
    let x = match side {
        Side::Left => card.x - GAP - remote.width,
        Side::Right => card.right() + GAP,
    };
    let lowest = area.floor(x, remote.width) - EDGE_GAP;
    let middle = card.y + (card.height - remote.height) / 2.;
    let y = middle.round().min(lowest - remote.height).max(EDGE_GAP);
    let stands = Frame::at(Point { x, y }, remote);
    let inside = x >= EDGE_GAP - ROUNDING
        && stands.right() <= area.width - EDGE_GAP + ROUNDING
        && stands.bottom() <= lowest + ROUNDING;
    // The shorter of the two is wholly beside the longer one.
    let within = |short: Frame, long: Frame| {
        short.y >= long.y - ROUNDING && short.bottom() <= long.bottom() + ROUNDING
    };
    (inside && (within(stands, card) || within(card, stands))).then_some(stands)
}

/// The lowest that everything is clear of the composer, wherever it is across.
fn lowest(area: Area) -> f32 {
    area.composer.map_or(area.height, |composer| composer.top)
}

#[cfg(test)]
mod tests;
