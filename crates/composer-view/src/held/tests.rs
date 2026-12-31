use gpui_kit::component::input::Textarea;
use gpui_kit::{
    Context, Entity, IntoElement, Render, SharedString, TestAppContext, VisualTestContext, Window,
};
use tern_composer::drafts::Drafts;

use super::Held;

struct View {
    held: Held<&'static str>,
    /// As whoever keeps the drafts does.
    drafts: Drafts<&'static str, super::Staged<super::Preview>>,
}

impl View {
    fn go(&mut self, place: &'static str, cx: &mut Context<Self>) {
        let (from, held) = self.held.leave(Some(place), cx).unwrap();
        let draft = self.drafts.switch(from, held, Some(&place));
        self.held.hold(draft);
        cx.notify();
    }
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
        drafts: Drafts::default(),
    });
    go(&view, "a", cx);
    type_in(&view, text, cx);
    (view, cx)
}

fn go(view: &Entity<View>, place: &'static str, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| view.go(place, cx));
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
        view.go("b", cx);
        assert_eq!(view.held.text(cx), "For b");
        view.go("a", cx);
        assert!(view.held.leave(Some("a"), cx).is_none(), "it is there");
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
fn it_has_room_for_a_draft_until_it_holds_something(cx: &mut TestAppContext) {
    let (view, cx) = view(" \n", cx);
    let is_empty = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        view.read_with(cx, |view, cx| view.held.is_empty(cx))
    };
    assert!(is_empty(cx));
    type_in(&view, "Typed", cx);
    assert!(!is_empty(cx));
    type_in(&view, "", cx);
    // What waits for the next render is held already.
    view.update(cx, |view, cx| {
        view.held.put_text("Back".into());
        assert!(!view.held.is_empty(cx));
        cx.notify();
    });
    assert!(!is_empty(cx));
    assert_eq!(shown(&view, cx), "Back");
}
