use super::*;
use crate::mini_player::{Composer, Left, Player, Source, drag, layout};
use crate::testing::fakes::key;

const AREA: Area = Area {
    width: 1000.,
    height: 800.,
    composer: None,
};
/// A composer in the middle of a wide area, with the card free to reach down beside it.
const WIDE: Area = Area {
    width: 1400.,
    height: 800.,
    composer: Some(Composer {
        left: 300.,
        right: 1100.,
        top: 650.,
    }),
};
/// A conversation beside a wide panel.
const NARROW: Area = Area {
    width: 360.,
    height: 800.,
    composer: Some(Composer {
        left: 12.,
        right: 348.,
        top: 650.,
    }),
};
const PHONE: f32 = 0.5;
const SIDEWAYS: f32 = 2.;

/// What an emulator's remote takes: the grip, six buttons, the menu and close.
fn remote(area: Area) -> Size {
    size(9, area)
}

fn frame(x: f32, y: f32, width: f32, height: f32) -> Frame {
    Frame {
        x,
        y,
        width,
        height,
    }
}

/// The card the user left `at`, before it gives way to its remote.
fn laid_out(at: Option<Left>, aspect: f32, area: Area) -> Frame {
    let mut players = crate::mini_player::Players::default();
    players.open(1, Source::Device(key("phone")));
    if let Some(at) = at {
        players.place(&1, at);
    }
    let player: &Player = players.get(&1).unwrap();
    layout(player, aspect, area)
}

/// That card with its remote.
fn placed(at: Option<Left>, aspect: f32, area: Area) -> Placed {
    let card = laid_out(at, aspect, area);
    place(card, aspect, area, remote(area), Side::Right)
}

/// What holds wherever the two stand.
fn check(placed: Placed, aspect: f32, area: Area, what: &str) {
    let Placed { card, remote, side } = placed;
    let gap = match side {
        Side::Right => remote.x - card.right(),
        Side::Left => card.x - remote.right(),
    };
    assert!((gap - GAP).abs() < 0.01, "{what}: {placed:?}");
    for frame in [card, remote] {
        let (least, most) = (EDGE_GAP - ROUNDING, area.width - EDGE_GAP + ROUNDING);
        assert!(
            frame.x >= least && frame.y >= EDGE_GAP && frame.right() <= most,
            "{what}: {placed:?}"
        );
        let floor = area.floor(frame.x, frame.width);
        let clear = floor - EDGE_GAP + ROUNDING;
        assert!(frame.bottom() <= clear, "{what}: {placed:?}");
    }
    let shape = card.width / aspect;
    assert!((card.height - shape).abs() <= 0.5, "{what}: {placed:?}");
}

#[test]
fn it_stands_right_of_the_card_and_left_where_there_is_no_room() {
    let middle = Left::At(Point { x: 300., y: 100. });
    let right = placed(Some(middle), PHONE, AREA);
    assert_eq!(right.card, frame(300., 100., 240., 480.));
    assert_eq!(right.side, Side::Right);
    assert_eq!(right.remote.x, 548.);
    // In the middle of the card's height.
    assert_eq!(right.remote.y + right.remote.height / 2., 340.);

    // A new card opens at the right edge, and stays there.
    let left = placed(None, PHONE, AREA);
    assert_eq!(left.card, frame(748., 308., 240., 480.));
    assert_eq!(left.side, Side::Left);
    check(left, PHONE, AREA, "new");
}

#[test]
fn it_keeps_its_size_beside_the_smallest_card_and_one_that_lies_on_its_side() {
    let whole = remote(AREA);
    assert_eq!(whole.width, 46.);
    for (at, width) in [(100., 240.), (500., 300.), (688., 300.)] {
        for y in [12., 300., 638.] {
            let left = Left::Resized(frame(at, y, width, width / SIDEWAYS));
            let placed = placed(Some(left), SIDEWAYS, AREA);
            check(placed, SIDEWAYS, AREA, "sideways");
            assert_eq!(placed.remote.size(), whole);
            // It is longer than the card, and next to all of it.
            assert!(placed.remote.y <= placed.card.y);
            assert!(placed.remote.bottom() >= placed.card.bottom());
            // The card stays where it was.
            assert_eq!((placed.card.x, placed.card.y), (at, y));
        }
    }
}

