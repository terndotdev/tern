//! How a flow is framed, moved and zoomed.

use super::super::layout::Point;
use super::{Extent, Map, READABLE, Room, Viewport, Zoom};

/// What the controls take of the height.
const CONTROLS: f32 = 40.;

/// What the map takes of the lower right corner.
const ON_MAP: Extent = Extent {
    width: 300.,
    height: 70.,
};

fn extent(width: f32, height: f32) -> Extent {
    Extent { width, height }
}

fn at(x: f32, y: f32) -> Point {
    Point { x, y }
}

/// A flow of `full` on a page with 1000 by 600 for it.
fn on_page(full: Extent) -> Viewport {
    within(full, extent(1000., 600.))
}

fn within(full: Extent, most: Extent) -> Viewport {
    let room = Room {
        most,
        step: 100.,
        controls: CONTROLS,
        map: ON_MAP,
    };
    Viewport::new(full, room, Zoom::Opening)
}

/// One that is far too long for the page, of one step above the other.
fn long() -> Viewport {
    on_page(extent(4000., 100.))
}

#[test]
fn a_flow_that_fits_shows_whole_without_controls() {
    let short = on_page(extent(400., 100.));
    assert_eq!(short.scale(), 1.);
    assert!(!short.zooms() && !short.moves());
    // It is in the middle of all the room there is.
    assert_eq!(short.frame(), extent(1000., 600.));
    assert_eq!(short.origin(), at(300., 250.));
    // Nothing the user did to another size of the page changes that.
    assert_eq!(short.zoomed(Zoom::At(2.)).scale(), 1.);

    // The controls take nothing of a flow that needs none.
    let wide = on_page(extent(900., 590.));
    assert_eq!(wide.frame(), extent(1000., 600.));
    assert_eq!((wide.scale(), wide.zooms()), (1., false));
}

#[test]
fn a_flow_is_made_a_little_smaller_to_show_whole() {
    let nearly = on_page(extent(1050., 100.));
    assert!((nearly.scale() - 1000. / 1050.).abs() < 0.001);
    assert!(!nearly.zooms() && !nearly.moves());
    assert!(nearly.content().width <= 1000.5);
    // In the height as well.
    let high = on_page(extent(500., 640.));
    assert!((high.scale() - 600. / 640.).abs() < 0.001);
    assert!(!high.zooms());
}

#[test]
fn a_flow_never_opens_too_small_to_read() {
    for full in [
        extent(1200., 100.),
        extent(4000., 100.),
        extent(500., 2000.),
        extent(4000., 2000.),
        // The one way would be readable, the other not.
        extent(4000., 620.),
    ] {
        for most in [
            extent(1000., 600.),
            extent(300., 200.),
            extent(1., 1.),
            extent(-20., -5.),
        ] {
            let flow = within(full, most);
            assert!(
                flow.scale() >= READABLE,
                "{full:?} in {most:?}: {}",
                flow.scale()
            );
            assert!(flow.zooms() && flow.moves(), "{full:?} in {most:?}");
            let frame = flow.frame();
            assert!(frame.width <= most.width.max(1.) && frame.height <= most.height.max(1.));
        }
    }
}

#[test]
fn a_long_flow_has_a_frame_with_room_for_its_controls_and_its_map() {
    // One row is in the middle of the room over the map.
    let flow = long();
    assert_eq!(flow.frame(), extent(1000., 600. - CONTROLS));
    assert!(flow.has_map());
    assert_eq!(
        flow.origin(),
        at(0., (600. - CONTROLS - ON_MAP.height - 100.) / 2.)
    );
    let large = on_page(extent(4000., 2000.));
    assert_eq!(large.frame(), extent(1000., 600. - CONTROLS));
    // The end of a high one can be moved out from under the map.
    let end = large.within(at(0., 9000.)).y + large.frame().height;
    assert_eq!(end, 2000. + ON_MAP.height);
    // On a low page, a step has nothing over it.
    let low = within(extent(4000., 2000.), extent(1000., 200.));
    assert_eq!(low.frame().height, 200. - CONTROLS);
    assert!(low.moves() && !low.has_map());
    assert_eq!(low.content(), extent(4000., 2000.));
}

