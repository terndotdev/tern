//! Whoever asked for a side chat hears once how that went, and what is asked of the
//! server for it names that side chat alone.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{Context, Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use tern_backend::{Backend, Event};
use tern_composer_view::card::Host as _;
use tern_conversation::side_chat::Fork;
use tern_core::Shell;
use tern_core::command::{Attempt, Refused};
use tern_core::panel::{PanelTab, owners::Owner};
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::preview_automation::PanelTarget;
use tern_protocol::shell::{ShellStreamItem, ThreadLocation};

use crate::state::{Pane, SideChatEnd};
use crate::workspace::panel_agents::finish;
use crate::workspace::preview_agents::OTHER_SERVER;
use crate::workspace::test_support::{self, SERVER, open_window, thread};
use crate::workspace::{ServerKey, Workspace};

const OTHER: &str = "ws://other.invalid";
/// Longer than a side chat may take to be listed.
const TOO_LONG: Duration = Duration::from_secs(21);
const NOT_STARTED: &str = "The side chat did not start: ";
const CLOSED: &str = "The side chat was closed as it opened.";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn server(key: &str) -> ServerKey {
    ServerKey(key.into())
}

/// The window, with what its server was sent.
struct Desk<'a> {
    workspace: Entity<Workspace>,
    sent: Box<dyn FnMut() -> Vec<Command>>,
    cx: &'a mut VisualTestContext,
}

/// What an agent was answered, each time.
type Answers = Rc<RefCell<Vec<Result<Value, String>>>>;

/// Has the server on screen fork side chats, and opens `a`. Gives what it is sent from now on.
fn serve(this: &mut Workspace, cx: &mut Context<Workspace>) -> Box<dyn FnMut() -> Vec<Command>> {
    let (backend, sent) = Backend::record_dispatches();
    this.answer_by(backend);
    let config = json!({ "providers": [], "environment": {
        "environmentId": "home", "capabilities": { "sideChats": true },
    } });
    let config = Event::Config(serde_json::from_value(config).unwrap());
    this.receive(&server(SERVER), config, cx);
    this.select(Some(id("a")), cx);
    Box::new(sent)
}

/// Opens `a` on a server that lists `a` and `b`.
fn desk(cx: &mut TestAppContext) -> Desk<'_> {
    let (workspace, cx) = open_window(cx);
    let sent = workspace.update(cx, serve);
    cx.run_until_parked();
    Desk {
        workspace,
        sent,
        cx,
    }
}

impl Desk<'_> {
    fn update<R>(
        &mut self,
        update: impl FnOnce(&mut Workspace, &mut Context<Workspace>) -> R,
    ) -> R {
        let done = self.cx.update(|_, cx| self.workspace.update(cx, update));
        self.cx.run_until_parked();
        done
    }

    /// Has the agent of `thread` ask for a side chat.
    fn ask(&mut self, thread: &str) -> Answers {
        let answers = Answers::default();
        let (told, thread) = (answers.clone(), id(thread));
        self.cx.update(|window, cx| {
            self.workspace.update(cx, |this, cx| {
                let doing = this.open_agents_panel(&thread, PanelTarget::SideChat, window, cx);
                let deadline = cx.background_executor().now() + Duration::from_secs(60);
                cx.spawn(async move |this, cx| {
                    let answer = match doing {
                        Ok(doing) => finish(&this, &thread, doing, deadline, cx).await,
                        Err(why) => Err(why),
                    };
                    told.borrow_mut().push(answer);
                })
                .detach();
            });
        });
        self.cx.run_until_parked();
        answers
    }

    /// The side chats forked since the last time, by the thread each is of.
    fn forked(&mut self) -> Vec<(ThreadId, ThreadId)> {
        let sent = (self.sent)().into_iter();
        sent.filter_map(|command| match command {
            Command::ThreadFork {
                source_thread_id,
                target_thread_id,
                ..
            } => Some((source_thread_id, target_thread_id)),
            _ => None,
        })
        .collect()
    }

    /// Has the agent of `thread` ask for a side chat, which the server is asked to fork.
    fn fork(&mut self, thread: &str) -> (Answers, ThreadId) {
        let answers = self.ask(thread);
        let [(source, side)] = self.forked().try_into().expect("one thread is forked");
        assert_eq!(source, id(thread));
        assert!(answers.borrow().is_empty(), "it waits for the list");
        (answers, side)
    }

    /// The threads to delete that the server was sent since the last time, each only if
    /// nothing was said there.
    fn deleted(&mut self) -> Vec<ThreadId> {
        let sent = (self.sent)().into_iter();
        sent.filter_map(|command| match command {
            Command::ThreadDelete {
                thread_id,
                only_if_unused,
                ..
            } => {
                assert!(only_if_unused);
                Some(thread_id)
            }
            _ => None,
        })
        .collect()
    }

    /// Asks `question` aside from the thread on screen, and gives the side chat that is
    /// forked for it.
    fn ask_aside(&mut self, question: &str) -> ThreadId {
        let main = self.update(|this, _| this.stage.conversations.main.clone());
        self.fill(&format!("/side {question}"));
        self.cx.update(|window, cx| {
            main.update(cx, |view, cx| {
                view.send_clicked(Modifiers::default(), window, cx)
            });
        });
        self.cx.run_until_parked();
        let [(_, side)] = self.forked().try_into().expect("the thread is forked");
        side
    }

    /// The messages sent since the last time, by the thread each goes to.
    fn said(&mut self) -> Vec<(ThreadId, String)> {
        let sent = (self.sent)().into_iter();
        sent.filter_map(|command| match command {
            Command::MessageDispatch {
                thread_id, text, ..
            } => Some((thread_id, text)),
            _ => None,
        })
        .collect()
    }

    /// Types `text` in the composer of the thread on screen.
    fn fill(&mut self, text: &str) {
        let main = self.update(|this, _| this.stage.conversations.main.clone());
        self.cx.update(|window, cx| {
            main.update(cx, |view, cx| view.fill_draft(text.into(), window, cx));
            window.draw(cx).clear(cx);
        });
        self.cx.run_until_parked();
    }

    fn typed(&mut self) -> String {
        self.update(|this, cx| this.stage.conversations.main.read(cx).typed(cx))
    }

    fn wait_too_long(&mut self) {
        self.cx.executor().advance_clock(TOO_LONG);
        self.cx.run_until_parked();
    }
}

