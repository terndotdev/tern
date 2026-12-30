use gpui_kit::base::text::TextView;
use gpui_kit::component::text::TextViewState;
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, Render, Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
};

use super::super::kept::tests::laid_out;
use super::super::{Extras, NAME, parse, render};
use crate::scroller::{Scroller, ScrollerState};

/// A view of `source`, whose code is drawn as a conversation's.
fn view(name: &'static str, source: String, own: bool) -> TextView {
    TextView::markdown(name, source)
        .markdown_block_parser(parse)
        .markdown_block_renderer(NAME, move |node, window, cx| {
            let mut extras = Extras::default();
            if own {
                extras.drawn = Some(Box::new(|key, source, window, cx| {
                    window.use_keyed_state(key, cx, |_, cx| TextViewState::markdown(source, cx))
                }));
            }
            render(&name.into(), node, extras, window, cx)
        })
}

/// The same code twice: laid out as it is placed, and by its text view alone, as
/// where find marks something in it.
struct Blocks {
    code: String,
    width: f32,
}

impl Render for Blocks {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let blocks = [("placed", false), ("own", true)].map(|(name, own)| {
            let source = format!("```rust\n{}\n```", self.code);
            let block = div().debug_selector(move || name.into());
            div()
                .w(px(self.width))
                .child(block.child(view(name, source, own)))
        });
        div().children(blocks)
    }
}

/// Lets go of what the last frame drew.
fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|_, _| {});
}

#[gpui_kit::test]
fn a_block_is_as_tall_as_its_text_view_makes_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let long = "let long = all_of(one, two, three, four, five, six, seven); // and so on";
    let codes = [
        "one".to_owned(),
        "fn main() {\n\n    let value = 1;\n}".to_owned(),
        format!("{long}\n{long}{long}\nshort"),
        "// 긴 설명은 여러 줄에 걸쳐서 이어집니다. ".repeat(6),
        // The text view reads a text of over 4 kB beside the window.
        format!("{long}\nshort\n\n").repeat(80),
    ];
    for code in codes {
        for width in [200., 431.5, 900.] {
            let code = code.clone();
            let (_, cx) = cx.add_window_view(|_, _| Blocks { code, width });
            settle(cx);
            let height = |name, cx: &mut VisualTestContext| -> Pixels {
                cx.debug_bounds(name).unwrap().size.height
            };
            assert_eq!(height("placed", cx), height("own", cx), "at {width}");
            // And without the text view having had to say so.
            let block = laid_out().pop().unwrap();
            assert!(!block.uneven && block.width.is_some(), "at {width}");
        }
    }
}

/// A list of rows of 100px with an answer among them.
struct Answer {
    state: Entity<ScrollerState>,
    text: String,
}

const ROWS: usize = 40;
const ANSWER: usize = 10;

impl Render for Answer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = self.text.clone();
        let rows = Scroller::new("rows", self.state.clone(), move |index, _, _| {
            let row = div().w_full();
            if index == ANSWER {
                return row.child(view("answer", text.clone(), false));
            }
            row.h(px(100.))
        });
        let rows = rows.ready_ahead(|index| index == ANSWER);
        div().size_full().child(rows.size_full())
    }
}

/// How many blocks of the answer are laid out after each of the next `frames`.
fn over_frames(blocks: &[usize], frames: usize, cx: &mut TestAppContext) -> Vec<usize> {
    cx.update(gpui_kit::init);
    let text: String = (blocks.iter())
        .map(|lines| format!("```rust\n{}```\n\n", "let line = one();\n".repeat(*lines)))
        .collect();
    let (answer, cx) = cx.add_window_view(|_, cx| Answer {
        state: cx.new(|cx| ScrollerState::new(ROWS, cx)),
        text,
    });
    cx.simulate_resize(size(px(600.), px(400.)));
    settle(cx);
    assert!(laid_out().is_empty());
    // Up to where the answer ends 150px above the view.
    answer.update(cx, |answer, cx| {
        let up = (ROWS - ANSWER - 1) as f32 * 100. - 400. - 150.;
        (answer.state).update(cx, |state, cx| state.scroll_by(px(-up), cx));
        cx.notify();
    });
    settle(cx);
    assert_eq!(laid_out().len(), blocks.len());
    let count = || {
        let blocks = laid_out();
        blocks.iter().filter(|block| block.width.is_some()).count()
    };
    (0..frames)
        .map(|_| {
            cx.update(|window, cx| window.simulate_next_frame(cx));
            settle(cx);
            count()
        })
        .collect()
}

#[gpui_kit::test]
fn the_blocks_of_an_answer_are_laid_out_one_after_the_other(cx: &mut TestAppContext) {
    // Two that each have more than a frame's share, and two short ones.
    assert_eq!(over_frames(&[70, 80, 2, 3], 4, cx), [1, 2, 4, 4]);
}

#[gpui_kit::test]
fn a_block_that_is_read_beside_the_window_is_laid_out_once_it_is(cx: &mut TestAppContext) {
    let frames = over_frames(&[400, 2], 5, cx);
    assert_eq!(frames.last(), Some(&2), "{frames:?}");
    // Its text view was empty before that, which says nothing of its height.
    assert!(laid_out().iter().all(|block| !block.uneven));
}
