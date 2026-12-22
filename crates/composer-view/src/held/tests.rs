use gpui_kit::component::input::Textarea;
use gpui_kit::{
    Context, Entity, IntoElement, Render, SharedString, TestAppContext, VisualTestContext, Window,
};
use tern_composer::drafts::Draft;

use super::Held;

struct View {
    held: Held<&'static str>,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.held.show_waiting(window, cx);
        Textarea::new(&self.held.field)
    }
}

/// A composer on the thread "a", with `text` typed in it.
fn view<'a>(text: &str, cx: &'a mut TestAppContext) -> (Entity<View>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(|window, cx| View {
        held: Held::new(crate::field::new(window, cx)),
    });
    go(&view, "a", cx);
    type_in(&view, text, cx);
    (view, cx)
}

fn go(view: &Entity<View>, place: &'static str, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.held.move_to(Some(place), cx);
        cx.notify();
    });
    cx.run_until_parked();
}

fn type_in(view: &Entity<View>, text: &str, cx: &mut VisualTestContext) {
    let field = view.read_with(cx, |view, _| view.held.field.clone());
    cx.update(|window, cx| {
        field.update(cx, |field, cx| field.set_value(text.to_owned(), window, cx))
    });
}

/// What the field shows.
fn shown(view: &Entity<View>, cx: &mut VisualTestContext) -> SharedString {
    view.read_with(cx, |view, cx| view.held.field.read(cx).value())
}

fn failed(text: &str) -> Draft<super::Staged<super::Preview>> {
    Draft {
        text: text.into(),
        attachments: Vec::new(),
    }
}

#[gpui_kit::test]
fn each_place_shows_its_own_draft(cx: &mut TestAppContext) {
    let (view, cx) = view("For a", cx);
    go(&view, "b", cx);
    assert_eq!(shown(&view, cx), "");
    type_in(&view, "For b", cx);
    go(&view, "a", cx);
    assert_eq!(shown(&view, cx), "For a");

    // Moves before a render carry the text that waits, not the field's.
    view.update(cx, |view, cx| {
        view.held.move_to(Some("b"), cx);
        assert_eq!(view.held.text(cx), "For b");
        view.held.move_to(Some("a"), cx);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(shown(&view, cx), "For a");
    go(&view, "b", cx);
    assert_eq!(shown(&view, cx), "For b");
}

#[gpui_kit::test]
fn a_user_who_only_browsed_leaves_with_their_draft(cx: &mut TestAppContext) {
    let (view, cx) = view("Mine", cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let Held {
                field,
                attachments,
                history,
                ..
            } = &mut view.held;
            field.update(cx, |field, cx| field.focus(window, cx));
            let sent = || vec!["Sent before".into()];
            assert!(history.browse(false, field, attachments, sent, window, cx));
        })
    });
    assert_eq!(shown(&view, cx), "Sent before");
    go(&view, "b", cx);
    go(&view, "a", cx);
    assert_eq!(shown(&view, cx), "Mine");
}

#[gpui_kit::test]
fn a_message_that_did_not_go_comes_back_unless_something_was_typed(cx: &mut TestAppContext) {
    let (view, cx) = view("", cx);
    let give_back = |place, cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| {
            view.held.give_back(place, failed("Failed"), cx);
            cx.notify();
        });
        cx.run_until_parked();
    };
    give_back("a", cx);
    assert_eq!(shown(&view, cx), "Failed");
    type_in(&view, "Typed since", cx);
    give_back("a", cx);
    assert_eq!(shown(&view, cx), "Typed since");
    // One sent from another place waits there.
    give_back("b", cx);
    assert_eq!(shown(&view, cx), "Typed since");
    go(&view, "b", cx);
    assert_eq!(shown(&view, cx), "Failed");
}
