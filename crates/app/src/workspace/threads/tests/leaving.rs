//! The thread on screen gives way once the server settled, archived or deleted
//! it. One that the server refused stays, as does the user who went elsewhere
//! before the answer (#1784).

use gpui_kit::{Entity, VisualTestContext, Window};
use jiff::Timestamp;
use tern_core::command::delete_thread;
use tern_core::panel::PanelTab;
use tern_protocol::shell::SettledOverride;
use tern_sidebar::awaited::Origin;
use tern_sidebar::command as sidebar_command;
use tern_sidebar::menus::PickedAction;
use tern_sidebar::undo::{Action, NOTICE_FOR};
use tern_sidebar_view::footer::Page;

use super::*;
use crate::state::{Click, Layer, SidebarChange};
use crate::workspace::test_support::thread;

const REFUSED: &str = "still running background agents";

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// The window with what its server was sent.
struct Scene<'a, F> {
    workspace: Entity<Workspace>,
    sent: F,
    cx: &'a mut VisualTestContext,
}

/// Opens `a` on a server that lists `a`, `b` and `c`, in the sidebar's order.
fn desk(cx: &mut TestAppContext) -> Scene<'_, impl FnMut() -> Vec<Command>> {
    let (workspace, cx) = open_window(cx);
    let (backend, sent) = Backend::record_dispatches();
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.answer_by(backend);
            let threads = ["a", "b", "c"].map(thread).into();
            this.change_shell(|shell| shell.threads = threads, cx);
            this.select(Some(id("a")), cx);
            let listing = this.state.sidebar_listing(Timestamp::now());
            assert_eq!(
                listing.threads().cloned().collect::<Vec<_>>(),
                ["a", "b", "c"].map(id)
            );
        });
    });
    Scene {
        workspace,
        sent,
        cx,
    }
}

impl<F: FnMut() -> Vec<Command>> Scene<'_, F> {
    fn update<R>(
        &mut self,
        update: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let done = self
            .cx
            .update(|window, cx| workspace.update(cx, |this, cx| update(this, window, cx)));
        self.cx.run_until_parked();
        done
    }

    /// The commands that changed a thread, without the visits of those opened.
    fn sent(&mut self) -> Vec<Command> {
        let mut sent = (self.sent)();
        sent.retain(|command| !matches!(command, Command::ThreadVisit { .. }));
        sent
    }

    /// Settles `threads` together from the sidebar, and gives the commands that
    /// went.
    fn settle(&mut self, threads: &[&str]) -> Vec<Command> {
        let threads = threads.iter().map(|thread| id(thread)).collect();
        let origin = Origin::Sidebar;
        self.update(|this, _, cx| this.take(Input::Settle { threads, origin }, cx));
        self.sent()
    }

    fn take(&mut self, command: &Command) {
        let taken = Event::CommandTaken(command.id().clone(), 9);
        self.update(|this, _, cx| receive(this, taken, cx));
    }

    fn refuse(&mut self, command: &Command) {
        let refused = Event::CommandFailed(Refused::of(command), REFUSED.into());
        self.update(|this, _, cx| receive(this, refused, cx));
    }

    /// Has the server send the shell's next change, by its sequence.
    fn change(&mut self, change: impl FnOnce(u64) -> ShellStreamItem) {
        self.update(|this, _, cx| {
            let item = change(this.shell().sequence + 1);
            receive(this, Event::Shell(item), cx)
        });
    }

    /// Has the server send the row of the thread `name` as settled.
    fn send_settled(&mut self, name: &str) {
        let mut row = thread(name);
        row.settled_override = Some(SettledOverride::Settled);
        self.change(|sequence| ShellStreamItem::ThreadUpdated {
            sequence,
            location: ThreadLocation::Active,
            thread: Box::new(row),
        });
    }

    /// Has the server send that `thread` is no longer listed.
    fn remove(&mut self, thread: &str) {
        self.change(|sequence| ShellStreamItem::ThreadRemoved {
            sequence,
            location: ThreadLocation::Active,
            thread_id: id(thread),
        });
    }

    fn open(&mut self) -> Option<String> {
        self.update(|this, _, _| this.state.selected().cloned().map(|thread| thread.0))
    }

    /// Whether a conversation says above its composer that something failed, and
    /// whether the footer does.
    fn says(&mut self) -> (bool, bool) {
        self.update(|this, _, _| {
            let panes = [Pane::Main, Pane::Beside].into_iter();
            let mut failures = panes.map(|pane| this.talk_shown(pane).failure);
            let conversation = failures.any(|failure| failure.is_some());
            (conversation, this.state.failure().is_some())
        })
    }

    fn notice(&mut self) -> Option<(Action, usize)> {
        self.update(|this, _, _| this.state.undo_notice())
    }
}

