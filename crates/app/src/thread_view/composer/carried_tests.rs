use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use tern_connections::servers::{ServerKey, ServerProject};
use tern_protocol::ids::ProjectId;

use super::super::ThreadView;

fn project(id: &str) -> ServerProject {
    ServerProject::new(ServerKey("ws://home.invalid".into()), ProjectId(id.into()))
}

fn write(view: &Entity<ThreadView>, text: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        // The draft kept for the new thread reaches the field as it draws.
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| {
            view.held
                .field
                .update(cx, |field, cx| field.set_value(text, window, cx))
        })
    });
}

/// Starts the new thread on screen without its project, as its line does.
fn leave_project(view: &Entity<ThreadView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        let carried = view.take_draft(cx);
        // The workspace lets go of the thread on screen in between.
        view.go(None, cx);
        view.begin_draft(project("none"), None, carried, cx);
    });
}

fn text(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.held.text(cx))
}

#[gpui_kit::test]
fn what_was_typed_goes_along_to_a_thread_without_a_project(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(ThreadView::new);
    view.update(cx, |view, cx| {
        view.go(None, cx);
        view.begin_draft(project("tern"), Some("tern".into()), None, cx)
    });
    write(&view, "Sketch a parser", cx);
    leave_project(&view, cx);
    assert_eq!(text(&view, cx), "Sketch a parser");
    view.update(cx, |view, cx| {
        view.go(None, cx);
        view.begin_draft(project("tern"), Some("tern".into()), None, cx)
    });
    assert_eq!(text(&view, cx), "");

    // What waits there already stays, and the other is not lost.
    write(&view, "Fix the build", cx);
    leave_project(&view, cx);
    assert_eq!(text(&view, cx), "Sketch a parser");
    view.update(cx, |view, cx| {
        view.go(None, cx);
        view.begin_draft(project("tern"), Some("tern".into()), None, cx)
    });
    assert_eq!(text(&view, cx), "Fix the build");
}
