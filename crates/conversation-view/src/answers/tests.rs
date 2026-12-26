use std::path::Path;

use gpui_kit::base::text::RenderedText;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::TextViewState;
use gpui_kit::{
    App, AppContext as _, Bounds, ClickEvent, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Point, Render, SharedString, Styled as _,
    TestAppContext, VisualTestContext, Window, div, px,
};
use tern_protocol::ids::{RunId, ThreadId};

use super::{Host, markdown};
use crate::find_marks::{Marks, RowMarks, marked_state};
use crate::images::{ImageHost, Items, SentImages, ViewerItem, preload};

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

/// A thread that keeps an answer's text.
struct Thread {
    folder: SharedString,
    kept: Option<Entity<TextViewState>>,
    images: SentImages,
}

/// The window, which draws the answer.
struct View {
    thread: Entity<Thread>,
    text: SharedString,
    from: From,
}

impl ImageHost for Thread {
    fn open_viewer(&mut self, _: Items, _: usize, _: &mut Window, _: &mut Context<Self>) {}

    fn open_image_menu(
        &mut self,
        _: Items,
        _: usize,
        _: bool,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn sent_images(&self) -> &SentImages {
        &self.images
    }
}

impl Host for Thread {
    fn folder(&self) -> Option<SharedString> {
        Some(self.folder.clone())
    }

    fn kept_text(&self, _: &SharedString) -> Option<Entity<TextViewState>> {
        self.kept.clone()
    }

    fn run_in_terminal(&mut self, _: String, _: &mut Context<Self>) {}

    fn chat_diagrams(_: &App) -> bool {
        true
    }

    fn fork(&mut self, _: ThreadId, _: RunId, _: &mut Context<Self>) {}

    fn link_clicked(_: &SharedString, _: &ClickEvent, _: &mut Window, _: &mut App) {}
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
        let thread = self.thread.downgrade();
        let answer = markdown(
            "answer".into(),
            self.text.clone(),
            foreground,
            false,
            &thread,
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
        let thread = cx.new(|cx| Thread {
            folder: folder.into_owned().into(),
            kept: kept.then(|| cx.new(|cx| TextViewState::markdown(&text, cx))),
            images: SentImages::default(),
        });
        View { thread, text, from }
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
