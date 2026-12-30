//! Every frame moves the rows as far as the wheel turned for it.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement, Modifiers,
    MouseButton, ParentElement as _, Pixels, PlatformInput, Render, ScrollDelta, ScrollEvent,
    Styled as _, TestAppContext, VisualTestContext, Window, div, point, px, size,
};

use super::super::{Scroller, ScrollerState};

/// How much lower a row is once its Markdown is parsed, as a long answer is.
const PARSED: Pixels = px(4.);

/// Rows of many heights in a window 400 high, each known by a name that stays
/// as others come in above it.
struct Rows {
    state: Entity<ScrollerState>,
    /// The name of the first row.
    first: usize,
    count: usize,
    /// The rows drawn so far, on screen or for their height alone.
    drawn: Rc<RefCell<HashSet<usize>>>,
    /// Those of them that are parsed.
    parsed: Rc<RefCell<HashSet<usize>>>,
    /// A row that is open, or has more output.
    opened: Option<usize>,
    /// Of something in the rows, whichever shows.
    focus: FocusHandle,
}

impl Render for Rows {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (first, opened, focus) = (self.first, self.opened, self.focus.clone());
        let (drawn, parsed) = (self.drawn.clone(), self.parsed.clone());
        div().size_full().child(
            Scroller::new("rows", self.state.clone(), move |index, _, _| {
                let name = first + index;
                drawn.borrow_mut().insert(name);
                let mut height = px(60. + (name * 7 % 10) as f32 * 45.);
                if !parsed.borrow().contains(&name) {
                    height += PARSED;
                }
                if opened == Some(name) {
                    height += px(50.);
                }
                div().h(height).w_full().track_focus(&focus)
            })
            .size_full(),
        )
    }
}

enum Input {
    /// A wheel or a trackpad, up when positive.
    Wheel(f32),
    /// So many rows that land before the others.
    Page(usize),
}

struct Harness<'a> {
    rows: Entity<Rows>,
    state: Entity<ScrollerState>,
    cx: &'a mut VisualTestContext,
}

/// Forty rows, named from 1000 on, at their end, with those in view parsed.
fn open(cx: &mut TestAppContext) -> Harness<'_> {
    cx.update(gpui_kit::component::init);
    let (rows, cx) = cx.add_window_view(|_, cx| Rows {
        state: cx.new(|cx| ScrollerState::new(40, cx)),
        first: 1000,
        count: 40,
        drawn: Rc::default(),
        parsed: Rc::default(),
        opened: None,
        focus: cx.focus_handle(),
    });
    cx.simulate_resize(size(px(600.), px(400.)));
    cx.run_until_parked();
    let state = rows.read_with(cx, |rows, _| rows.state.clone());
    let mut list = Harness { rows, state, cx };
    list.settle();
    list
}

impl Harness<'_> {
    fn draw(&mut self) {
        self.frame(&[]);
    }

    /// Draws the rows in view and those near it until they are parsed.
    fn settle(&mut self) {
        for _ in 0..2 {
            self.draw();
            self.parse();
        }
        self.draw();
    }

    /// Parses what was drawn, which tells the list nothing.
    fn parse(&mut self) {
        self.rows.read_with(self.cx, |rows, _| {
            rows.parsed.borrow_mut().extend(rows.drawn.borrow().iter());
        });
    }

    /// Draws one frame, in which all of `inputs` came before the layout.
    fn frame(&mut self, inputs: &[Input]) {
        self.cx.update(|window, cx| {
            for input in inputs {
                match *input {
                    Input::Wheel(distance) => {
                        let event = PlatformInput::Scroll(ScrollEvent {
                            position: point(px(300.), px(200.)),
                            delta: ScrollDelta::Pixels(point(px(0.), px(distance))),
                            ..Default::default()
                        });
                        window.dispatch_event(event, cx);
                    }
                    Input::Page(count) => self.rows.update(cx, |rows, cx| {
                        rows.first -= count;
                        rows.count += count;
                        rows.state
                            .update(cx, |state, cx| state.splice(0..0, count, cx));
                    }),
                }
            }
            self.rows.update(cx, |_, cx| cx.notify());
        });
        self.cx.run_until_parked();
    }

    /// Where each row in view starts and ends, by its name.
    fn places(&mut self) -> Vec<(usize, Pixels, Pixels)> {
        self.rows.read_with(self.cx, |rows, cx| {
            let state = rows.state.read(cx);
            (state.logical_scroll_top().item_ix..rows.count)
                .map_while(|index| Some((rows.first + index, state.item_bounds(index)?)))
                .take_while(|(_, bounds)| bounds.top() < px(400.))
                .map(|(name, bounds)| (name, bounds.top(), bounds.bottom()))
                .collect()
        })
    }

    /// Whether the first or the last row is where the list ends.
    fn at_an_end(&mut self) -> bool {
        self.state.read_with(self.cx, |state, _| {
            let top = state.logical_scroll_top();
            let at_start = top.item_ix == 0 && top.offset_in_item <= px(0.);
            at_start || !state.is_scrolled_up()
        })
    }
}

