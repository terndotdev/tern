use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gpui_kit::base::text::RenderedText;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::TextViewState;
use gpui_kit::{
    AppContext as _, Bounds, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, Render, SharedString, Styled as _, TestAppContext, VisualTestContext, Window, div, px,
};
use tern_ui::Sends;

use super::markdown;
use crate::find_marks::{Marks, RowMarks, marked_state};
use crate::images::{ViewerItem, preload};
use crate::rows::{Row, RowContext, Texts};
use crate::testing::row_context;

/// What an answer's text is drawn from.
#[derive(Clone, Copy, Debug)]
enum From {
    /// The state its text view keeps for itself.
    Own,
    /// The one its row keeps while the thread is open.
    Kept,
    /// The one find marks "Before" in.
    Marked,
}

/// The window, which draws the answer.
struct View {
    context: RowContext,
    text: SharedString,
    from: From,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let marks = matches!(self.from, From::Marked).then(|| {
            let query = SharedString::from("Before");
            let marks = Marks {
                query: &query,
                active: Some(0),
                reveal: None,
            };
            let found =
                |text: &RenderedText| vec![text.as_str().find("Before").map(|at| at..at + 6)];
            RowMarks {
                text: Some(marked_state(
                    "find".into(),
                    &self.text,
                    marks,
                    found,
                    window,
                    cx,
                )),
                ..RowMarks::default()
            }
        });
        let foreground = cx.theme().foreground;
        let answer = markdown(
            "answer".into(),
            self.text.clone(),
            foreground,
            false,
            &self.context,
            marks.as_ref(),
            cx,
        );
        div().child(
            div()
                .debug_selector(|| "answer".into())
                .w(px(700.))
                .child(answer),
        )
    }
}

/// A window that draws `text`, an answer in `folder`, from `from`.
fn window<'a>(
    text: &str,
    folder: &Path,
    from: From,
    cx: &'a mut TestAppContext,
) -> &'a mut VisualTestContext {
    cx.update(gpui_kit::component::init);
    let (text, folder) = (
        SharedString::from(text.to_owned()),
        folder.to_string_lossy(),
    );
    let (_, cx) = cx.add_window_view(|_, cx| {
        let kept = matches!(from, From::Kept);
        let kept = kept.then(|| cx.new(|cx| TextViewState::markdown(&text, cx)));
        let kept = kept.map(|kept| ("answer".into(), (text.clone(), kept)));
        let context = RowContext {
            folder: Some(folder.into_owned().into()),
            texts: Rc::new(RefCell::new(kept.into_iter().collect())),
            ..row_context(Sends::unheard())
        };
        View {
            context,
            text,
            from,
        }
    });
    cx.run_until_parked();
    cx
}

/// Where the answer and its one image are drawn.
fn places(cx: &mut VisualTestContext) -> (Bounds<Pixels>, Bounds<Pixels>) {
    let answer = cx.debug_bounds("answer").unwrap();
    let image = cx.debug_bounds("thumbnail-picture").unwrap();
    (answer, image)
}

#[gpui_kit::test]
fn an_image_right_under_its_label_starts_at_the_left_edge(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("shot.png");
    image::RgbaImage::new(300, 200).save(&file).unwrap();
    cx.update(|cx| preload(&ViewerItem::file(file), cx));
    cx.run_until_parked();

    let mut drawn = Vec::new();
    for from in [From::Own, From::Kept, From::Marked] {
        let cx = window("Before\n![](shot.png)\nAfter", folder.path(), from, cx);
        let (answer, image) = places(cx);
        // Within the image's border.
        assert_eq!(image.left(), answer.left() + px(1.), "{from:?}");
        assert_eq!(image.size.width, px(298.), "{from:?}");
        drawn.push((answer, image));
    }
    // Neither the row that keeps its text nor find moves anything.
    assert_eq!(drawn[0], drawn[1]);
    assert_eq!(drawn[0], drawn[2]);

    let cx = window("Before ![](shot.png) after", folder.path(), From::Own, cx);
    let (answer, image) = places(cx);
    assert!(image.left() > answer.left() + px(1.));
}

/// A window that keeps the texts of rows, and draws one of them once asked.
struct Reader {
    context: RowContext,
    texts: Texts,
    drawn: Option<SharedString>,
}

impl Render for Reader {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = cx.theme().foreground;
        div()
            .child(self.texts.prepare(self.context.clone()))
            .children(self.drawn.clone().map(|id| {
                let context = RowContext {
                    texts: self.texts.kept(),
                    ..self.context.clone()
                };
                markdown(id, "".into(), color, false, &context, None, cx)
            }))
    }
}

// A long answer was parsed as plain Markdown as it arrived, and again with the
// code as tern draws it once its row came near the view. It got a few pixels
// lower then, under the eyes of who scrolled into it (#1736).
#[gpui_kit::test]
fn a_long_text_is_parsed_once_and_without_a_wait(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let (reader, cx) = cx.add_window_view(|_, _| Reader {
        context: RowContext {
            folder: Some("/".into()),
            ..row_context(Sends::unheard())
        },
        texts: Texts::default(),
        drawn: None,
    });
    cx.run_until_parked();
    let long = "Some text.\n\n```rust\nlet a = 1;\n```\n\n".repeat(150);
    let rows: Vec<Row> = (0..6)
        .map(|n| Row::Plan {
            id: format!("{n}").into(),
            markdown: long.clone().into(),
        })
        .collect();
    let read = |id: &str, cx: &VisualTestContext| {
        reader.read_with(cx, |reader, cx| {
            let state = reader.texts.get(&id.to_owned().into()).unwrap();
            state.read(cx).rendered_text()
        })
    };

    // The newest, which show first, need no frame before they are parsed.
    let waiting = reader.update(cx, |reader, cx| {
        reader.texts.keep(&rows, cx);
        reader.texts.waiting()
    });
    assert_eq!(waiting, ["0", "1"]);
    cx.run_until_parked();
    for id in 0..6 {
        assert!(!read(&id.to_string(), cx).is_empty(), "{id}");
    }

    // Drawing one does not have it parsed again.
    for id in ["0", "5"] {
        let before = read(id, cx);
        reader.update(cx, |reader, cx| {
            reader.drawn = Some(id.to_owned().into());
            cx.notify();
        });
        cx.run_until_parked();
        assert!(before == read(id, cx), "{id}");
    }
}