#[test]
fn the_frame_stays_while_the_flow_is_zoomed() {
    let opened = on_page(extent(4000., 2000.));
    for zoom in [Zoom::Whole, Zoom::At(0.5), Zoom::At(2.)] {
        assert_eq!(opened.zoomed(zoom).frame(), opened.frame());
    }
    // Smaller than the frame, the flow is in its middle, where the map is not.
    let whole = long().zoomed(Zoom::Whole);
    assert_eq!(whole.scale(), 0.25);
    assert!(!whole.moves() && !whole.has_map());
    assert_eq!(whole.content(), whole.frame());
    assert_eq!(whole.origin(), at(0., (600. - CONTROLS - 25.) / 2.));
    // Half as large, a part is out of sight, and the map is back.
    let half = long().zoomed(Zoom::At(0.5));
    assert!(half.has_map());
    let over_map = 600. - CONTROLS - ON_MAP.height;
    assert_eq!(half.origin(), at(0., (over_map - 50.) / 2.));
}

#[test]
fn the_zoom_goes_up_and_down_in_steps_and_ends() {
    let mut flow = on_page(extent(6000., 100.));
    let mut scales = Vec::new();
    while let Some(zoom) = flow.smaller() {
        flow = flow.zoomed(zoom);
        scales.push(flow.scale());
    }
    assert_eq!(scales, [0.75, 0.5, 0.25]);
    // All of it is smaller still, from where the steps go up again.
    let whole = flow.zoomed(Zoom::Whole);
    assert!(whole.scale() < 0.25 && whole.smaller().is_none());
    assert_eq!(whole.larger(), Some(Zoom::At(0.25)));
    let mut scales = Vec::new();
    while let Some(zoom) = flow.larger() {
        flow = flow.zoomed(zoom);
        scales.push(flow.scale());
    }
    assert_eq!(scales, [0.5, 0.75, 1., 1.25, 1.5, 2.]);
    // A pinch ends there too, and between all of it and the smallest step.
    assert_eq!(flow.times(3.), Zoom::At(2.));
    assert_eq!(whole.times(0.1), Zoom::At(whole.scale()));
    assert_eq!(long().times(1.1), Zoom::At(1.1));
}

#[test]
fn what_is_under_the_pointer_stays_there_while_it_zooms() {
    let before = on_page(extent(4000., 2000.));
    let (from, pointer) = (at(800., 300.), at(250., 400.));
    let after = before.zoomed(Zoom::At(1.5));
    let to = after.keep(&before, from, pointer);
    assert_eq!(after.origin(), at(0., 0.));
    // The same part of the flow, one and a half times as far from its start.
    assert_eq!(to.x + pointer.x, (from.x + pointer.x) * 1.5);
    assert_eq!(to.y + pointer.y, (from.y + pointer.y) * 1.5);
    // Back again, it is where it was.
    assert_eq!(before.keep(&after, to, pointer), from);
    // It never leaves more empty than the flow has around it.
    let small = before.zoomed(Zoom::At(0.5));
    assert_eq!(small.keep(&before, at(0., 0.), at(900., 500.)), at(0., 0.));
}

#[test]
fn a_flow_moves_no_further_than_it_goes() {
    let flow = long();
    assert_eq!(flow.within(at(-50., 20.)), at(0., 0.));
    assert_eq!(flow.within(at(9000., -20.)), at(3000., 0.));
}

#[test]
fn a_step_is_brought_into_the_frame_with_what_is_beside_it() {
    let flow = long();
    let step = extent(200., 60.);
    let reveal = |from: f32, x: f32| flow.reveal(at(from, 0.), at(x, 20.), step, 60.).x;
    // One in view leaves the flow where it is.
    assert_eq!(reveal(500., 900.), 500.);
    // One to the right comes in at the right, one to the left at the left.
    assert_eq!(reveal(500., 1400.), 1400. + 200. + 60. - 1000.);
    assert_eq!(reveal(500., 400.), 340.);
    // The first and the last have nothing beside them.
    assert_eq!(reveal(500., 10.), 0.);
    assert_eq!(reveal(500., 3790.), 3000.);

    // Over the map a step comes in higher than beside it.
    let large = on_page(extent(4000., 2000.));
    let reveal = |x: f32| large.reveal(at(0., 0.), at(x, 900.), step, 0.).y;
    let beside = 900. + 60. - large.frame().height;
    // It ends 10px before the map, or 10px over it.
    let start = 1000. - ON_MAP.width - step.width;
    assert_eq!(reveal(start - 10.), beside);
    assert_eq!(reveal(start + 10.), beside + ON_MAP.height);

    // In a frame narrower than a step, it starts where the step does.
    let narrow = within(extent(4000., 100.), extent(150., 600.));
    let shown = narrow.reveal(at(0., 0.), at(1000., 20.), step, 60.);
    assert_eq!(shown.x, 1000.);
}