/// How far the first row that shows in both frames went down. Its end tells on
/// the way up, where the reader sees the end of it first and the room above it
/// goes as others come in, and its start on the way down.
fn moved(
    before: &[(usize, Pixels, Pixels)],
    after: &[(usize, Pixels, Pixels)],
    up: bool,
) -> Pixels {
    let both = before.iter().find_map(|(name, start, end)| {
        let (_, later_start, later_end) = after.iter().find(|(known, ..)| known == name)?;
        Some(if up {
            *later_end - *end
        } else {
            *later_start - *start
        })
    });
    both.expect("a row shows in both frames")
}

// The conversation went 3 to 4 pixels less than the wheel turned in the frame
// that reached a long answer. The answer had been measured ahead of time, while
// it was parsed, and was lower by the time it came into view (#1736).
#[gpui_kit::test]
fn every_frame_goes_as_far_as_the_wheel_turned(cx: &mut TestAppContext) {
    // Rows are measured several frames before they come into view, one frame
    // before, or, where a page lands with the reader at the top, only then.
    for speed in [30., 120., 300., 390.] {
        for redrawn in [false, true] {
            let mut list = open(cx);
            let (mut frame, mut at_an_end) = (0, false);
            for direction in [1., -1.] {
                let mut to_land = if direction > 0. { 12 } else { 0 };
                while !at_an_end || to_land > 0 || frame == 0 {
                    frame += 1;
                    let before = list.places();
                    let distance = speed * direction;
                    let half = || Input::Wheel(distance / 2.);
                    // Pages land in the midst of the wheel's events.
                    let lands = to_land > 0 && (at_an_end || frame % 7 == 0);
                    if lands {
                        to_land -= 1;
                        list.frame(&[half(), Input::Page(4), half()]);
                    } else {
                        list.frame(&[half(), half()]);
                    }
                    at_an_end = list.at_an_end();
                    if !at_an_end {
                        let after = list.places();
                        let moved = moved(&before, &after, direction > 0.);
                        assert!(
                            (moved - px(distance)).abs() < px(0.01),
                            "{moved:?} for {distance} in frame {frame}, landed {lands}, \
                             redrawn {redrawn}, {before:?} to {after:?}"
                        );
                    }
                    list.parse();
                    if redrawn {
                        // The parsed text asks for a frame of its own.
                        list.draw();
                    }
                }
                at_an_end = false;
                // On the way back the rows are met for the first time again.
                list.rows.read_with(list.cx, |rows, _| {
                    rows.drawn.borrow_mut().clear();
                    rows.parsed.borrow_mut().clear();
                });
                list.settle();
            }
        }
    }
}

// The room above the first row goes with it, which the reader who turned back
// just then saw as a jump of 8px.
#[gpui_kit::test]
fn a_page_that_lands_as_the_reader_turns_back_moves_nothing(cx: &mut TestAppContext) {
    let mut list = open(cx);
    list.state.update(list.cx, |state, cx| {
        state.scroll_to_item(0, cx);
        state.scroll_by(px(20.), cx);
    });
    list.settle();
    let before = list.places();
    list.frame(&[Input::Wheel(-10.), Input::Page(10), Input::Wheel(-10.)]);
    let after = list.places();
    // By their ends, since the room is above them.
    assert_eq!(moved(&before, &after, true), px(-20.));
}

// The end of a row that comes into view stays in place while it is parsed. What
// the row does after that must not move what the reader looks at.
#[gpui_kit::test]
fn a_row_that_opens_or_goes_on_growing_at_the_top_grows_down(cx: &mut TestAppContext) {
    for grows in ["pressed", "typed", "told"] {
        let mut list = open(cx);
        // Up into a row, until only its end shows.
        let top = |list: &mut Harness| {
            (list.state).read_with(list.cx, |state, _| state.logical_scroll_top())
        };
        let from = top(&mut list).item_ix;
        while top(&mut list).item_ix == from {
            list.frame(&[Input::Wheel(20.)]);
        }
        list.settle();
        let place = top(&mut list);
        assert!(place.offset_in_item > px(0.));

        match grows {
            // A step, which Enter opens too.
            "pressed" => {
                let step = point(px(300.), px(5.));
                (list.cx).simulate_mouse_down(step, MouseButton::Left, Modifiers::default());
                (list.cx).simulate_mouse_up(step, MouseButton::Left, Modifiers::default());
            }
            "typed" => {
                let focus = list.rows.read_with(list.cx, |rows, _| rows.focus.clone());
                (list.cx).update(|window, cx| focus.focus(window, cx));
                list.draw();
                list.cx.simulate_keystrokes("enter");
            }
            // The output of a command that runs.
            _ => list.state.update(list.cx, |state, cx| {
                assert!(state.remeasure_items(place.item_ix..place.item_ix + 1, cx));
            }),
        }
        list.rows.update(list.cx, |rows, _| {
            rows.opened = Some(rows.first + place.item_ix);
        });
        list.draw();
        assert_eq!(top(&mut list), place, "{grows}");
    }
}
