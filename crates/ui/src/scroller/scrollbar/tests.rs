//! The scrollbar of a list that holds only the end of a whole.

use std::cell::RefCell;
use std::rc::Rc;

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::component::scroll::ScrollbarHandle as _;
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Pixels, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px, size,
};

use super::super::{Scroller, ScrollerState};
use super::ScrollbarMoves;

const TURNS: usize = 80;

/// A thread of [`TURNS`] questions with their answers, the last of them in a
/// list 600 high.
struct Thread {
    state: Entity<ScrollerState>,
    /// The first question loaded.
    first: usize,
    turns: usize,
    /// How high the newest answer is, once it grows.
    newest: Pixels,
}

/// Answers from two lines to several screens, some of them far higher than
/// the others.
fn answer(turn: usize) -> Pixels {
    match turn % 17 {
        5 => px(6000.),
        n => px(60. + (n * 7 % 10) as f32 * 90.),
    }
}

impl Render for Thread {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (first, last, newest) = (self.first, self.turns - 1, self.newest);
        let height = move |row: usize| match first + row / 2 {
            _ if row.is_multiple_of(2) => px(70.),
            turn if turn == last && newest > px(0.) => newest,
            turn => answer(turn),
        };
        div().size_full().child(
            Scroller::new("rows", self.state.clone(), move |row, window, _| {
                // A narrow window wraps the text into more lines.
                let wraps = px(600.) / window.viewport_size().width;
                div().h(height(row) * wraps).w_full()
            })
            // Some are a third too high and some a third too low.
            .estimate_heights(move |row| {
                let height = height(row) * [0.7, 1., 1.3][row % 3];
                Box::new(move |width| height * (px(600.) / width))
            })
            .size_full(),
        )
    }
}

struct Harness<'a> {
    thread: Entity<Thread>,
    state: Entity<ScrollerState>,
    handle: ScrollbarMoves,
    /// Whether the last frame was drawn after another page was asked for.
    asked: Rc<RefCell<usize>>,
    cx: &'a mut VisualTestContext,
}

fn open(cx: &mut TestAppContext) -> Harness<'_> {
    cx.update(gpui_kit::component::init);
    let (thread, cx) = cx.add_window_view(|_, cx| Thread {
        state: cx.new(|cx| ScrollerState::new(0, cx)),
        first: TURNS - 10,
        turns: TURNS,
        newest: px(0.),
    });
    let state = thread.read_with(cx, |thread, _| thread.state.clone());
    state.update(cx, |state, cx| {
        state.splice(0..0, 20, cx);
        state.set_parts(TURNS - 10, 10);
    });
    cx.simulate_resize(size(px(600.), px(600.)));
    let handle = state.read_with(cx, |state, _| ScrollbarMoves::of(state));
    let mut harness = Harness {
        thread,
        state,
        handle,
        asked: Rc::default(),
        cx,
    };
    harness.draw();
    harness
}