/// The most and the least that a map is large.
const MOST: Extent = Extent {
    width: 300.,
    height: 120.,
};
const LEAST: Extent = Extent {
    width: 72.,
    height: 44.,
};

fn map_of(full: Extent) -> Map {
    Map::new(full, MOST, LEAST)
}

fn close(one: f32, other: f32) -> bool {
    (one - other).abs() < 0.01
}

#[test]
fn a_map_has_the_shape_of_its_flow_on_a_card_that_is_never_a_line() {
    for full in [
        // A row of steps, branches in rounds, and a list of threads.
        extent(3600., 130.),
        extent(5800., 350.),
        extent(1000., 1500.),
        extent(500., 9000.),
        // One that is only a little too large has a small map.
        extent(1200., 100.),
    ] {
        let map = map_of(full);
        let size = map.size();
        assert!(size.width <= MOST.width + 0.01 && size.height <= MOST.height + 0.01);
        assert!(size.width >= LEAST.width && size.height >= LEAST.height);
        // As far from the one side as from the other.
        let (start, end) = (
            map.on_map(at(0., 0.)),
            map.on_map(at(full.width, full.height)),
        );
        assert!(
            start.x >= -0.01 && close(start.x, size.width - end.x),
            "{full:?}"
        );
        assert!(
            start.y >= -0.01 && close(start.y, size.height - end.y),
            "{full:?}"
        );
        let (across, down) = (end.x - start.x, end.y - start.y);
        assert!(close(across / full.width, map.scale()) && close(down / full.height, map.scale()));
    }
    assert!(close(map_of(extent(3600., 130.)).size().width, MOST.width));
    assert!(map_of(extent(1200., 100.)).size().width < 200.);
}

#[test]
fn a_map_tells_what_is_in_the_frame() {
    let flow = long();
    let map = map_of(extent(4000., 100.));
    // A quarter of the flow shows, with what is over and under it. That ends
    // with the map.
    let (corner, seen) = map.seen(&flow, at(0., 0.));
    assert!(close(corner.x, 0.) && close(seen.width, 75.));
    assert!(close(corner.y, map.on_map(at(0., -flow.origin().y)).y));
    assert!(close(corner.y + seen.height, map.size().height));
    // At its end, that quarter is the last one, however far it was moved.
    let (corner, seen) = map.seen(&flow, at(9000., 0.));
    assert!(close(corner.x + seen.width, 300.) && close(seen.width, 75.));
    // Twice as large, half as much shows.
    let (_, seen) = map.seen(&flow.zoomed(Zoom::At(2.)), at(0., 0.));
    assert!(close(seen.width, 37.5));
    // What is around a small flow ends with the map.
    let (corner, seen) = map.seen(&flow.zoomed(Zoom::At(0.26)), at(0., 0.));
    assert!(corner.y >= 0. && corner.y + seen.height <= map.size().height + 0.01);

    // What shows of a high one has the shape of the frame.
    let full = extent(4000., 2000.);
    let (flow, map) = (on_page(full), map_of(full));
    let (corner, seen) = map.seen(&flow, at(500., 300.));
    let part = map.scale();
    assert!(close(corner.x, 500. * part) && close(corner.y, 300. * part));
    let frame = flow.frame();
    assert!(close(seen.width, frame.width * part) && close(seen.height, frame.height * part));
}

#[test]
fn a_place_on_the_map_comes_to_the_middle_of_the_frame() {
    let full = extent(4000., 2000.);
    let map = map_of(full);
    for zoom in [Zoom::Opening, Zoom::At(0.5), Zoom::At(2.)] {
        let flow = on_page(full).zoomed(zoom);
        let on = at(map.size().width / 2., map.size().height * 0.6);
        let to = map.center(&flow, on);
        // In the middle of what the map does not cover.
        let place = |flow_at: f32| flow_at / flow.scale() * map.scale();
        assert!(close(place(to.x + 500.), on.x), "{zoom:?}");
        let middle = (flow.frame().height - ON_MAP.height) / 2.;
        assert!(close(place(to.y + middle), on.y), "{zoom:?}");
        // A place at the edge, or past it, takes the flow to its end.
        assert_eq!(map.center(&flow, at(-40., -5.)), at(0., 0.));
        assert_eq!(map.center(&flow, at(900., 900.)), flow.last());
    }
}
