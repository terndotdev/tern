//! The floating player over the conversation: a small picture of a screen,
//! such as a device's, that the user moves and resizes while they read.
//!
//! Ported from upstream's `previewMiniPlayerStore.ts` (what each thread
//! floats) and `previewMiniPlayerLayout.ts` (where the player sits and how a
//! resize keeps the picture's shape). Positions are in the conversation
//! area's own coordinates, its top left at zero.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

/// The space kept between the player and the edges of its area.
pub const EDGE_GAP: f32 = 12.;
/// The box a new player fits in.
const DEFAULT_BOX: Size = Size {
    width: 320.,
    height: 320.,
};
/// The smallest box a resize leaves, unless the area is smaller. Only the
/// screen scales with the card, so this keeps room for the controls on it,
/// which keep their size.
pub const MIN_SIZE: Size = Size {
    width: 240.,
    height: 150.,
};
/// The corners of a card whose screen has square or smaller corners.
pub const CORNER_RADIUS: f32 = 12.;
/// How far the pointer moves before a press on the card's handle drags it.
pub const DRAG_SLOP: f32 = 6.;

/// What a player shows. A browser preview can join these once tern has one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    /// A simulator, by its UDID.
    Device(String),
    /// The debug mirror of another Mac app's window.
    MacApp,
    /// The wide work board, which is the project's, not a thread's: its
    /// card stays as the user moves between threads.
    WorkBoard,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

/// The space the player floats in, in its own coordinates, and the
/// composer along its bottom, which the player keeps clear of as upstream's
/// does.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Area {
    pub width: f32,
    pub height: f32,
    pub composer: Option<Composer>,
}

/// Where the composer is: its left and right edges and its top.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Composer {
    pub left: f32,
    pub right: f32,
    pub top: f32,
}

impl Area {
    /// How far down a player from `x` and `width` wide can reach: to the
    /// composer's top when it is above the composer, else to the bottom.
    fn floor(&self, x: f32, width: f32) -> f32 {
        match self.composer {
            Some(composer) if x < composer.right && x + width > composer.left => composer.top,
            _ => self.height,
        }
    }
}

/// Where the player is drawn and how big.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Frame {
    fn at(position: Point, size: Size) -> Self {
        Self {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
        }
    }

    pub fn size(&self) -> Size {
        Size {
            width: self.width,
            height: self.height,
        }
    }
}

/// An edge or a corner the player is resized from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Edge {
    pub const ALL: [Edge; 8] = [
        Edge::Top,
        Edge::Bottom,
        Edge::Left,
        Edge::Right,
        Edge::TopLeft,
        Edge::TopRight,
        Edge::BottomLeft,
        Edge::BottomRight,
    ];

    fn top(self) -> bool {
        matches!(self, Edge::Top | Edge::TopLeft | Edge::TopRight)
    }

    fn bottom(self) -> bool {
        matches!(self, Edge::Bottom | Edge::BottomLeft | Edge::BottomRight)
    }

    fn left(self) -> bool {
        matches!(self, Edge::Left | Edge::TopLeft | Edge::BottomLeft)
    }

    fn right(self) -> bool {
        matches!(self, Edge::Right | Edge::TopRight | Edge::BottomRight)
    }
}

/// A thread's player: what it shows, and where the user left it. Until the
/// user moves or resizes it, it sits in the bottom right at its default size.
#[derive(Debug, Clone, PartialEq)]
pub struct Player {
    pub source: Source,
    pub position: Option<Point>,
    pub width: Option<f32>,
}

/// The player of each thread, for the session. `K` names a thread.
#[derive(Debug, Clone)]
pub struct Players<K> {
    by_thread: HashMap<K, Player>,
}

