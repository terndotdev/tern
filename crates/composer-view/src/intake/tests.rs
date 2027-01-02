use gpui_kit::{AppContext as _, Entity, Image, ImageFormat, TestAppContext, VisualTestContext};
use tern_composer::composer_attachments::{Staged, State};
use tern_composer::shown::{Question, Shown};
use tern_protocol::ids::{RunId, RuntimeRequestId};
use tern_ui::Sends;

use super::{Intake, Preview, Source};
use crate::composer::{Ask, Composer};
use crate::testing::Alone;

/// A composer that holds `text`, with the caret at `caret`.
fn composer<'a>(
    text: &str,
    caret: usize,
    cx: &'a mut TestAppContext,
) -> (Entity<Composer>, Entity<Alone>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(Alone::new);
    let composer = view.read_with(cx, |view, _| view.composer.clone());
    cx.update(|window, cx| {
        let field = composer.read(cx).field().clone();
        field.update(cx, |field, cx| {
            field.set_value(text.to_owned(), window, cx);
            field.set_selected_range(caret..caret, cx);
        })
    });
    (composer, view, cx)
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

fn take(composer: &Entity<Composer>, source: Source, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        composer.update(cx, |composer, cx| composer.attach(vec![source], window, cx))
    });
}

/// The text with each chip as `[]`, and the caret.
fn text(view: &Entity<Composer>, cx: &mut VisualTestContext) -> (String, usize) {
    view.read_with(cx, |view, cx| {
        let field = view.field().read(cx);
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
        view.attachments().items().iter().map(state).collect()
    })
}

#[gpui_kit::test]
fn a_picture_among_words_gets_a_chip_that_goes_with_it(cx: &mut TestAppContext) {
    let (view, _, cx) = composer("Look atthis", "Look at".len(), cx);
    take(&view, picture(), cx);
    assert_eq!(text(&view, cx).0, "Look at [] this");
    assert_eq!(states(&view, cx), ["preparing"]);
    cx.run_until_parked();
    assert_eq!(states(&view, cx), ["ready"]);

    let id = view.read_with(cx, |view, _| view.attachments().items()[0].id.clone());
    cx.update(|window, cx| view.update(cx, |composer, cx| composer.remove_file(&id, window, cx)));
    assert_eq!(text(&view, cx).0, "Look at this");
    assert_eq!(states(&view, cx), Vec::<&str>::new());
}

#[gpui_kit::test]
fn what_is_turned_away_or_repeated_leaves_the_text(cx: &mut TestAppContext) {
    let (view, _, cx) = composer("See", 3, cx);
    take(&view, broken(), cx);
    assert_eq!(text(&view, cx).0, "See [] ");
    cx.run_until_parked();
    assert_eq!(text(&view, cx).0, "See ");
    assert_eq!(states(&view, cx), ["failed"]);
    assert!(view.read_with(cx, |view, _| view.attach_error().is_some()));

    // The next one takes the error away, and the mark keeps saying it.
    take(&view, picture(), cx);
    assert!(view.read_with(cx, |view, _| view.attach_error().is_none()));
    cx.run_until_parked();
    take(&view, picture(), cx);
    cx.run_until_parked();
    assert_eq!(states(&view, cx), ["failed", "ready"]);
    assert_eq!(text(&view, cx).0, "See [] ");
}

#[gpui_kit::test]
fn a_file_read_after_its_draft_was_put_away_is_told_of(cx: &mut TestAppContext) {
    let (composer, view, cx) = composer("", 0, cx);
    take(&composer, picture(), cx);
    let draft = composer.update(cx, |composer, cx| composer.leave(cx));
    cx.run_until_parked();
    assert!(composer.read_with(cx, |composer, _| composer.attachments().is_empty()));
    view.read_with(cx, |view, _| {
        let Some(Ask::FileRead {
            file,
            result,
            preview,
        }) = view.asked.last()
        else {
            panic!("whoever keeps the draft hears of its file");
        };
        assert_eq!(*file, draft.attachments[0].id);
        assert!(result.is_ok() && preview.is_some());
    });
}

#[gpui_kit::test]
fn a_composer_that_takes_no_files_says_why_or_keeps_quiet(cx: &mut TestAppContext) {
    let (composer, _, cx) = composer("See", 3, cx);
    let question = Question {
        key: (RuntimeRequestId("request".into()), 0),
        has_previous: false,
        takes_files: false,
        responding: false,
        moves_on: false,
        moves_on_with_files: false,
    };
    let asked = Shown {
        question: Some(question),
        ..Shown::nothing()
    };
    let edits = Shown {
        editing: Some(RunId("run".into())),
        ..Shown::nothing()
    };
    for (shown, somewhere, intake) in [
        (asked, true, Intake::Question),
        (edits, true, Intake::Editing),
        (Shown::nothing(), false, Intake::Nowhere),
    ] {
        let window = cx.update(|window, _| window.window_handle());
        composer.update(cx, |composer, cx| {
            let to = cx.new(|_| ()).downgrade();
            composer.leave(cx);
            composer.turn(
                somewhere,
                Sends::new(to, window, |ask| ask, |_, _, _, _| {}),
                cx,
            );
            composer.show(shown, cx);
            assert_eq!(composer.intake(), intake);
        });
        take(&composer, picture(), cx);
        assert_eq!(states(&composer, cx), Vec::<&str>::new());
        assert_eq!(text(&composer, cx).0, "See");
        let says = composer.read_with(cx, |composer, _| composer.attach_error().is_some());
        assert_eq!(says, intake != Intake::Nowhere);
    }
}