impl Harness<'_> {
    fn draw(&mut self) {
        self.thread.update(self.cx, |_, cx| cx.notify());
        self.cx.run_until_parked();
    }

    /// How far down its track the thumb is, and how long it is.
    fn thumb(&self) -> (f32, f32) {
        let height = self.handle.viewport_bounds().size.height;
        let extent = self.handle.content_size().height - height;
        let length = (height * (height / (height + extent))).max(px(48.));
        (-self.handle.offset().y / extent, length.into())
    }

    /// The turn at the top of the view, counted in the whole thread, with how
    /// far through it the reader is.
    fn reading(&mut self) -> f32 {
        let first = self.thread.read_with(self.cx, |thread, _| thread.first);
        self.state.read_with(self.cx, |state, _| {
            let top = state.logical_scroll_top();
            let row = state.item_bounds(top.item_ix).map(|b| b.size.height);
            let through = top.offset_in_item / row.unwrap_or(px(1.));
            first as f32 + (top.item_ix as f32 + through) / 2.
        })
    }

    fn asks(&mut self) -> bool {
        let asks = self
            .state
            .read_with(self.cx, |state, _| state.take_older_request());
        asks && self.thread.read_with(self.cx, |thread, _| thread.first > 0)
    }

    /// Lands the page before the rows.
    fn land(&mut self) {
        *self.asked.borrow_mut() += 1;
        let (count, above, held) = self.thread.update(self.cx, |thread, _| {
            let count = thread.first.min(20);
            thread.first -= count;
            (count, thread.first, thread.turns - thread.first)
        });
        self.state.update(self.cx, |state, cx| {
            state.splice(0..0, count * 2, cx);
            state.set_parts(above, held);
        });
    }

    /// Asks a question at the end, or lets its answer grow to `height`.
    fn ask(&mut self) {
        let (above, held) = self.thread.update(self.cx, |thread, _| {
            thread.turns += 1;
            thread.newest = px(20.);
            (thread.first, thread.turns - thread.first)
        });
        self.state.update(self.cx, |state, cx| {
            let rows = state.item_count();
            state.splice(rows..rows, 2, cx);
            state.set_parts(above, held);
        });
    }

    fn grow(&mut self, height: f32) {
        self.thread
            .update(self.cx, |thread, _| thread.newest = px(height));
        self.state.update(self.cx, |state, cx| {
            let rows = state.item_count();
            state.remeasure_items(rows - 1..rows, cx);
        });
    }

    /// Takes the newest questions away until `turns` are left.
    fn rewind(&mut self, turns: usize) {
        let (gone, first) = self.thread.update(self.cx, |thread, _| {
            let gone = std::mem::replace(&mut thread.turns, turns) - turns;
            thread.newest = px(0.);
            (gone, thread.first)
        });
        self.state.update(self.cx, |state, cx| {
            let rows = state.item_count();
            state.splice(rows - gone * 2..rows, 0, cx);
            state.set_parts(first, turns - first);
        });
        self.draw();
    }

    fn wheel(&mut self, up: f32) {
        let event = gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
            position: point(px(200.), px(300.)),
            delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(up))),
            ..Default::default()
        });
        self.cx
            .update(|window, cx| window.dispatch_event(event, cx));
    }

    /// Moves the thumb to `share` of its way down the track.
    fn pull(&mut self, share: f32) {
        let extent = self.handle.content_size().height - self.handle.viewport_bounds().size.height;
        self.handle.set_offset(point(px(0.), -extent * share));
        self.draw();
    }

    /// Lets the pages asked for land, until none is.
    fn load(&mut self) -> usize {
        let before = *self.asked.borrow();
        while self.asks() {
            self.land();
            self.draw();
        }
        *self.asked.borrow() - before
    }
}

#[gpui_kit::test]
fn the_thumb_goes_up_with_the_reader_to_the_first_of_the_whole(cx: &mut TestAppContext) {
    let mut list = open(cx);
    let (mut last, length) = list.thumb();
    assert_eq!((last, length), (1., 48.));
    let mut landing = None;
    let mut furthest = 0f32;
    for frame in 0.. {
        // A page comes twelve frames after it is asked for, with the wheel
        // still going.
        if landing.is_none() && list.asks() {
            landing = Some(frame + 12);
        }
        list.wheel(110. + (frame % 5) as f32 * 40.);
        if landing == Some(frame) {
            landing = None;
            list.land();
            list.wheel(90.);
        }
        list.draw();
        let (share, long) = list.thumb();
        assert!(share <= last, "frame {frame}: {last} to {share}");
        assert_eq!(long, length);
        last = share;
        let reading = list.reading();
        furthest = furthest.max((share - reading / TURNS as f32).abs());
        if reading == 0. {
            break;
        }
    }
    assert_eq!(last, 0.);
    // The height of an answer tells its place within the page, so one of ten
    // screens takes more of the track than the rest.
    assert!(furthest < 0.07, "{furthest} from the reader's turn");
}

#[gpui_kit::test]
fn a_page_or_another_width_does_not_move_the_thumb(cx: &mut TestAppContext) {
    let mut list = open(cx);
    list.wheel(3000.);
    list.draw();
    for width in [600., 380., 900., 600.] {
        let before = list.thumb().0;
        if list.thread.read_with(list.cx, |thread, _| thread.first) > 0 {
            list.land();
            list.draw();
            assert!((list.thumb().0 - before).abs() < 0.001);
        }
        list.cx.simulate_resize(size(px(width), px(600.)));
        list.draw();
        assert!((list.thumb().0 - before).abs() < 0.01, "{width} wide");
    }
    // A composer that grows leaves its length to the track alone.
    let (before, extent) = (list.thumb().0, list.handle.content_size().height);
    list.cx.simulate_resize(size(px(600.), px(520.)));
    list.draw();
    assert!((list.thumb().0 - before).abs() < 0.002);
    assert!((list.handle.content_size().height - extent).abs() < px(1.));
    list.cx.simulate_resize(size(px(600.), px(600.)));
    list.draw();
    // Everything is loaded, and it goes on as before.
    list.wheel(-500.);
    list.draw();
    let share = list.thumb().0;
    assert!((share - list.reading() / TURNS as f32).abs() < 0.07);
}