#[test]
fn a_card_in_a_narrow_area_gives_way_to_it() {
    for x in [0., 40., 60., 90., 400.] {
        for width in [240., 320.] {
            let left = Left::Resized(frame(x, 100., width, width / PHONE));
            check(placed(Some(left), PHONE, NARROW), PHONE, NARROW, "narrow");
        }
    }
    // It moves no more than it has to, to the side that is closer.
    let moved = |x: f32| placed(Some(Left::At(Point { x, y: 100. })), PHONE, NARROW);
    assert_eq!((moved(54.).card.x, moved(54.).side), (54., Side::Right));
    assert_eq!((moved(56.).card.x, moved(56.).side), (54., Side::Right));
    assert_eq!((moved(64.).card.x, moved(64.).side), (66., Side::Left));
    // One too wide for the two to fit gets smaller.
    let narrower = Area {
        width: 300.,
        composer: None,
        ..NARROW
    };
    let shrunk = placed(None, PHONE, narrower);
    check(shrunk, PHONE, narrower, "narrower");
    assert_eq!(shrunk.card.width, 300. - 24. - GAP - 46.);
}

#[test]
fn it_stays_above_the_composer_that_the_card_reaches_down_beside() {
    // The card fits between the composer and the edge, and the remote does not.
    let tall = placed(None, PHONE, WIDE);
    check(tall, PHONE, WIDE, "tall");
    assert_eq!(tall.card.bottom(), 788.);
    assert!(tall.side == Side::Left && tall.remote.right() > 1100. - 46.);
    // A low card comes up with it, as the remote would be far over it.
    let higher = Area {
        composer: Some(Composer {
            top: 420.,
            ..WIDE.composer.unwrap()
        }),
        ..WIDE
    };
    let card = Left::Resized(frame(1120., 640., 268., 134.));
    let low = placed(Some(card), SIDEWAYS, higher);
    check(low, SIDEWAYS, higher, "low");
    assert!(low.card.bottom() <= low.remote.bottom());
}

#[test]
fn it_has_more_columns_where_the_room_is_too_low_for_one() {
    assert_eq!(size(9, AREA), remote(AREA));
    for height in [310., 240., 150., 90.] {
        let low = Area { height, ..AREA };
        let size = remote(low);
        assert!(size.height <= height - 2. * EDGE_GAP, "{height}: {size:?}");
        assert!(size.width > 46.);
        check(placed(None, PHONE, low), PHONE, low, "low");
    }
}

#[test]
fn it_stays_on_the_side_that_the_user_holds_it_by_while_that_has_room() {
    let card = frame(300., 100., 240., 480.);
    let size = remote(AREA);
    let held = place(card, PHONE, AREA, size, Side::Left);
    assert_eq!((held.side, held.card), (Side::Left, card));
    let start = frame(300., 100., 240., 480.);
    let to = drag(start, Point { x: -290., y: 0. }, AREA);
    let held = place(Frame::at(to, start.size()), PHONE, AREA, size, Side::Left);
    assert_eq!(held.side, Side::Right);
}

#[test]
fn it_comes_on_the_side_that_the_pointer_came_in_by() {
    let card = frame(300., 100., 240., 480.);
    let (left, right) = (Side::Left, Side::Right);
    for (from, to, side) in [
        // By an edge, and by either half of the top and of the bottom.
        ((280., 300.), (310., 300.), left),
        ((560., 300.), (530., 300.), right),
        ((340., 80.), (340., 110.), left),
        ((500., 80.), (500., 110.), right),
        ((340., 600.), (340., 570.), left),
        ((500., 600.), (500., 570.), right),
        // A quick one is past the middle by the time it is seen.
        ((200., 300.), (500., 300.), left),
        ((640., 300.), (340., 300.), right),
        // Slanting over a corner it crosses the top, and not the line of the side.
        ((590., 40.), (340., 340.), right),
        ((250., 40.), (500., 340.), left),
    ] {
        let point = |(x, y)| Point { x, y };
        let came = entered(card, Some(point(from)), point(to));
        assert_eq!(came, side, "{from:?} to {to:?}");
    }
    // A card that opens under the pointer has it where it is.
    for (x, side) in [(301., left), (419., left), (420., right), (539., right)] {
        let at = Point { x, y: 300. };
        assert_eq!(entered(card, None, at), side, "{x}");
        let inside = Some(Point { x: 420., y: 200. });
        assert_eq!(entered(card, inside, at), side, "{x}");
    }
}

