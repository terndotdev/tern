use gpui_kit::component::input::{Textarea, TextareaState, Undo};
use gpui_kit::{
    App, Context, Entity, IntoElement, Render, SharedString, TestAppContext, VisualTestContext,
    Window,
};
use tern_composer::composer_attachments::{ComposerAttachments, Staged};
use tern_composer::drafts::{Draft, Drafts};
use tern_composer::returned::Returned;

use super::{Held, Preview};

struct View {
    held: Held,
    /// Where it is, and the drafts that it left, as whoever keeps them does.
    place: Option<&'static str>,
    drafts: Drafts<&'static str, Staged<Preview>>,
}

impl View {
    fn go(&mut self, place: &'static str, cx: &mut Context<Self>) {
        let held = self.held.leave(cx);
        let from = self.place.replace(place);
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
        place: None,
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
            let sent = |_: &App| vec!["Sent before".into()];
            assert!(history.browse(false, field, attachments, sent, window, cx));
        })
    });
    assert_eq!(shown(&view, cx), "Sent before");
    go(&view, "b", cx);
    go(&view, "a", cx);
    assert_eq!(shown(&view, cx), "Mine");
}

/// Has the composer take `came` back, as the whole of what came back to it.
fn take_back(view: &Entity<View>, came: Draft<Staged<Preview>>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let files = view.held.attachments.items().iter();
            let files = files.map(|file| file.id.clone()).collect();
            let mut returned = Returned::default();
            returned.came(1, came);
            for insertion in returned.join(&view.held.text(cx), files) {
                view.held.take_back(insertion, window, cx).unwrap();
            }
        })
    });
}

#[gpui_kit::test]
fn what_comes_back_leaves_the_caret_and_the_undo_of_the_user_alone(cx: &mut TestAppContext) {
    let (view, cx) = view("", cx);
    let field = view.read_with(cx, |view, _| view.held.field.clone());
    type Edit<'a> = &'a dyn Fn(&mut TextareaState, &mut Window, &mut Context<TextareaState>);
    let edit = |cx: &mut VisualTestContext, edit: Edit<'_>| {
        cx.update(|window, cx| field.update(cx, |field, cx| edit(field, window, cx)))
    };
    edit(cx, &|field, window, cx| {
        field.focus(window, cx);
        field.insert("Mine ", window, cx);
        field.insert("since", window, cx);
        // From the end to the start of the last word.
        field.set_selected_range_with_direction(5..10, true, cx);
    });

    let mut files = ComposerAttachments::default();
    let chip = files.begin("shot.png", true).chip();
    let text = format!("See {chip} of @me");
    let attachments = files.into_items();
    take_back(&view, Draft { text, attachments }, cx);
    let all = format!("Mine since\n\nSee {chip} of @me");
    assert_eq!(shown(&view, cx), all);
    let held = |view: &Entity<View>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let chips = view.held.field.read(cx).tokens().iter();
            let chips: Vec<_> = chips.map(|chip| all[chip.range()].to_owned()).collect();
            (chips, view.held.attachments.items().len())
        })
    };
    assert_eq!(held(&view, cx), (vec![chip], 1));
    field.read_with(cx, |field, _| {
        assert_eq!(field.selected_range(), 5..10);
        assert!(field.is_selection_reversed());
    });
    // What is typed next goes where the user was.
    edit(cx, &|field, window, cx| field.replace("still", window, cx));
    assert!(shown(&view, cx).starts_with("Mine still\n\nSee "));
    for before in [all.as_str(), "Mine since", "Mine "] {
        cx.dispatch_action(Undo);
        assert_eq!(shown(&view, cx), before);
    }
}

#[gpui_kit::test]
fn what_comes_back_to_an_empty_composer_is_what_it_holds(cx: &mut TestAppContext) {
    let (view, cx) = view(" \n", cx);
    let draft = Draft {
        text: "Back ".into(),
        attachments: Vec::new(),
    };
    take_back(&view, draft.clone(), cx);
    assert_eq!(shown(&view, cx), "Back ");
    // Below what waits for the next render too, which it holds already.
    view.update(cx, |view, _| view.held.put_text("Put".into()));
    take_back(&view, draft, cx);
    assert_eq!(shown(&view, cx), "Put\n\nBack");
}