#[test]
fn the_next_thread_opens_once_the_server_settled_the_one_on_screen() {
    run("leaving::settled_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn settled_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let settles = desk.settle(&["a"]);
    assert_eq!(settles.len(), 1);
    // The notice comes at once, and the thread waits for the answer.
    assert_eq!(desk.notice(), Some((Action::Settled, 1)));
    assert_eq!(desk.open().as_deref(), Some("a"));
    // The shortcut again meanwhile settles it once all the same.
    desk.update(|this, _, cx| this.ask_of_shown(Ask::ToggleSettle, cx));
    assert!(desk.sent().is_empty());
    desk.take(&settles[0]);
    assert_eq!(desk.open().as_deref(), Some("b"));
    assert_eq!(desk.says(), (false, false));

    // Its row can come settled before the answer, out of the list's sight.
    let settles = desk.settle(&["b"]);
    desk.send_settled("a");
    desk.send_settled("b");
    assert_eq!(desk.open().as_deref(), Some("b"));
    desk.take(&settles[0]);
    assert_eq!(desk.open().as_deref(), Some("c"));

    // With none left, a new thread in its project does.
    let settles = desk.settle(&["c"]);
    desk.take(&settles[0]);
    assert_eq!(desk.open(), None);
    let draft = desk.update(|this, _, _| this.state.draft().cloned());
    assert_eq!(draft.unwrap().0, "project");
}

#[test]
fn a_thread_that_was_not_settled_stays_and_says_why() {
    run("leaving::refused_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn refused_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    desk.update(|this, window, cx| {
        this.stage
            .conversations
            .main
            .update(cx, |view, cx| view.fill_draft("Half a thought", window, cx));
    });
    let settles = desk.settle(&["a"]);
    desk.refuse(&settles[0]);
    assert_eq!(desk.open().as_deref(), Some("a"));
    assert_eq!(desk.says(), (false, true));
    assert_eq!(desk.notice(), None);
    let typed = desk.update(|this, _, cx| this.stage.conversations.main.read(cx).typed(cx));
    assert_eq!(typed, "Half a thought");

    // It can be settled again.
    let settles = desk.settle(&["a"]);
    desk.take(&settles[0]);
    assert_eq!(desk.open().as_deref(), Some("b"));
}