#[test]
fn the_card_is_at_one_place_whichever_side_it_comes_on() {
    let narrower = Area {
        width: 300.,
        composer: None,
        ..NARROW
    };
    let low = Area {
        height: 150.,
        ..AREA
    };
    let long_draft = Area {
        height: 700.,
        composer: Some(Composer {
            left: 300.,
            right: 1130.,
            top: 400.,
        }),
        ..WIDE
    };
    // A screen with more than one pixel to a point has places between two whole ones.
    let between = |area: Area, part: f32| Area {
        width: area.width + part,
        height: area.height + part,
        composer: area.composer.map(|composer| Composer {
            left: composer.left + part,
            right: composer.right - part,
            top: composer.top + part,
        }),
    };
    let areas = [AREA, WIDE, NARROW, narrower, low, long_draft];
    for area in areas.map(|area| [0., 0.2, 0.5, 0.6, 0.8].map(|part| between(area, part))) {
        for (area, aspect) in area.into_iter().flat_map(|area| [(area, 0.46), (area, 2.)]) {
            for (step, y) in (0..=(area.width as i32 / 7)).flat_map(|x| [(x, 100.), (x, 900.)]) {
                let x = step as f32 * 7.;
                let card = laid_out(Some(Left::At(Point { x, y })), aspect, area);
                let both = Both::new(card, aspect, area, remote(area));
                for side in [Side::Left, Side::Right] {
                    let placed = both.on(side);
                    let what = format!("{card:?} {side:?} in {area:?}");
                    assert_eq!(placed.card, both.card(), "{what}");
                    check(placed, aspect, area, &what);
                    // The other side is only for where this one has no room.
                    let room = stand(placed.card, side, area, remote(area));
                    assert_eq!(placed.side == side, room.is_some(), "{what}");
                }
            }
        }
    }
}

#[test]
fn a_resize_stops_where_the_remote_would_lose_its_room() {
    let size = remote(NARROW);
    let start = frame(12., 100., 240., 480.);
    for (edge, x) in [(Edge::Right, 900.), (Edge::BottomRight, 900.)] {
        let grown = resize(start, edge, Point { x, y: 0. }, PHONE, NARROW, size);
        assert_eq!(grown.x, 12., "{edge:?}");
        let placed = place(grown, PHONE, NARROW, size, Side::Right);
        // Nothing is left to give way for, so the card stays under the pointer.
        assert_eq!(placed.card, grown, "{edge:?}");
        check(placed, PHONE, NARROW, "grown");
    }
    // With room for both it goes as far as it does without one.
    let start = frame(300., 100., 240., 480.);
    for edge in Edge::ALL {
        for by in [-900., 60., 900.] {
            let delta = Point { x: by, y: by };
            let free = mini_player::resize(start, edge, delta, PHONE, AREA);
            let beside = resize(start, edge, delta, PHONE, AREA, size);
            assert_eq!(beside, free, "{edge:?} {by}");
        }
    }
}

fn holds(ground: &[Frame], x: f32, y: f32) -> bool {
    ground.iter().any(|frame| frame.contains(Point { x, y }))
}

#[test]
fn the_pointer_gets_from_the_card_to_the_remote_and_leaves_both() {
    for (aspect, x) in [(PHONE, 300.), (PHONE, 748.), (SIDEWAYS, 300.)] {
        let placed = placed(Some(Left::At(Point { x, y: 200. })), aspect, AREA);
        let Placed { card, remote, side } = placed;
        let shown = placed.ground(true);
        // From each corner of the card straight to each end of the remote.
        let (from, to) = match side {
            Side::Right => (card.right(), remote.x),
            Side::Left => (card.x, remote.right()),
        };
        for start in [card.y, card.bottom() - 1.] {
            for end in [remote.y, remote.bottom() - 1.] {
                for step in 0..=40 {
                    let part = step as f32 / 40.;
                    let at = (from + (to - from) * part, start + (end - start) * part);
                    assert!(holds(&shown, at.0, at.1), "{placed:?} lets go at {at:?}");
                }
            }
        }
        let past = match side {
            Side::Right => remote.right() + 1.,
            Side::Left => remote.x - 1.,
        };
        assert!(!holds(&shown, past, remote.y + 20.));
        assert!(!holds(&shown, card.x + 20., card.bottom() + 20.));

        // Where it is away only the card brings it back, so it takes nothing of
        // what is under it.
        let away = placed.ground(false);
        assert!(holds(&away, card.x + 5., card.y + 5.));
        assert!(!holds(&away, remote.x + 20., remote.y + 20.));
    }
}
