//! A `/side` question never gets lost: one whose side chat does not start
//! goes back to the composer it was typed in, and one that is the side
//! chat's first message is of the side chat's composer.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::ThreadShell;

use super::super::{Restore, SideChatDraft, ThreadView, ThreadViewEvent};
use crate::state::{DraftPlace, ShownTalk};

/// The events the view sent, as `(side chat draft, message command)`.
type Seen = Rc<RefCell<(Option<SideChatDraft>, Option<Command>)>>;

fn shell(id: &str) -> ThreadShell {
    serde_json::from_value(serde_json::json!({
        "id": id, "projectId": "p", "title": id,
        "modelSelection": {"instanceId": "codex", "model": "gpt-5"},
        "runtimeMode": "full-access", "interactionMode": "default",
        "lineage": {"parentThreadId": null, "relationshipToParent": null},
        "status": "idle", "pendingRuntimeRequest": null, "latestVisibleMessage": null,
        "createdAt": "2026-12-11T00:00:00.000Z", "updatedAt": "2026-12-11T00:00:00.000Z",
        "archivedAt": null, "deletedAt": null,
    }))
    .expect("a fake thread reads as the server's")
}

/// A view on `thread`, on a server that forks side chats, and what it sends.
fn view_on<'a>(
    thread: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<ThreadView>, Seen, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(ThreadView::new);
    cx.simulate_resize(size(px(900.), px(750.)));
    let seen: Seen = Rc::default();
    let thread = ThreadId(thread.into());
    view.update(cx, |view, cx| {
        view.open = Some(thread.clone());
        view.leave_place(Some(DraftPlace::Thread(thread.clone())), cx);
        view.show_talk(
            ShownTalk {
                row: Some(shell(&thread.0)),
                ..ShownTalk::nothing()
            },
            Vec::new(),
            cx,
        );
        view.side_chat_support = Some(true);
        let seen = seen.clone();
        cx.subscribe_self(move |_, event: &ThreadViewEvent, _| match event {
            ThreadViewEvent::SideChat(_, draft) => seen.borrow_mut().0 = Some(draft.clone()),
            ThreadViewEvent::Send(command, ..) => seen.borrow_mut().1 = Some(command.clone()),
            _ => {}
        })
        .detach();
    });
    (view, seen, cx)
}

fn type_and_send(view: &Entity<ThreadView>, text: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.held
                .field
                .update(cx, |composer, cx| composer.set_value(text, window, cx));
            view.send(window, cx);
        })
    });
    cx.run_until_parked();
}

fn value(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.held.field.read(cx).value().to_string())
}

#[gpui_kit::test]
fn a_question_for_a_side_chat_goes_back_to_where_it_was_typed(cx: &mut TestAppContext) {
    let (view, seen, cx) = view_on("main", cx);
    type_and_send(&view, "/side 반례가 있을까?", cx);
    assert_eq!(value(&view, cx), "", "the question left the composer");
    let draft = seen
        .borrow_mut()
        .0
        .take()
        .expect("a side chat was asked for");

    let Restore { place, draft } = draft.restore();
    assert_eq!(place, DraftPlace::Thread(ThreadId("main".into())));
    assert_eq!(draft.text, "/side 반례가 있을까?");
}

#[gpui_kit::test]
fn a_question_leaves_the_composer_of_its_side_chat(cx: &mut TestAppContext) {
    let (main, main_seen, cx) = view_on("main", cx);
    type_and_send(&main, "/btw 용어가 뭐였지?", cx);
    let draft = main_seen
        .borrow_mut()
        .0
        .take()
        .expect("a side chat was asked for");

    // The side chat's pane shows it once the shell lists it, and its
    // question goes as the side chat's own message.
    let side_thread = ThreadId("side".into());
    let sent: Seen = Rc::default();
    let left = Rc::new(RefCell::new(None));
    let side = cx.update(|window, cx| {
        let side = cx.new(|cx| {
            let mut view = ThreadView::new(window, cx);
            view.set_side_pane();
            view
        });
        let (sent, left) = (sent.clone(), left.clone());
        cx.subscribe(&side, move |_, event: &ThreadViewEvent, _| match event {
            ThreadViewEvent::Send(command, ..) => sent.borrow_mut().1 = Some(command.clone()),
            ThreadViewEvent::Leaves { typed, message } => {
                *left.borrow_mut() = Some((typed.text.clone(), message.clone()));
            }
            _ => {}
        })
        .detach();
        side
    });
    cx.update(|window, cx| {
        side.update(cx, |view, cx| {
            view.open = Some(side_thread.clone());
            view.leave_place(Some(DraftPlace::Thread(side_thread.clone())), cx);
            // No window draws this view.
            view.held.show_waiting(window, cx);
            view.send_side_chat_question(side_thread.clone(), draft, cx);
        })
    });
    cx.run_until_parked();
    let Some(Command::MessageDispatch {
        thread_id,
        message_id,
        text,
        ..
    }) = sent.borrow_mut().1.take()
    else {
        panic!("the question went as a message");
    };
    assert_eq!(thread_id, side_thread);
    assert_eq!(text, "용어가 뭐였지?");

    // Should the server refuse it, that is where it goes back to.
    let (typed, left) = left.take().expect("it left a composer");
    assert_eq!(left.message, message_id);
    assert_eq!(left.place, DraftPlace::Thread(side_thread));
    assert_eq!(typed, "용어가 뭐였지?");
    // The main thread's composer stays as the user left it.
    assert_eq!(value(&main, cx), "");
}
