use std::sync::Arc;

use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::{
    Context, Entity, Image, ImageFormat, IntoElement, Render, SharedString, TestAppContext,
    VisualTestContext, Window,
};
use tern_composer::attachments::AttachError;
use tern_composer::composer_attachments::{ComposerAttachments, Staged, State};
use tern_protocol::attachments::Attachment;

use super::{Host, Intake, Preview, Source, attach, remove};

/// A composer, with a draft it put away.
struct Composer {
    field: Entity<TextareaState>,
    attachments: ComposerAttachments<Preview>,
    draft: Vec<Staged<Preview>>,
    intake: Intake,
    error: Option<SharedString>,
}

impl Host for Composer {
    fn field(&self) -> &Entity<TextareaState> {
        &self.field
    }

    fn attachments(&mut self) -> &mut ComposerAttachments<Preview> {
        &mut self.attachments
    }

    fn intake(&self) -> Intake {
        self.intake
    }

    fn clear_errors(&mut self, _: &mut Context<Self>) {
        self.error = None;
    }

    fn set_attach_error(&mut self, reason: Option<SharedString>) {
        self.error = reason;
    }

    fn finish_elsewhere(
        &mut self,
        id: &str,
        result: Result<Arc<Attachment>, AttachError>,
        preview: Option<Preview>,
        _: &mut Context<Self>,
    ) {
        let mut kept = self.draft.iter_mut();
        let staged = kept.find(|staged| staged.id == id).unwrap();
        staged.complete(result, preview);
    }
}

impl Render for Composer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Textarea::new(&self.field)
    }
}

/// A composer that holds `text`, with the caret at `caret`.
fn composer<'a>(
    text: &str,
    caret: usize,
    cx: &'a mut TestAppContext,
) -> (Entity<Composer>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(|window, cx| Composer {
        field: crate::field::new(window, cx),
        attachments: ComposerAttachments::default(),
        draft: Vec::new(),
        intake: Intake::Open,
        error: None,
    });
    cx.update(|window, cx| {
        view.read(cx).field.clone().update(cx, |field, cx| {
            field.set_value(text.to_owned(), window, cx);
            field.set_selected_range(caret..caret, cx);
        })
    });
    (view, cx)
}

/// A picture as the clipboard holds one, which goes as `image.png`.
fn picture() -> Source {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(2, 2)
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("a small picture encodes");
    Source::Image(Image::from_bytes(ImageFormat::Png, png.into_inner()))
}

/// What says it is a TIFF picture and is not.
fn broken() -> Source {
    Source::Image(Image::from_bytes(ImageFormat::Tiff, vec![0; 8]))
}

fn take(view: &Entity<Composer>, source: Source, cx: &mut VisualTestContext) {
    cx.update(|window, cx| view.update(cx, |view, cx| attach(view, vec![source], window, cx)));
}

/// The text with each chip as `[]`, and the caret.
fn text(view: &Entity<Composer>, cx: &mut VisualTestContext) -> (String, usize) {
    view.read_with(cx, |view, cx| {
        let field = view.field.read(cx);
        let mut text = field.value().to_string();
        for chip in super::composer_attachments::chip_links(&text)
            .into_iter()
            .rev()
        {
            text.replace_range(chip.range, "[]");
        }
        (text, field.cursor())
    })
}

fn states(view: &Entity<Composer>, cx: &mut VisualTestContext) -> Vec<&'static str> {
    view.read_with(cx, |view, _| {
        let state = |staged: &Staged<Preview>| match staged.state {
            State::Preparing => "preparing",
            State::Ready(_) => "ready",
            State::Failed(_) => "failed",
        };
        view.attachments.items().iter().map(state).collect()
    })
}

#[gpui_kit::test]
fn a_picture_among_words_gets_a_chip_that_goes_with_it(cx: &mut TestAppContext) {
    let (view, cx) = composer("Look atthis", "Look at".len(), cx);
    take(&view, picture(), cx);
    assert_eq!(text(&view, cx).0, "Look at [] this");
    assert_eq!(states(&view, cx), ["preparing"]);
    cx.run_until_parked();
    assert_eq!(states(&view, cx), ["ready"]);

    let id = view.read_with(cx, |view, _| view.attachments.items()[0].id.clone());
    cx.update(|window, cx| view.update(cx, |view, cx| remove(view, &id, window, cx)));
    assert_eq!(text(&view, cx).0, "Look at this");
    assert_eq!(states(&view, cx), Vec::<&str>::new());
}

#[gpui_kit::test]
fn what_is_turned_away_or_repeated_leaves_the_text(cx: &mut TestAppContext) {
    let (view, cx) = composer("See", 3, cx);
    take(&view, broken(), cx);
    assert_eq!(text(&view, cx).0, "See [] ");
    cx.run_until_parked();
    assert_eq!(text(&view, cx).0, "See ");
    assert_eq!(states(&view, cx), ["failed"]);
    assert!(view.read_with(cx, |view, _| view.error.is_some()));

    // The next one takes the error away, and the mark keeps saying it.
    take(&view, picture(), cx);
    assert!(view.read_with(cx, |view, _| view.error.is_none()));
    cx.run_until_parked();
    take(&view, picture(), cx);
    cx.run_until_parked();
    assert_eq!(states(&view, cx), ["failed", "ready"]);
    assert_eq!(text(&view, cx).0, "See [] ");
}

#[gpui_kit::test]
fn a_file_read_after_its_draft_was_put_away_is_ready_there(cx: &mut TestAppContext) {
    let (view, cx) = composer("", 0, cx);
    take(&view, picture(), cx);
    view.update(cx, |view, _| view.draft = view.attachments.take());
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.attachments.is_empty());
        assert!(matches!(view.draft[0].state, State::Ready(_)));
        assert!(view.draft[0].preview.is_some());
    });
}

#[gpui_kit::test]
fn a_composer_that_takes_no_files_says_why_or_keeps_quiet(cx: &mut TestAppContext) {
    let (view, cx) = composer("See", 3, cx);
    for (intake, says) in [
        (Intake::Question, true),
        (Intake::Editing, true),
        (Intake::Nowhere, false),
    ] {
        view.update(cx, |view, _| {
            view.intake = intake;
            view.error = None;
        });
        take(&view, picture(), cx);
        assert_eq!(states(&view, cx), Vec::<&str>::new());
        assert_eq!(text(&view, cx).0, "See");
        assert_eq!(view.read_with(cx, |view, _| view.error.is_some()), says);
    }
}