impl<K> Default for Players<K> {
    fn default() -> Self {
        Self {
            by_thread: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash> Players<K> {
    pub fn get(&self, thread: &K) -> Option<&Player> {
        self.by_thread.get(thread)
    }

    /// Whether `thread`'s player shows `source`.
    pub fn floats(&self, thread: &K, source: &Source) -> bool {
        self.get(thread)
            .is_some_and(|player| &player.source == source)
    }

    /// Whether any thread's player shows `source`.
    pub fn floats_anywhere(&self, source: &Source) -> bool {
        self.by_thread
            .values()
            .any(|player| &player.source == source)
    }

    /// Floats `source` for `thread`. A player the thread has already keeps
    /// its place and size, and takes the new source.
    pub fn open(&mut self, thread: K, source: Source) {
        let player = self.by_thread.entry(thread).or_insert(Player {
            source: source.clone(),
            position: None,
            width: None,
        });
        player.source = source;
    }

    /// Puts `thread`'s player away, and says what it showed.
    pub fn close(&mut self, thread: &K) -> Option<Source> {
        self.by_thread.remove(thread).map(|player| player.source)
    }

    /// Moves `thread`'s player, unless it shows another source by now, as
    /// a drag that outlived its source would.
    pub fn move_to(&mut self, thread: &K, source: &Source, position: Point) {
        if let Some(player) = self.matching(thread, source) {
            player.position = Some(position);
        }
    }

    /// Takes the frame a resize left, under the same guard as
    /// [`Players::move_to`].
    pub fn resize(&mut self, thread: &K, source: &Source, frame: Frame) {
        if let Some(player) = self.matching(thread, source) {
            player.width = Some(frame.width);
            player.position = Some(Point {
                x: frame.x,
                y: frame.y,
            });
        }
    }

    /// Puts away every player `ended` says has nothing to show any more,
    /// such as a device whose session ended or a thread that is gone.
    pub fn close_where(&mut self, mut ended: impl FnMut(&K, &Source) -> bool) {
        self.by_thread
            .retain(|thread, player| !ended(thread, &player.source));
    }

    fn matching(&mut self, thread: &K, source: &Source) -> Option<&mut Player> {
        self.by_thread
            .get_mut(thread)
            .filter(|player| &player.source == source)
    }
}

/// Whether the player shows: not while the panel beside the conversation
/// shows the same source, so one screen is never drawn twice.
pub fn shows(player: Option<&Source>, in_panel: Option<&Source>) -> bool {
    player.is_some_and(|source| in_panel != Some(source))
}

/// Where `player` is drawn in `area`, for a picture `aspect` times as wide
/// as it is tall. A player that no longer fits, as the window or a panel
/// narrowed, shrinks and moves to stay inside, and above the composer.
pub fn layout(player: &Player, aspect: f32, area: Area) -> Frame {
    let aspect = sane(aspect);
    let width = player.width.unwrap_or_else(|| default_width(aspect));
    let place = |room_height: f32| {
        let room = Size {
            width: area.width - 2. * EDGE_GAP,
            height: room_height,
        };
        let size = fit_width(width, aspect, room, min_width(aspect));
        let position = player.position.unwrap_or(Point {
            x: area.width - EDGE_GAP - size.width,
            y: area.height - EDGE_GAP - size.height,
        });
        Frame::at(clamp_position(position, area, size), size)
    };
    let frame = place(area.height - 2. * EDGE_GAP);
    let floor = area.floor(frame.x, frame.width);
    if frame.y + frame.height + EDGE_GAP <= floor {
        return frame;
    }
    // Too tall for the room above the composer: smaller, to fit there.
    place(floor - 2. * EDGE_GAP)
}

/// `position` moved so a player of `size` stays inside `area` and above
/// its composer, its gap kept. A player bigger than the room keeps to the
/// top left.
pub fn clamp_position(position: Point, area: Area, size: Size) -> Point {
    let x = position
        .x
        .min(area.width - size.width - EDGE_GAP)
        .max(EDGE_GAP);
    let floor = area.floor(x, size.width);
    Point {
        x,
        y: position.y.min(floor - size.height - EDGE_GAP).max(EDGE_GAP),
    }
}

/// Where a drag that began on a player at `start` leaves it, the pointer
/// `delta` from where it went down.
pub fn drag(start: Frame, delta: Point, area: Area) -> Point {
    clamp_position(
        Point {
            x: start.x + delta.x,
            y: start.y + delta.y,
        },
        area,
        start.size(),
    )
}

/// The frame a resize from `edge` leaves, the pointer `delta` from where it
/// went down on a player at `start`. The picture keeps `aspect`, and the
/// edges across from the one dragged stay put.
pub fn resize(start: Frame, edge: Edge, delta: Point, aspect: f32, area: Area) -> Frame {
    let aspect = sane(aspect);
    let (left, right, top, bottom) = (edge.left(), edge.right(), edge.top(), edge.bottom());
    let far_right = start.x + start.width;
    let far_bottom = start.y + start.height;
    let floor = area.floor(start.x, start.width);
    let room = Size {
        width: if left {
            far_right - EDGE_GAP
        } else if right {
            area.width - EDGE_GAP - start.x
        } else {
            area.width - 2. * EDGE_GAP
        },
        height: if top {
            far_bottom - EDGE_GAP
        } else if bottom {
            floor - EDGE_GAP - start.y
        } else {
            floor - 2. * EDGE_GAP
        },
    };
    let wanted_width = start.width
        + if right {
            delta.x
        } else if left {
            -delta.x
        } else {
            0.
        };
    let wanted_height = start.height
        + if bottom {
            delta.y
        } else if top {
            -delta.y
        } else {
            0.
        };
    let horizontal = left || right;
    let vertical = top || bottom;
    // A corner follows the pointer along the picture's diagonal, so it does
    // not jump between the axes as the pointer crosses it.
    let wanted = if horizontal && vertical {
        (wanted_width + wanted_height / aspect) / (1. + 1. / (aspect * aspect))
    } else if horizontal {
        wanted_width
    } else {
        wanted_height * aspect
    };
    // A player already under the minimum, in a small area, may stay so.
    let size = fit_width(wanted, aspect, room, start.width.min(min_width(aspect)));
    let position = Point {
        x: if left {
            far_right - size.width
        } else {
            start.x
        },
        y: if top {
            far_bottom - size.height
        } else {
            start.y
        },
    };
    Frame::at(clamp_position(position, area, size), size)
}

/// Whether a press that moved by `delta` is a drag yet, and no longer a
/// press that wobbled.
pub fn past_slop(delta: Point) -> bool {
    delta.x.hypot(delta.y) >= DRAG_SLOP
}

/// The frame a resize leaves once it ends, when the screen turned under it:
/// the new shape, the edges across from `edge` where the resize left them.
/// None when the shape held during the resize is the screen's still.
pub fn settle(frame: Frame, edge: Edge, held: f32, aspect: f32, area: Area) -> Option<Frame> {
    if (sane(held) - sane(aspect)).abs() < 1e-4 {
        return None;
    }
    Some(resize(frame, edge, Point::default(), aspect, area))
}

/// The radius of the card's corners for a screen whose own are `screen`.
pub fn corner_radius(screen: f32) -> f32 {
    screen.max(CORNER_RADIUS)
}

/// The device sessions in `now` that `before` did not have: those opened
/// since, which may float on their own. The first snapshot, with nothing
/// before it, is where things stand, and opens nothing.
pub fn opened<T: Eq + Hash + Clone>(before: Option<&HashSet<T>>, now: &HashSet<T>) -> Vec<T> {
    match before {
        Some(before) => now.difference(before).cloned().collect(),
        None => Vec::new(),
    }
}

/// Whether closing the tab that shows a live device floats it instead,
/// as upstream does with the setting to show floating previews on.
pub fn floats_on_close(auto_show: bool, live: bool) -> bool {
    auto_show && live
}

/// An aspect a picture can have: one for a source that reported none yet.
fn sane(aspect: f32) -> f32 {
    if aspect.is_finite() && aspect > 0. {
        aspect
    } else {
        1.
    }
}

/// The width of a new player: as big as fits the default box.
fn default_width(aspect: f32) -> f32 {
    DEFAULT_BOX.width.min(DEFAULT_BOX.height * aspect)
}

/// The narrowest a player gets: as wide as [`MIN_SIZE`], and as tall.
fn min_width(aspect: f32) -> f32 {
    MIN_SIZE.width.max(MIN_SIZE.height * aspect)
}

/// A width near `wanted`, at least `min` unless `room` is smaller, and the
/// size it gives the picture.
fn fit_width(wanted: f32, aspect: f32, room: Size, min: f32) -> Size {
    let width = wanted
        .max(min)
        .min(room.width.max(1.))
        .min((room.height * aspect).max(1.))
        .round();
    Size {
        width,
        height: (width / aspect).round(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Area = Area {
        width: 1000.,
        height: 800.,
        composer: None,
    };
    /// The same area, with a composer along its bottom.
    const WITH_COMPOSER: Area = Area {
        width: 1000.,
        height: 800.,
        composer: Some(Composer {
            left: 100.,
            right: 900.,
            top: 650.,
        }),
    };
    /// A phone held upright.
    const PHONE: f32 = 0.5;

    fn device(id: &str) -> Source {
        Source::Device(id.into())
    }

    fn frame(x: f32, y: f32, width: f32, height: f32) -> Frame {
        Frame {
            x,
            y,
            width,
            height,
        }
    }

    fn player(position: Option<Point>, width: Option<f32>) -> Player {
        Player {
            source: device("a"),
            position,
            width,
        }
    }

    #[test]
    fn each_thread_keeps_its_own_player() {
        let mut players = Players::default();
        players.open(1, device("a"));
        players.open(2, Source::MacApp);
        players.move_to(&1, &device("a"), Point { x: 40., y: 50. });

        assert!(players.floats(&1, &device("a")));
        assert!(players.floats(&2, &Source::MacApp));
        assert!(!players.floats(&2, &device("a")));
        assert_eq!(
            players.get(&1).unwrap().position,
            Some(Point { x: 40., y: 50. })
        );
        assert_eq!(players.get(&2).unwrap().position, None);
    }

    #[test]
    fn opening_again_keeps_the_place_and_size() {
        let mut players = Players::default();
        players.open(1, device("a"));
        players.resize(&1, &device("a"), frame(30., 40., 200., 400.));
        players.open(1, device("b"));

        let player = players.get(&1).unwrap();
        assert_eq!(player.source, device("b"));
        assert_eq!(player.width, Some(200.));
        assert_eq!(player.position, Some(Point { x: 30., y: 40. }));
    }

    #[test]
    fn closing_forgets_the_player() {
        let mut players = Players::default();
        players.open(1, device("a"));

        assert_eq!(players.close(&1), Some(device("a")));
        assert_eq!(players.close(&1), None);
        assert!(players.get(&1).is_none());
    }

    #[test]
    fn a_gesture_on_another_source_changes_nothing() {
        let mut players = Players::default();
        players.open(1, device("a"));
        players.move_to(&1, &device("b"), Point { x: 1., y: 2. });
        players.resize(&1, &device("b"), frame(1., 2., 300., 600.));
        players.move_to(&2, &device("a"), Point { x: 1., y: 2. });

        assert_eq!(players.get(&1).unwrap(), &player(None, None));
        assert!(players.get(&2).is_none());
    }

    #[test]
    fn hides_while_the_panel_shows_the_same_source() {
        assert!(!shows(None, None));
        assert!(shows(Some(&device("a")), None));
        assert!(shows(Some(&device("a")), Some(&device("b"))));
        assert!(shows(Some(&device("a")), Some(&Source::MacApp)));
        assert!(!shows(Some(&device("a")), Some(&device("a"))));
        assert!(!shows(Some(&Source::MacApp), Some(&Source::MacApp)));
    }

    #[test]
    fn a_new_player_sits_bottom_right_in_the_default_box() {
        let frame = layout(&player(None, None), PHONE, AREA);

        assert_eq!(frame, self::frame(748., 308., 240., 480.));
        let wide = layout(&player(None, None), 2., AREA);
        assert_eq!(wide, self::frame(668., 628., 320., 160.));
    }

    #[test]
    fn a_player_shrinks_and_moves_to_stay_in_a_smaller_area() {
        let placed = player(Some(Point { x: 700., y: 300. }), Some(300.));
        let small = Area {
            width: 500.,
            height: 400.,
            composer: None,
        };

        // 400 high leaves 376 for the picture, 188 wide.
        assert_eq!(layout(&placed, PHONE, small), frame(300., 12., 188., 376.));
        assert_eq!(layout(&placed, PHONE, AREA), frame(688., 188., 300., 600.));
    }

    #[test]
    fn clamping_keeps_the_gap_on_every_side() {
        let size = Size {
            width: 200.,
            height: 100.,
        };

        assert_eq!(
            clamp_position(Point { x: -50., y: -50. }, AREA, size),
            Point { x: 12., y: 12. }
        );
        assert_eq!(
            clamp_position(Point { x: 990., y: 790. }, AREA, size),
            Point { x: 788., y: 688. }
        );
        // Too big for the area: the top left wins.
        let tiny = Area {
            width: 100.,
            height: 50.,
            composer: None,
        };
        assert_eq!(
            clamp_position(Point { x: 50., y: 50. }, tiny, size),
            Point { x: 12., y: 12. }
        );
    }

    #[test]
    fn a_drag_moves_by_the_pointer_and_stays_inside() {
        let start = frame(100., 100., 160., 320.);

        assert_eq!(
            drag(start, Point { x: 30., y: -20. }, AREA),
            Point { x: 130., y: 80. }
        );
        assert_eq!(
            drag(start, Point { x: 5000., y: 5000. }, AREA),
            Point { x: 828., y: 468. }
        );
    }

    #[test]
    fn a_resize_keeps_the_shape_from_every_edge_and_corner() {
        let start = frame(400., 100., 300., 600.);
        let grow = Point { x: 40., y: 40. };
        let cases = [
            // The right edge grows by the pointer, the left edge stays.
            (Edge::Right, frame(400., 100., 340., 680.)),
            // The left edge follows the pointer, which moved right: smaller.
            (Edge::Left, frame(440., 100., 260., 520.)),
            // The bottom edge grows the height, the width follows.
            (Edge::Bottom, frame(400., 100., 320., 640.)),
            // The top edge moves down: smaller, the bottom stays at 700.
            (Edge::Top, frame(400., 140., 280., 560.)),
            // A corner follows the pointer along the picture's diagonal.
            (Edge::BottomRight, frame(400., 100., 324., 648.)),
            (Edge::TopLeft, frame(424., 148., 276., 552.)),
            (Edge::TopRight, frame(400., 116., 292., 584.)),
            (Edge::BottomLeft, frame(392., 100., 308., 616.)),
        ];
        for (edge, expected) in cases {
            let resized = resize(start, edge, grow, PHONE, AREA);
            assert_eq!(resized, expected, "{edge:?}");
            assert_eq!(resized.width / resized.height, PHONE, "{edge:?}");
        }
    }

    #[test]
    fn a_resize_keeps_the_edges_across_from_the_one_dragged() {
        let start = frame(400., 100., 300., 600.);
        let shrink = Point { x: 40., y: 40. };

        let from_top_left = resize(start, Edge::TopLeft, shrink, PHONE, AREA);
        assert_eq!(from_top_left.x + from_top_left.width, 700.);
        assert_eq!(from_top_left.y + from_top_left.height, 700.);
        let from_bottom_right = resize(start, Edge::BottomRight, shrink, PHONE, AREA);
        assert_eq!((from_bottom_right.x, from_bottom_right.y), (400., 100.));
    }

    #[test]
    fn a_resize_stops_at_the_area_and_at_the_minimum() {
        let start = frame(400., 200., 200., 400.);

        // The bottom can go down to 788, so the height to 588.
        let big = resize(
            start,
            Edge::BottomRight,
            Point { x: 900., y: 900. },
            PHONE,
            AREA,
        );
        assert_eq!(big, frame(400., 200., 294., 588.));
        // At least 240 wide and 150 tall.
        let tall = frame(400., 100., 300., 600.);
        let small = resize(tall, Edge::Right, Point { x: -900., y: 0. }, PHONE, AREA);
        assert_eq!(small, frame(400., 100., 240., 480.));
        let wide = frame(100., 100., 400., 200.);
        let small = resize(wide, Edge::Bottom, Point { x: 0., y: -900. }, 2., AREA);
        assert_eq!(small, frame(100., 100., 300., 150.));
    }

    #[test]
    fn a_new_player_sits_above_the_composer_it_would_cover() {
        assert_eq!(
            layout(&player(None, None), PHONE, WITH_COMPOSER),
            frame(748., 158., 240., 480.)
        );
        let beside = Area {
            composer: Some(Composer {
                left: 100.,
                right: 700.,
                top: 650.,
            }),
            ..WITH_COMPOSER
        };
        assert_eq!(
            layout(&player(None, None), PHONE, beside),
            frame(748., 308., 240., 480.)
        );
    }

    #[test]
    fn a_player_too_tall_for_the_room_above_the_composer_shrinks() {
        let low_room = Area {
            composer: Some(Composer {
                left: 100.,
                right: 900.,
                top: 300.,
            }),
            ..WITH_COMPOSER
        };

        assert_eq!(
            layout(&player(None, None), PHONE, low_room),
            frame(850., 12., 138., 276.)
        );
    }

    #[test]
    fn a_drag_or_resize_stops_at_the_composer() {
        let start = frame(500., 100., 160., 320.);
        assert_eq!(
            drag(start, Point { x: 0., y: 1000. }, WITH_COMPOSER),
            Point { x: 500., y: 318. }
        );
        let start = frame(400., 100., 200., 400.);
        assert_eq!(
            resize(
                start,
                Edge::Bottom,
                Point { x: 0., y: 500. },
                PHONE,
                WITH_COMPOSER
            ),
            frame(400., 100., 269., 538.)
        );
    }

    #[test]
    fn the_card_stays_between_its_smallest_and_the_area_from_every_edge() {
        let starts = [
            (PHONE, frame(400., 100., 300., 600.)),
            (2., frame(300., 200., 400., 200.)),
        ];
        for (aspect, start) in starts {
            for edge in Edge::ALL {
                let far = 5000.;
                let shrunk = resize(start, edge, Point { x: far, y: far }, aspect, AREA);
                let shrunk_other = resize(start, edge, Point { x: -far, y: -far }, aspect, AREA);
                for small in [shrunk, shrunk_other] {
                    assert!(
                        small.width >= MIN_SIZE.width && small.height >= MIN_SIZE.height,
                        "{edge:?} {aspect}: {small:?}"
                    );
                }
                for grown in [shrunk, shrunk_other] {
                    assert!(
                        grown.x >= EDGE_GAP && grown.y >= EDGE_GAP,
                        "{edge:?}: {grown:?}"
                    );
                    assert!(
                        grown.x + grown.width <= AREA.width - EDGE_GAP
                            && grown.y + grown.height <= AREA.height - EDGE_GAP,
                        "{edge:?} {aspect}: {grown:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_saved_size_out_of_bounds_is_brought_back() {
        let tiny = layout(&player(None, Some(10.)), PHONE, AREA);
        assert_eq!(
            tiny.size(),
            Size {
                width: MIN_SIZE.width,
                height: 2. * MIN_SIZE.width,
            }
        );
        let huge = layout(&player(None, Some(5000.)), PHONE, AREA);
        assert_eq!(huge, frame(600., 12., 388., 776.));
    }

    #[test]
    fn a_press_drags_only_past_the_slop() {
        assert!(!past_slop(Point { x: 3., y: 4. }));
        assert!(past_slop(Point { x: 6., y: 0. }));
        assert!(past_slop(Point { x: -4., y: -5. }));
    }

    #[test]
    fn a_resize_the_screen_turned_under_settles_to_the_new_shape() {
        let held = frame(400., 100., 300., 600.);
        assert_eq!(settle(held, Edge::BottomRight, PHONE, PHONE, AREA), None);
        // Turned to landscape while the top left corner was held: the
        // bottom right stays where the resize left it.
        let settled = settle(held, Edge::TopLeft, PHONE, 2., AREA).unwrap();
        assert_eq!(settled.width / settled.height, 2.);
        assert_eq!(settled.x + settled.width, 700.);
        assert_eq!(settled.y + settled.height, 700.);
    }

    #[test]
    fn the_card_rounds_at_least_as_much_as_its_default() {
        assert_eq!(corner_radius(0.), CORNER_RADIUS);
        assert_eq!(corner_radius(30.), 30.);
    }

    #[test]
    fn only_sessions_opened_after_the_first_snapshot_float() {
        let first: HashSet<_> = [(1, "a")].into();
        assert!(opened(None, &first).is_empty());
        let now: HashSet<_> = [(1, "a"), (2, "b")].into();
        assert_eq!(opened(Some(&first), &now), [(2, "b")]);
        assert!(opened(Some(&now), &first).is_empty());
    }

    #[test]
    fn closing_a_live_device_tab_floats_it_with_the_setting_on() {
        assert!(floats_on_close(true, true));
        assert!(!floats_on_close(false, true));
        assert!(!floats_on_close(true, false));
    }

    #[test]
    fn players_whose_source_ended_are_put_away() {
        let mut players = Players::default();
        players.open(1, device("a"));
        players.open(2, device("b"));
        players.open(3, Source::MacApp);
        // Thread 2's device session ended, and thread 3 is gone.
        players.close_where(|thread, source| *thread == 3 || source == &device("b"));

        assert!(players.floats(&1, &device("a")));
        assert!(players.get(&2).is_none());
        assert!(players.get(&3).is_none());
    }

    #[test]
    fn a_source_without_a_shape_is_square() {
        let frame = layout(&player(None, None), 0., AREA);
        assert_eq!(
            frame.size(),
            Size {
                width: 320.,
                height: 320.,
            }
        );
    }
}