fn change(
    this: &mut Workspace,
    change: impl FnOnce(u64) -> ShellStreamItem,
    cx: &mut Context<Workspace>,
) {
    let item = change(this.shell().sequence + 1);
    this.receive(&server(SERVER), Event::Shell(item), cx);
}

/// Has the server list `side`.
fn list(this: &mut Workspace, side: &ThreadId, cx: &mut Context<Workspace>) {
    let row = Box::new(thread(side.as_str()));
    let listed = |sequence| ShellStreamItem::ThreadUpdated {
        sequence,
        location: ThreadLocation::Active,
        thread: row,
    };
    change(this, listed, cx);
}

/// Has the server no longer list `gone`.
fn unlist(this: &mut Workspace, gone: &ThreadId, cx: &mut Context<Workspace>) {
    let removed = |sequence| ShellStreamItem::ThreadRemoved {
        sequence,
        location: ThreadLocation::Active,
        thread_id: gone.clone(),
    };
    change(this, removed, cx);
}

/// Whether the panel of `thread` has the tab of `side` in front.
fn shows(this: &Workspace, thread: &str, side: &ThreadId) -> bool {
    let panel = this.state.panel_of(&Owner::Thread(id(thread)));
    panel.is_some_and(|panel| panel.tabs().is_active(&PanelTab::SideChat(side.clone())))
}

#[track_caller]
fn heard(answers: &Answers) -> Result<Value, String> {
    let mut answers = answers.borrow_mut();
    assert_eq!(answers.len(), 1, "it hears once: {answers:?}");
    answers.remove(0)
}

fn opened(side: &ThreadId, visible: bool) -> Result<Value, String> {
    Ok(json!({ "visible": visible, "sideChatThreadId": side }))
}