#[test]
fn of_several_settled_together_the_one_on_screen_decides() {
    run("leaving::several_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn several_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let settles = desk.settle(&["a", "b", "c"]);
    assert_eq!(desk.notice(), Some((Action::Settled, 3)));
    desk.take(&settles[1]);
    desk.take(&settles[2]);
    desk.refuse(&settles[0]);
    assert_eq!(desk.open().as_deref(), Some("a"));
    assert_eq!(desk.says(), (false, true));
    // The notice counts those that were settled, and undoes them alone.
    assert_eq!(desk.notice(), Some((Action::Settled, 2)));
    desk.update(|this, _, cx| this.take(Input::Undo(Timestamp::now()), cx));
    let undone: Vec<_> = desk
        .sent()
        .iter()
        .filter_map(|command| match command {
            Command::ThreadUnsettle { thread_id, .. } => Some(thread_id.0.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(undone, ["b", "c"]);

    // Another that was refused is still open, so it comes next. What the
    // server has not answered yet is passed over.
    let settles = desk.settle(&["a", "b", "c"]);
    desk.refuse(&settles[2]);
    assert_eq!(desk.says(), (false, true));
    desk.take(&settles[0]);
    assert_eq!(desk.open().as_deref(), Some("c"));
}

#[test]
fn a_user_who_went_elsewhere_before_the_answer_stays_there() {
    run("leaving::elsewhere_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn elsewhere_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    for refused in [false, true] {
        let settles = desk.settle(&["a"]);
        desk.update(|this, _, cx| this.select(Some(id("c")), cx));
        if refused {
            desk.refuse(&settles[0]);
            assert_eq!(desk.says(), (false, true));
        } else {
            desk.take(&settles[0]);
        }
        assert_eq!(desk.open().as_deref(), Some("c"));

        // Back on it, too.
        desk.update(|this, _, cx| this.select(Some(id("a")), cx));
        let settles = desk.settle(&["a"]);
        desk.update(|this, _, cx| this.select(Some(id("c")), cx));
        desk.update(|this, _, cx| this.select(Some(id("a")), cx));
        desk.take(&settles[0]);
        assert_eq!(desk.open().as_deref(), Some("a"));
    }

    let settles = desk.settle(&["a"]);
    desk.update(|this, window, cx| this.open_page(Page::Archive, window, cx));
    desk.take(&settles[0]);
    assert!(desk.update(|this, _, _| this.state.is_open(Layer::Archive)));
    assert_eq!(desk.open().as_deref(), Some("a"));
}

#[test]
fn an_answer_that_comes_after_the_window_left_the_server_opens_nothing() {
    run("leaving::other_server_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn other_server_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let (home, other) = (
        ServerKey(SERVER.into()),
        ServerKey("wss://other.invalid".into()),
    );
    desk.update(|this, _, cx| {
        let (backend, _) = Backend::record_requests();
        let mut shell = this.shell().clone();
        shell.threads = vec![thread("z")];
        this.add_server(&other, backend, shell, cx);
    });
    for refused in [false, true] {
        for back in [false, true] {
            desk.update(|this, _, cx| this.select(Some(id("a")), cx));
            let settles = desk.settle(&["a"]);
            desk.update(|this, _, cx| {
                this.switch_to(&other, cx);
                this.select(Some(id("z")), cx);
                if back {
                    this.switch_to(&home, cx);
                    this.select(Some(id("a")), cx);
                }
            });
            if refused {
                desk.refuse(&settles[0]);
            } else {
                desk.take(&settles[0]);
            }
            let open = if back { "a" } else { "z" };
            assert_eq!(desk.open().as_deref(), Some(open));
            // It is said once, where the user reads it: with the thread on
            // screen again, above its composer.
            let says = (refused && back, refused && !back);
            assert_eq!(desk.says(), says, "refused: {refused}, back: {back}");
            desk.update(|this, _, cx| {
                this.switch_to(&home, cx);
                this.forget_failure(cx);
            });
        }
    }
}

/// Presses the shortcut that settles the thread on screen, and gives the
/// command that went.
fn press_settle<F: FnMut() -> Vec<Command>>(desk: &mut Scene<'_, F>) -> Command {
    desk.update(|this, _, cx| this.ask_of_shown(Ask::ToggleSettle, cx));
    let [settle] = desk.sent().try_into().expect("it goes once");
    settle
}

#[test]
fn what_was_pressed_at_the_conversation_is_said_there() {
    run("leaving::at_conversation_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn at_conversation_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let settle = press_settle(&mut desk);
    desk.refuse(&settle);
    assert_eq!(desk.says(), (true, false));
    // It is of the thread the user leaves.
    desk.update(|this, _, cx| this.select(Some(id("b")), cx));
    assert_eq!(desk.says(), (false, false));

    desk.update(|this, _, cx| this.ask_of_shown(Ask::TogglePin, cx));
    let [pin] = desk.sent().try_into().expect("the pin goes");
    desk.refuse(&pin);
    assert_eq!(desk.says(), (true, false));

    // With a page in the conversation's place, the footer is what shows.
    desk.update(|this, _, cx| this.select(Some(id("a")), cx));
    let settle = press_settle(&mut desk);
    desk.update(|this, window, cx| this.open_page(Page::Archive, window, cx));
    desk.refuse(&settle);
    assert_eq!(desk.says(), (false, true));
}

// Two shortcuts can come before the window is drawn between them, or a click may
// have been on its way: the user has not seen the thread that took the place.
#[test]
fn what_was_pressed_for_a_thread_that_gave_way_is_not_done_to_the_next() {
    run("leaving::given_way_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn given_way_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    desk.update(|this, _, cx| {
        this.select(Some(id("b")), cx);
        this.ask_of_shown(Ask::ToggleSettle, cx);
        this.ask_of_shown(Ask::TogglePin, cx);
    });
    assert!(desk.sent().is_empty());
    // It is drawn now.
    let settle = press_settle(&mut desk);
    assert!(matches!(settle, Command::ThreadSettle { thread_id, .. } if thread_id == id("b")));
}

// Nobody could read the footer then.
#[test]
fn with_the_sidebar_put_away_the_conversation_on_screen_says_every_refusal() {
    run("leaving::sidebar_hidden_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn sidebar_hidden_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    desk.update(|this, _, cx| this.hide_sidebar(true, cx));
    // Of the thread on screen, of one the user left meanwhile, and with none
    // open, which leaves it to the footer for when the sidebar is back.
    for (next, says) in [
        (Some("a"), (true, false)),
        (Some("c"), (true, false)),
        (None, (false, true)),
    ] {
        desk.update(|this, _, cx| this.select(Some(id("b")), cx));
        desk.update(|this, _, cx| this.select(Some(id("a")), cx));
        let settles = desk.settle(&["a"]);
        desk.update(|this, _, cx| this.select(next.map(id), cx));
        assert_eq!(desk.says(), (false, false), "{next:?}");
        desk.refuse(&settles[0]);
        assert_eq!(desk.says(), says, "{next:?}");
    }

    // Under a page, it is there once the user is back.
    desk.update(|this, _, cx| this.select(Some(id("a")), cx));
    let settles = desk.settle(&["a"]);
    desk.update(|this, window, cx| this.open_page(Page::Archive, window, cx));
    desk.refuse(&settles[0]);
    desk.update(|this, window, cx| this.go_back(window, cx));
    assert_eq!(desk.says(), (true, false));
}

#[test]
fn undoing_a_settle_before_its_answer_keeps_the_thread_on_screen() {
    run("leaving::undone_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn undone_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let settles = desk.settle(&["a"]);
    desk.update(|this, _, cx| this.take(Input::Undo(Timestamp::now()), cx));
    desk.take(&settles[0]);
    assert_eq!(desk.open().as_deref(), Some("a"));
}

#[test]
fn archiving_snoozing_and_deleting_leave_the_thread_only_once_done() {
    run("leaving::other_actions_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn other_actions_in_scratch(cx: &mut TestAppContext) {
    type Make = fn() -> Command;
    // With whether the thread stays on screen once it is done.
    let actions: [(Make, bool); 5] = [
        (|| sidebar_command::archive_thread(id("a")), false),
        (|| delete_thread(id("a")), false),
        (
            || sidebar_command::snooze_thread(id("a"), "2100-01-01T00:00:00Z".into()),
            true,
        ),
        (|| sidebar_command::pin_thread(id("a"), None), true),
        (|| sidebar_command::unpin_thread(id("a")), true),
    ];
    let mut desk = desk(cx);
    for (make, stays) in actions {
        desk.update(|this, _, cx| {
            let threads = ["a", "b"].map(thread).into();
            this.change_shell(|shell| shell.threads = threads, cx);
            this.select(Some(id("a")), cx);
        });
        desk.sent();
        for refused in [true, false] {
            // As a menu's item, twice.
            for _ in 0..2 {
                desk.update(|this, _, cx| this.dispatch(make(), cx));
            }
            let [command] = desk.sent().try_into().expect("it goes once");
            assert_eq!(desk.open().as_deref(), Some("a"));
            if refused {
                desk.refuse(&command);
                assert_eq!(desk.says(), (false, true), "{command:?}");
                assert_eq!(desk.notice(), None, "{command:?}");
            } else {
                desk.take(&command);
                if !stays {
                    desk.remove("a");
                }
            }
            let open = (refused || stays).then_some("a");
            assert_eq!(desk.open().as_deref(), open, "{command:?}");
        }
        desk.cx.executor().advance_clock(NOTICE_FOR);
    }

    // The menu of picked threads archives through the same way.
    desk.update(|this, _, cx| {
        let threads = ["a", "b"].map(thread).into();
        this.change_shell(|shell| shell.threads = threads, cx);
        this.select(Some(id("a")), cx);
        let picks = SidebarChange::Clicked {
            thread: id("b"),
            click: Click::Pick,
            time: Timestamp::now(),
        };
        this.change_sidebar(picks, cx);
        this.act_on_picked(PickedAction::Archive, cx);
    });
    let archives = desk.sent();
    assert_eq!(desk.notice(), Some((Action::Archived, 2)));
    for archive in &archives {
        desk.refuse(archive);
    }
    assert_eq!(desk.notice(), None);
    assert_eq!(desk.open().as_deref(), Some("a"));
}

#[test]
fn a_side_chat_closes_once_the_server_deleted_it() {
    run("leaving::side_chat_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn side_chat_in_scratch(cx: &mut TestAppContext) {
    let tab = PanelTab::SideChat(id("side"));
    let mut desk = desk(cx);
    // The answer and the row's end come in either order.
    for row_first in [false, true] {
        desk.update(|this, _, cx| {
            this.change_shell(|shell| shell.threads.push(thread("side")), cx);
            this.open_side_chat("a", "side", cx);
        });
        desk.sent();
        let delete = |desk: &mut Scene<'_, _>| {
            for _ in 0..2 {
                desk.update(|this: &mut Workspace, _, cx| this.delete_side_chat(&id("side"), cx));
            }
            let [command] = desk.sent().try_into().expect("it goes once");
            assert!(desk.update(|this, _, _| this.panel().tabs().is_active(&tab)));
            command
        };
        let refused = delete(&mut desk);
        desk.refuse(&refused);
        // The tab says it, and not the conversation beside it.
        desk.update(|this, _, _| {
            assert!(this.panel().tabs().is_active(&tab));
            assert!(this.talk_shown(Pane::Beside).failure.is_some());
            assert!(this.talk_shown(Pane::Main).failure.is_none());
            assert!(this.state.failure().is_none());
        });

        let taken = delete(&mut desk);
        if row_first {
            desk.remove("side");
        } else {
            desk.take(&taken);
        }
        assert!(!desk.update(|this, _, _| this.panel().tabs().contains(&tab)));
        if row_first {
            desk.take(&taken);
        } else {
            desk.remove("side");
        }
        assert!(!desk.update(|this, _, _| this.panel().tabs().contains(&tab)));
    }
}
