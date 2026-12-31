//! What an input method composes in the composer while the user goes to
//! another window and back.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{AnyInputState, TextareaState};
use gpui_kit::{Entity, EntityInputHandler as _, TestAppContext, VisualTestContext};
use tern_protocol::ids::ThreadId;

use crate::workspace::test_support::{self, open_window};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// The composer of an open thread, focused in the window at the front.
fn open_composer(cx: &mut TestAppContext) -> (Entity<TextareaState>, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        window.activate_window();
        workspace.update(cx, |this, cx| {
            this.select(Some(ThreadId("a".into())), cx);
        });
    });
    draw(cx);
    cx.update(|window, cx| {
        let thread_view = workspace.read(cx).stage.conversations.main.clone();
        thread_view.update(cx, |view, cx| view.focus_composer(window, cx));
    });
    draw(cx);
    let Some(AnyInputState::Textarea(field)) = cx.update(|window, cx| window.focused_input(cx))
    else {
        panic!("the composer has the focus");
    };
    (field, cx)
}

/// The syllables an input method shows one after the other as the user types,
/// marked as being composed.
fn compose(field: &Entity<TextareaState>, syllables: &[&str], cx: &mut VisualTestContext) {
    for syllable in syllables {
        field.update_in(cx, |field, window, cx| {
            field.replace_and_mark_text_in_range(None, syllable, Some(1..1), window, cx);
        });
    }
}

/// The text an input method puts in the place of `range`, or of what it
/// composes.
fn insert(
    field: &Entity<TextareaState>,
    range: Option<std::ops::Range<usize>>,
    text: &str,
    cx: &mut VisualTestContext,
) {
    field.update_in(cx, |field, window, cx| {
        field.replace_text_in_range(range, text, window, cx);
    });
}

fn go_to_another_window(cx: &mut VisualTestContext) {
    cx.deactivate_window();
    draw(cx);
}

fn come_back(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.activate_window());
    draw(cx);
}

fn value(field: &Entity<TextareaState>, cx: &mut VisualTestContext) -> String {
    field.read_with(cx, |field, _| field.value().to_string())
}

#[test]
fn a_syllable_stays_when_the_next_one_comes_after_a_window_switch() {
    run("a_syllable_stays_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_syllable_stays_in_scratch(cx: &mut TestAppContext) {
    let (field, cx) = open_composer(cx);
    compose(&field, &["ㅎ", "하", "한"], cx);
    insert(&field, None, "한", cx);
    compose(&field, &["ㄱ", "그", "글"], cx);

    go_to_another_window(cx);
    assert_eq!(value(&field, cx), "한글");
    come_back(cx);
    assert_eq!(value(&field, cx), "한글");

    compose(&field, &["ㄱ", "가"], cx);
    assert_eq!(value(&field, cx), "한글가");

    go_to_another_window(cx);
    come_back(cx);
    compose(&field, &["ㄴ", "나"], cx);
    insert(&field, None, "나", cx);
    assert_eq!(value(&field, cx), "한글가나");
}

#[test]
fn a_syllable_finished_behind_another_window_is_there_once() {
    run("a_syllable_finished_behind_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_syllable_finished_behind_in_scratch(cx: &mut TestAppContext) {
    let (field, cx) = open_composer(cx);

    // As on Windows: the input method finishes the text it marked.
    compose(&field, &["ㅎ", "하", "한"], cx);
    go_to_another_window(cx);
    insert(&field, None, "한", cx);
    come_back(cx);
    assert_eq!(value(&field, cx), "한");

    // As on Linux: the marked text goes, then the finished text comes.
    compose(&field, &["ㄱ", "그", "글"], cx);
    go_to_another_window(cx);
    insert(&field, Some(1..2), "", cx);
    insert(&field, None, "글", cx);
    come_back(cx);
    compose(&field, &["ㄱ", "가"], cx);
    assert_eq!(value(&field, cx), "한글가");
}

#[test]
fn a_window_switch_leaves_text_that_is_not_marked_alone() {
    run("text_that_is_not_marked_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn text_that_is_not_marked_in_scratch(cx: &mut TestAppContext) {
    let (field, cx) = open_composer(cx);
    // As macOS's Korean input method writes when it can read the field: over
    // the character it wrote last, with nothing marked.
    insert(&field, None, "ㄱ", cx);
    insert(&field, Some(0..1), "글", cx);
    go_to_another_window(cx);
    come_back(cx);
    insert(&field, None, "ㄱ", cx);
    insert(&field, Some(1..2), "가", cx);
    insert(&field, None, " ok", cx);
    assert_eq!(value(&field, cx), "글가 ok");

    let selected = "글".len().."글가 ".len();
    field.update(cx, |field, cx| {
        field.set_selected_range(selected.clone(), cx)
    });
    go_to_another_window(cx);
    come_back(cx);
    field.read_with(cx, |field, _| assert_eq!(field.selected_range(), selected));
    assert_eq!(value(&field, cx), "글가 ok");
}