#[gpui_kit::test]
fn what_joins_at_the_end_does_not_pull_the_thumb_down(cx: &mut TestAppContext) {
    let mut list = open(cx);
    // At the newest message, the thumb stays at the end as answers stream in.
    list.ask();
    for height in [40., 400., 3000.] {
        list.grow(height);
        list.draw();
        assert_eq!(list.thumb().0, 1.);
    }
    // Further up it gives way to the new question, and not to its answer.
    list.wheel(9000.);
    list.draw();
    let before = list.thumb().0;
    assert!(before < 0.97);
    list.ask();
    list.draw();
    let asked = list.thumb().0;
    assert!(asked <= before && before - asked < 2. / TURNS as f32);
    for height in [40., 400., 3000.] {
        list.grow(height);
        list.draw();
        assert!((list.thumb().0 - asked).abs() < 0.0001);
    }
}

#[gpui_kit::test]
fn a_rewind_leaves_the_thumb_at_the_same_turn_of_those_left(cx: &mut TestAppContext) {
    let mut list = open(cx);
    list.rewind(TURNS - 2);
    assert_eq!(list.thumb().0, 1.);
    list.wheel(9000.);
    list.draw();
    for turns in [TURNS - 3, TURNS - 5] {
        let reading = list.reading();
        assert!(reading < turns as f32 - 1.);
        list.rewind(turns);
        assert_eq!(list.reading(), reading);
        let share = list.thumb().0;
        assert!((share - reading / turns as f32).abs() < 0.07);
    }
    // One of the reader's own turn leaves them at the end.
    list.rewind(TURNS - 9);
    assert_eq!(list.thumb().0, 1.);
    // The pages before go on landing in their own places.
    list.wheel(20.);
    list.draw();
    let before = list.thumb().0;
    list.land();
    list.draw();
    assert!((list.thumb().0 - before).abs() < 0.001);
}

#[gpui_kit::test]
fn a_drag_shows_the_place_it_is_at_and_loads_what_is_not_there(cx: &mut TestAppContext) {
    let mut list = open(cx);
    list.handle.start_drag();
    list.pull(0.95);
    assert!((list.reading() - 0.95 * TURNS as f32).abs() < 3.);
    assert!(!list.asks());

    // The reader stays while the pages up to the place load.
    let reading = list.reading();
    list.pull(0.3);
    assert_eq!(list.reading(), reading);
    list.land();
    list.draw();
    assert_eq!(list.reading(), reading);
    assert_eq!(list.thumb().0, 0.3);
    assert_eq!(list.load(), 2);
    assert_eq!(list.thumb().0, 0.3);
    assert!((list.reading() - 0.3 * TURNS as f32).abs() < 5.);

    // Down to the end it follows new messages again.
    list.pull(1.);
    list.handle.end_drag();
    list.draw();
    assert!(list.handle.list.is_following_tail());
    assert_eq!(list.thumb().0, 1.);
}

#[gpui_kit::test]
fn letting_go_or_a_click_goes_on_to_a_place_that_is_not_loaded(cx: &mut TestAppContext) {
    for click in [false, true] {
        let mut list = open(cx);
        if !click {
            list.handle.start_drag();
        }
        list.pull(0.5);
        if !click {
            list.handle.end_drag();
            list.draw();
        }
        let reading = list.reading();
        list.land();
        list.draw();
        // The thumb waits there, and the reader where they were.
        assert!((list.thumb().0 - 0.5).abs() < 0.001);
        assert_eq!(list.reading(), reading);
        assert_eq!(list.load(), 1);
        assert!((list.thumb().0 - 0.5).abs() < 0.01);
        assert!((list.reading() - 0.5 * TURNS as f32).abs() < 5.);
        assert!(!list.state.read_with(list.cx, |state, _| state.is_seeking()));
    }
}

#[gpui_kit::test]
fn a_scroll_escape_a_stop_or_dragging_back_ends_the_way_there(cx: &mut TestAppContext) {
    type Stop = fn(&mut Harness);
    let stops: [(&str, Stop); 4] = [
        ("a scroll", |list| list.wheel(5.)),
        ("escape", |list| list.cx.simulate_keystrokes("escape")),
        ("a stop", |list| {
            list.state
                .read_with(list.cx, |state, _| state.cancel_drag());
        }),
        ("back", |list| {
            list.handle.start_drag();
            list.pull(0.98);
            list.handle.end_drag();
        }),
    ];
    for (name, stop) in stops {
        let mut list = open(cx);
        list.handle.start_drag();
        list.pull(0.2);
        list.handle.end_drag();
        list.draw();
        assert!(list.asks(), "{name}");
        stop(&mut list);
        list.draw();
        assert!(!list.asks(), "{name}");
        // The page on its way still lands.
        list.land();
        list.draw();
        assert!(!list.asks(), "{name}");
        assert!(list.thumb().0 > 0.9, "{name}");
        // Escape is no longer taken from the rest of the window.
        assert!(list.handle.position.borrow().cancellation.is_none());
    }
}