#[test]
fn an_agent_hears_that_its_side_chat_opened_once_it_is_listed() {
    run("listed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn listed_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    // The thread on screen and one that is not.
    for (parent, on_screen) in [("a", true), ("b", false)] {
        let (answers, side) = desk.fork(parent);
        desk.update(|this, cx| list(this, &side, cx));
        assert_eq!(heard(&answers), opened(&side, on_screen), "{parent}");
        assert!(
            desk.update(|this, _| shows(this, parent, &side)),
            "{parent}"
        );
        assert_eq!(
            desk.update(|this, _| this.state.selected().cloned()),
            Some(id("a"))
        );

        // It has one now, which is shown and not forked again.
        let again = desk.ask(parent);
        assert_eq!(heard(&again), opened(&side, on_screen), "{parent}");
        assert_eq!(desk.forked(), [], "{parent}");

        // The time it had to be listed in ends nothing any more.
        desk.wait_too_long();
        assert_eq!(desk.deleted(), [], "{parent}");
        assert!(answers.borrow().is_empty(), "{parent}");
    }
}

#[test]
fn an_agent_hears_why_its_side_chat_did_not_start() {
    run("not_started_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn not_started_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let (refused, side) = desk.fork("a");
    // One at a time, whoever asks.
    let busy = desk.ask("b");
    assert!(heard(&busy).unwrap_err().starts_with("Another side chat"));
    assert_eq!(desk.forked(), []);
    desk.update(|this, cx| {
        let fork = Refused {
            fork: Some(side.clone()),
            ..Refused::request(Attempt::Action, Some(id("a")))
        };
        let failed = Event::CommandFailed(fork, "no room".into());
        this.receive(&server(SERVER), failed, cx);
    });
    assert_eq!(heard(&refused), Err(format!("{NOT_STARTED}no room")));
    desk.wait_too_long();
    assert_eq!(desk.deleted(), [], "the server made none");

    // Not listed in time, it is deleted if it is there all the same, and no other is.
    let (late, side) = desk.fork("a");
    desk.wait_too_long();
    assert!(heard(&late).unwrap_err().starts_with(NOT_STARTED));
    assert_eq!(desk.deleted(), std::slice::from_ref(&side));
    desk.update(|this, cx| list(this, &side, cx));
    assert!(!desk.update(|this, _| shows(this, "a", &side)));
    assert!(late.borrow().is_empty());

    // Another can start by then.
    let (next, side) = desk.fork("a");
    desk.update(|this, cx| list(this, &side, cx));
    assert_eq!(heard(&next), opened(&side, true));
}

#[test]
fn an_agent_hears_that_the_window_left_its_server() {
    run("left_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn left_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    desk.update(|this, cx| {
        this.add_server(&server(OTHER), Backend::unconnected(), Shell::default(), cx);
    });
    let (left, side) = desk.fork("a");
    desk.update(|this, cx| this.switch_to(&server(OTHER), cx));
    assert_eq!(heard(&left), Err(OTHER_SERVER.into()));
    desk.update(|this, cx| {
        this.switch_to(&server(SERVER), cx);
        this.select(Some(id("a")), cx);
        list(this, &side, cx);
    });
    assert!(!desk.update(|this, _| shows(this, "a", &side)));
    desk.wait_too_long();
    assert_eq!(desk.deleted(), []);

    let (removed, _) = desk.fork("a");
    desk.update(|this, cx| this.drop_server(&server(SERVER), cx));
    assert_eq!(heard(&removed), Err(OTHER_SERVER.into()));
}

#[test]
fn an_agent_hears_that_its_side_chat_closed_as_it_opened() {
    run("closed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn closed_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let (closed, side) = desk.fork("a");
    desk.update(|this, cx| {
        list(this, &side, cx);
        this.close_panel_tab(&PanelTab::SideChat(side.clone()), cx);
    });
    assert_eq!(heard(&closed), Err(CLOSED.into()));
    assert_eq!(desk.deleted(), [side]);

    // Its thread goes in the same update.
    let (gone, side) = desk.fork("b");
    desk.update(|this, cx| {
        list(this, &side, cx);
        unlist(this, &id("b"), cx);
    });
    assert_eq!(heard(&gone), Err(CLOSED.into()));
    assert_eq!(desk.deleted(), []);

    // So does that of a question, which has gone to the side chat by then.
    let side = desk.ask_aside("Is it so?");
    desk.update(|this, cx| {
        list(this, &side, cx);
        unlist(this, &id("a"), cx);
    });
    assert_eq!(desk.said(), [(side, "Is it so?".into())]);
    desk.update(|this, cx| {
        list(this, &id("a"), cx);
        this.select(Some(id("a")), cx);
    });
    assert_eq!(desk.typed(), "");
}

#[test]
fn a_side_chat_that_is_listed_just_in_time_opens() {
    run("just_in_time_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn just_in_time_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let (answers, side) = desk.fork("a");
    let late = Duration::from_millis(19_900);
    desk.cx.executor().advance_clock(late);
    assert!(answers.borrow().is_empty());
    desk.update(|this, cx| list(this, &side, cx));
    desk.cx.executor().advance_clock(TOO_LONG - late);
    assert_eq!(heard(&answers), opened(&side, true));
    assert_eq!(desk.deleted(), []);
    assert!(desk.update(|this, _| shows(this, "a", &side)));
}

#[test]
fn a_side_chat_that_is_gone_keeps_its_tab_and_goes_with_its_thread() {
    run("gone_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn gone_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let (_, side) = desk.fork("a");
    desk.update(|this, cx| {
        list(this, &side, cx);
        this.select(Some(id("b")), cx);
        unlist(this, &side, cx);
        this.select(Some(id("a")), cx);
    });
    // The tab says that it was deleted elsewhere.
    assert!(desk.update(|this, _| shows(this, "a", &side) && this.side_chat_gone(&side)));

    desk.update(|this, cx| {
        unlist(this, &id("a"), cx);
        list(this, &id("a"), cx);
        this.select(Some(id("a")), cx);
    });
    assert!(!desk.update(|this, _| shows(this, "a", &side)));
    assert_eq!(desk.deleted(), [], "it was gone already");
}

#[test]
fn a_question_goes_to_its_side_chat_once_that_is_listed() {
    run("question_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn question_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let first = desk.ask_aside("Is it so?");
    // The user went on, which takes nothing from it.
    desk.update(|this, cx| {
        this.select(Some(id("b")), cx);
        list(this, &first, cx);
    });
    assert_eq!(desk.said(), [(first.clone(), "Is it so?".into())]);
    assert!(desk.update(|this, _| this.panel().tabs().is_empty()));
    desk.update(|this, cx| this.select(Some(id("a")), cx));
    assert!(desk.update(|this, _| shows(this, "a", &first)));

    // The next one takes its place beside the thread.
    let second = desk.ask_aside("And now?");
    desk.update(|this, cx| list(this, &second, cx));
    let sent = (desk.sent)();
    let deletes = sent.iter().filter(|command| {
        matches!(command, Command::ThreadDelete { thread_id, only_if_unused: true, .. }
            if *thread_id == first)
    });
    assert_eq!(deletes.count(), 1);
    let tabs = desk.update(|this, _| this.panel().tabs().tabs().to_vec());
    assert_eq!(tabs, [PanelTab::SideChat(second)]);
}

#[test]
fn an_end_that_nobody_waits_for_changes_nothing() {
    run("nobody_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn nobody_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let (answers, side) = desk.fork("a");
    desk.fill("Something else");
    desk.update(|this, cx| {
        for end in [
            SideChatEnd::Listed,
            SideChatEnd::Refused("no room".into()),
            SideChatEnd::TooLate,
            SideChatEnd::ParentGone,
            SideChatEnd::Left,
        ] {
            this.side_chat_ended(Fork::of(id("a")), end, false, cx);
        }
        assert!(this.state.failure().is_none());
        assert!(this.talk_shown(Pane::Main).failure.is_none());
    });
    assert!(answers.borrow().is_empty());
    assert_eq!(desk.said(), []);
    desk.update(|this, cx| list(this, &side, cx));
    assert_eq!(heard(&answers), opened(&side, true));
}

#[test]
fn a_question_comes_back_to_its_composer_as_the_window_leaves_the_server() {
    run("left_question_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn left_question_in_scratch(cx: &mut TestAppContext) {
    type Leave = fn(&mut Workspace, &mut Context<Workspace>);
    let leaves: [(&str, Leave); 2] = [
        ("for another server", |this, cx| {
            this.switch_to(&server(OTHER), cx);
            this.switch_to(&server(SERVER), cx);
        }),
        ("as it is paired again", |this, cx| {
            let shell = this.shell().clone();
            let started = (
                Backend::unconnected(),
                tokio::sync::mpsc::unbounded_channel(),
            );
            this.finish_start(server(SERVER), "again".into(), Ok(started), cx);
            this.change_shell(|now| *now = shell, cx);
        }),
    ];
    let mut desk = desk(cx);
    desk.update(|this, cx| {
        this.add_server(&server(OTHER), Backend::unconnected(), Shell::default(), cx);
    });
    for typed in ["", "Something else"] {
        // Each in a thread of its own, whose composer holds nothing of the other.
        for (thread, (name, leave)) in ["a", "b"].into_iter().zip(leaves) {
            desk.sent = desk.update(serve);
            desk.update(|this, cx| this.select(Some(id(thread)), cx));
            desk.ask_aside("Is it so?");
            desk.fill(typed);
            desk.update(leave);
            desk.update(|this, cx| this.select(Some(id(thread)), cx));
            // It is below what was typed there since, as a message that did not go is.
            let expected = if typed.is_empty() {
                "/side Is it so?".to_owned()
            } else {
                format!("{typed}\n\n/side Is it so?")
            };
            assert_eq!(desk.typed(), expected, "{name}");
            assert_eq!(desk.said(), [], "{name}");
        }
    }
}

#[test]
fn a_side_chat_whose_thread_is_gone_sends_nothing() {
    run("parent_gone_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn parent_gone_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let side = desk.ask_aside("Is it so?");
    desk.update(|this, cx| unlist(this, &id("a"), cx));
    desk.update(|this, cx| list(this, &side, cx));
    assert_eq!(desk.deleted(), std::slice::from_ref(&side));
    // It is back with the thread, as one that is taken out of the archive is.
    desk.update(|this, cx| {
        list(this, &id("a"), cx);
        this.select(Some(id("a")), cx);
    });
    assert_eq!(desk.typed(), "/side Is it so?");
    assert!(!desk.update(|this, _| shows(this, "a", &side)));

    let (answers, side) = desk.fork("b");
    desk.update(|this, cx| {
        unlist(this, &id("b"), cx);
        list(this, &side, cx);
    });
    assert!(heard(&answers).unwrap_err().starts_with(NOT_STARTED));
    assert_eq!(desk.deleted(), [side]);
}
