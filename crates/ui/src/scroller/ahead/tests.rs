use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Pixels, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, canvas, div, px, size,
};

use super::super::{Scroller, ScrollerState};
use super::{NEAR, SHARE, has_room, height_changed, is_placing};

/// What the long row did: a part of it was laid out, ahead or in view, or it was
/// painted.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Did {
    Ahead(usize),
    InView(usize),
    Painted,
}

/// Rows of 100px in a window of 400px that shows the last ones. The long one is
/// just above those.
struct Rows {
    state: Entity<ScrollerState>,
    /// The number of rows before the long one, and after it.
    around: (usize, usize),
    /// How many bytes of code each part of the long row has.
    parts: Vec<usize>,
    /// How tall the long row is taken to be, and is once it is laid out.
    height: Pixels,
    real: Pixels,
    did: Rc<RefCell<Vec<Did>>>,
}

impl Render for Rows {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let long = self.around.0;
        let (parts, did) = (self.parts.clone(), self.did.clone());
        let (height, real) = (self.height, self.real);
        let rows = Scroller::new("rows", self.state.clone(), move |index, _, _| {
            if index != long {
                return div().h(px(100.)).w_full();
            }
            let (parts, laid_out, painted) = (parts.clone(), did.clone(), did.clone());
            let row = canvas(
                move |_, _, cx| {
                    for (part, code) in parts.iter().enumerate() {
                        if has_room(*code, cx) {
                            let did = if is_placing(cx) {
                                Did::Ahead
                            } else {
                                Did::InView
                            };
                            laid_out.borrow_mut().push(did(part));
                        }
                    }
                    if height != real {
                        height_changed(cx);
                    }
                },
                move |_, _, _, _| painted.borrow_mut().push(Did::Painted),
            );
            div().h(height).w_full().child(row.size_full())
        });
        let rows = rows.ready_ahead(move |index| index == long);
        div().size_full().child(rows.size_full())
    }
}

fn open<'a>(
    parts: &[usize],
    cx: &'a mut TestAppContext,
) -> (Entity<Rows>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let around = (20, 5);
    let (rows, cx) = cx.add_window_view(|_, cx| Rows {
        state: cx.new(|cx| ScrollerState::new(around.0 + 1 + around.1, cx)),
        around,
        parts: parts.to_vec(),
        height: px(100.),
        real: px(100.),
        did: Rc::default(),
    });
    cx.simulate_resize(size(px(600.), px(400.)));
    for _ in 0..parts.len() + 2 {
        frame(&rows, cx);
    }
    // Have the list measure every row anew, now that the window has its size.
    rows.update(cx, |rows, cx| {
        rows.state.update(cx, |state, cx| state.remeasure(cx));
        cx.notify();
    });
    cx.run_until_parked();
    rows.update(cx, |rows, _| rows.did.take());
    (rows, cx)
}

/// What the long row does in the next frame the window draws by itself.
fn frame(rows: &Entity<Rows>, cx: &mut VisualTestContext) -> Vec<Did> {
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    rows.update(cx, |rows, _| rows.did.take())
}

#[gpui_kit::test]
fn a_row_the_list_measured_is_laid_out_once_before_it_comes_into_view(cx: &mut TestAppContext) {
    let (rows, cx) = open(&[10], cx);
    assert_eq!(frame(&rows, cx), [Did::Ahead(0)]);
    for _ in 0..3 {
        assert_eq!(frame(&rows, cx), []);
    }
    rows.update(cx, |rows, cx| {
        rows.state
            .update(cx, |state, cx| state.scroll_by(px(-150.), cx));
        cx.notify();
    });
    let did = frame(&rows, cx);
    assert_eq!(did[..2], [Did::InView(0), Did::Painted]);
    assert!(!did.contains(&Did::Ahead(0)));
}

#[gpui_kit::test]
fn a_row_with_much_code_is_laid_out_over_several_frames(cx: &mut TestAppContext) {
    // The first two go in one frame. The third has more than a frame's share.
    let half = SHARE / 2;
    let (rows, cx) = open(&[half, half, SHARE * 3, 10], cx);
    assert_eq!(frame(&rows, cx), [Did::Ahead(0), Did::Ahead(1)]);
    // In the text views the parts laid out before are left alone.
    rows.update(cx, |rows, _| rows.parts = vec![SHARE * 3, 10]);
    assert_eq!(frame(&rows, cx), [Did::Ahead(0)]);
    rows.update(cx, |rows, _| rows.parts = vec![10]);
    assert_eq!(frame(&rows, cx), [Did::Ahead(0)]);
    assert_eq!(frame(&rows, cx), []);
}

#[gpui_kit::test]
fn a_row_waits_on_as_rows_come_in_before_it(cx: &mut TestAppContext) {
    let (rows, cx) = open(&[SHARE, SHARE], cx);
    assert_eq!(frame(&rows, cx), [Did::Ahead(0)]);
    // An older page lands, and the newest message after it.
    rows.update(cx, |rows, cx| {
        rows.parts = vec![SHARE];
        rows.around = (50, 6);
        rows.state.update(cx, |state, cx| {
            state.splice(26..26, 1, cx);
            state.splice(0..0, 30, cx);
        });
        cx.notify();
    });
    assert_eq!(frame(&rows, cx), [Did::Ahead(0)]);
}

#[gpui_kit::test]
fn a_row_that_turns_out_taller_ahead_is_measured_again(cx: &mut TestAppContext) {
    let (rows, cx) = open(&[10], cx);
    let long = |rows: &Entity<Rows>, cx: &mut VisualTestContext| {
        rows.read_with(cx, |rows, cx| {
            let list = &rows.state.read(cx).list_state;
            list.max_offset_for_scrollbar().y
        })
    };
    let before = long(&rows, cx);
    rows.update(cx, |rows, _| rows.real = px(130.));
    frame(&rows, cx);
    rows.update(cx, |rows, _| rows.height = px(130.));
    frame(&rows, cx);
    assert_eq!(long(&rows, cx) - before, px(30.));
}

#[gpui_kit::test]
fn a_row_the_reader_left_behind_is_let_go(cx: &mut TestAppContext) {
    let (rows, cx) = open(&[SHARE, SHARE], cx);
    // The list measures it, and the reader is far off by the next frame.
    rows.update(cx, |rows, cx| {
        rows.around = (20, NEAR + 25);
        rows.state.update(cx, |state, cx| {
            state.splice(26..26, NEAR + 20, cx);
            state.scroll_to_end(cx);
        });
        cx.notify();
    });
    for _ in 0..3 {
        assert_eq!(frame(&rows, cx), []);
    }
}
