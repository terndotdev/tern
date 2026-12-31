//! What a server refused shows in one place that the user sees: the
//! conversation it was sent from, or the sidebar's footer while that is not on
//! screen.

use gpui_kit::{App, Context, Entity, Modifiers, TestAppContext, VisualTestContext, Window};
use tern_backend::{Backend, Event};
use tern_composer_view::card::Host as _;
use tern_connections::servers::ServerKey;
use tern_conversation::facts::{Facts, WaitingApproval};
use tern_core::Shell;
use tern_core::command::{Attempt, Refused};
use tern_core::panel::{PanelTab, ToolTab};
use tern_panel_view::placement::PanelMode;
use tern_protocol::command::Command;
use tern_protocol::ids::{MessageId, ProjectId, RuntimeRequestId, ThreadId};
use tern_protocol::thread::ApprovalDecision;
use tern_sidebar_view::footer::{Host as _, Page};

use crate::prefs;
use crate::state::{AnswerAsk, Input, Pane, TalkAsk, TalkChange, TalkFailure};
use crate::thread_view::ThreadView;
use crate::workspace::test_support::{
    self, SERVER, open_window, receive_workflows, turn_workflows,
};
use crate::workspace::{Links, Workspace, failure_text, install_listings};

mod beside;

const OTHER: &str = "ws://other.invalid";
const REFUSED: &str = "the server said no";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn server(key: &str) -> ServerKey {
    ServerKey(key.into())
}

/// Where the window says what failed.
#[derive(Debug, PartialEq)]
struct Said {
    conversation: Option<String>,
    /// The tab beside the conversation, that shows another thread's.
    tab: Option<String>,
    footer: Option<String>,
}

impl Said {
    fn in_conversation(attempt: Attempt, cx: &App) -> Self {
        Self {
            conversation: Some(words(attempt, cx)),
            ..Self::NOWHERE
        }
    }

    fn in_tab(attempt: Attempt, cx: &App) -> Self {
        Self {
            tab: Some(words(attempt, cx)),
            ..Self::NOWHERE
        }
    }

    fn in_footer(attempt: Attempt, cx: &App) -> Self {
        Self {
            footer: Some(words(attempt, cx)),
            ..Self::NOWHERE
        }
    }

    const NOWHERE: Self = Self {
        conversation: None,
        tab: None,
        footer: None,
    };
}

fn words(attempt: Attempt, cx: &App) -> String {
    tern_composer_view::text::t(cx).failed(attempt, REFUSED)
}

fn said(this: &Workspace, cx: &App) -> Said {
    let t = tern_composer_view::text::t(cx);
    let says = |pane| match this.talk_shown(pane).failure {
        Some(TalkFailure::Of(attempt, reason)) => Some(t.failed(attempt, &reason)),
        Some(TalkFailure::NoFolder(folder)) => panic!("{folder} is there"),
        None => None,
    };
    Said {
        conversation: says(Pane::Main),
        tab: says(Pane::Beside),
        footer: this
            .state
            .failure()
            .map(|failure| failure_text(failure, cx)),
    }
}

/// Has the server on screen refuse what was `attempt`ed for `thread`, or for
/// none.
fn refuse(
    this: &mut Workspace,
    thread: Option<&str>,
    attempt: Attempt,
    cx: &mut Context<Workspace>,
) {
    let from = this.servers().active_key().unwrap().clone();
    refuse_from(this, &from, Refused::request(attempt, thread.map(id)), cx);
}

fn refuse_from(
    this: &mut Workspace,
    from: &ServerKey,
    refused: Refused,
    cx: &mut Context<Workspace>,
) {
    this.receive(from, Event::CommandFailed(refused, REFUSED.into()), cx);
}

/// Has the server on screen refuse `message`, on its way to `thread`.
fn refuse_message(
    this: &mut Workspace,
    message: MessageId,
    thread: &str,
    cx: &mut Context<Workspace>,
) {
    let from = this.servers().active_key().unwrap().clone();
    this.receive(
        &from,
        Event::SendFailed(message, id(thread), REFUSED.to_owned().into()),
        cx,
    );
}

fn an_approval() -> RuntimeRequestId {
    RuntimeRequestId("approval".into())
}

/// Has the thread in `pane` run, and wait for an approval.
fn wait_for_approval(this: &mut Workspace, pane: Pane, cx: &mut Context<Workspace>) {
    let stream = this.state.talk(pane).stream;
    let approval = WaitingApproval {
        request: an_approval(),
        can_respond: true,
    };
    let facts = Facts {
        working: true,
        approvals: vec![approval],
        ..Facts::none()
    };
    this.take(Input::Talk(TalkChange::Told { stream, facts }), cx);
}

/// Presses Stop and answers an approval in `pane`, whose buttons then wait
/// for the server. Gives how the server refuses what went.
fn begin(this: &mut Workspace, pane: Pane, cx: &mut Context<Workspace>) -> Vec<Refused> {
    let (backend, mut sent) = Backend::record_dispatches();
    let before = std::mem::replace(&mut this.active_run_mut().unwrap().backend, backend);
    wait_for_approval(this, pane, cx);
    let stream = this.state.talk(pane).stream;
    let answer = AnswerAsk::Respond {
        request: an_approval(),
        decision: ApprovalDecision::Accept,
    };
    for ask in [TalkAsk::Stop, TalkAsk::Answer(answer)] {
        this.take(Input::Talk(TalkChange::Asked { stream, ask }), cx);
    }
    this.active_run_mut().unwrap().backend = before;
    sent().iter().map(Refused::of).collect()
}

/// Has the server on screen refuse what [`begin`] sent.
fn refuse_begun(this: &mut Workspace, begun: Vec<Refused>, cx: &mut Context<Workspace>) {
    let from = this.servers().active_key().unwrap().clone();
    for refused in begun {
        refuse_from(this, &from, refused, cx);
    }
}

/// Whether what [`begin`] pressed still waits.
fn waits(this: &Workspace, pane: Pane) -> bool {
    let shown = this.talk_shown(pane);
    let responding = shown.responding.contains(&an_approval());
    assert_eq!(shown.stopping, responding, "both were pressed");
    responding
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// Sends `text` from the thread's conversation, and gives the id of the
/// message that went.
fn send(workspace: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext) -> MessageId {
    let view = workspace.read_with(cx, |this, _| this.stage.conversations.main.clone());
    send_from(&view, workspace, text, cx)
}

/// As [`send`], from `view`.
fn send_from(
    view: &Entity<ThreadView>,
    workspace: &Entity<Workspace>,
    text: &str,
    cx: &mut VisualTestContext,
) -> MessageId {
    let (backend, mut sent) = Backend::record_dispatches();
    workspace.update(cx, |this, _| {
        this.answer_by(backend);
    });
    write(view, text, cx);
    let Some(Command::MessageDispatch { message_id, .. }) = sent().pop() else {
        panic!("the message goes to the server");
    };
    message_id
}

/// Types `text` in `view`'s composer and presses its send button.
fn write(view: &Entity<ThreadView>, text: &str, cx: &mut VisualTestContext) {
    fill(view, text, cx);
    draw(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.send_clicked(Modifiers::default(), window, cx)
        });
    });
    cx.run_until_parked();
}

/// Has `view`'s composer hold `text` alone.
fn fill(view: &Entity<ThreadView>, text: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.fill_draft(text.into(), window, cx));
    });
}

#[test]
fn a_conversation_on_screen_says_what_was_refused_and_the_footer_does_not() {
    run("on_screen_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn on_screen_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    type Show = fn(&mut Workspace, &mut Context<Workspace>);
    let conversations: [(Option<&str>, Show); 3] = [
        (Some("a"), |this, cx| this.select(Some(id("a")), cx)),
        // One no list has.
        (Some("child"), |this, cx| {
            this.select_unlisted(id("child"), "Child".into(), Some(id("a")), cx)
        }),
        // A new thread has nothing to refuse of its own yet.
        (None, |this, cx| {
            this.new_thread(ProjectId("project".into()), cx)
        }),
    ];
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            for (thread, show) in conversations {
                show(this, cx);
                // What is no thread's, such as a change to a project, shows
                // there too.
                for (refused, attempt) in [
                    (thread, Attempt::Change),
                    (None, Attempt::Action),
                    (None, Attempt::Change),
                    (thread, Attempt::Action),
                ] {
                    refuse(this, refused, attempt, cx);
                    assert_eq!(said(this, cx), Said::in_conversation(attempt, cx));
                }
            }
            this.select(Some(id("a")), cx);

            // What the footer says of something else stays there.
            this.fail("a git step failed", cx);
            refuse(this, Some("a"), Attempt::Change, cx);
            assert_eq!(
                said(this, cx).conversation,
                Some(words(Attempt::Change, cx))
            );
            assert!(said(this, cx).footer.unwrap().contains("a git step failed"));
        });
    });
}

// Installing Claude Code, a file save or a backup can fail with no server.
#[test]
fn the_footer_says_what_failed_with_no_server_until_another_one_is_shown() {
    run("no_server_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn no_server_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, cx| {
        this.fail(REFUSED, cx);
        this.drop_server(&server(SERVER), cx);
        assert_eq!(said(this, cx), Said::NOWHERE, "the server's went with it");
        assert!(this.servers().is_empty());
        this.fail(REFUSED, cx);
        assert_eq!(said(this, cx), Said::in_footer(Attempt::Action, cx));
        let (backend, _) = Backend::record_requests();
        this.add_server(&server(OTHER), backend, Shell::default(), cx);
        assert_eq!(said(this, cx), Said::in_footer(Attempt::Action, cx));
        this.switch_to(&server(OTHER), cx);
        assert_eq!(said(this, cx), Said::NOWHERE);
    });
}

/// Something that hides the conversation, and what brings it back.
type Cover = (
    &'static str,
    fn(&mut Workspace, &mut Window, &mut Context<Workspace>),
    fn(&mut Workspace, &mut Window, &mut Context<Workspace>),
);

const COVERS: [Cover; 6] = [
    (
        "the archive",
        |this, window, cx| this.open_page(Page::Archive, window, cx),
        |this, window, cx| this.go_back(window, cx),
    ),
    (
        "the pull requests",
        |this, window, cx| this.open_page(Page::PullRequests, window, cx),
        |this, window, cx| this.go_back(window, cx),
    ),
    (
        "the issues",
        |this, window, cx| this.open_page(Page::Issues, window, cx),
        |this, window, cx| this.go_back(window, cx),
    ),
    (
        "the workflows",
        |this, window, cx| this.toggle_workflows(window, cx),
        |this, window, cx| this.toggle_workflows(window, cx),
    ),
    (
        "the settings",
        |this, window, cx| this.open_settings(window, cx),
        |this, window, cx| this.close_settings(window, cx),
    ),
    (
        "a panel that fills the window",
        |this, _, cx| {
            this.open_changes(None, cx);
            prefs::update_panels(|panels| panels.tools.mode = PanelMode::Maximized, cx);
        },
        |this, _, cx| this.close_panel_tab(&PanelTab::Tool(ToolTab::Changes), cx),
    ),
];

/// A window whose pages all open.
fn open_with_pages(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        cx.set_global(Links(workspace.downgrade()));
        install_listings(cx);
        workspace.update(cx, |this, cx| {
            receive_workflows(this, &server(SERVER), cx);
        });
        turn_workflows(true, &workspace, cx);
    });
    (workspace, cx)
}

#[test]
fn the_footer_says_what_was_refused_while_something_hides_the_conversation() {
    run("covered_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn covered_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_pages(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            for (name, cover, uncover) in COVERS {
                this.select(Some(id("a")), cx);
                let begun = begin(this, Pane::Main, cx);
                cover(this, window, cx);
                refuse_begun(this, begun, cx);
                assert_eq!(
                    said(this, cx),
                    Said::in_footer(Attempt::Action, cx),
                    "{name}"
                );
                // What the refusal ends is over all the same.
                assert!(!waits(this, Pane::Main), "{name}");

                // Back on it, the conversation does not say it as news.
                uncover(this, window, cx);
                assert_eq!(
                    said(this, cx),
                    Said::in_footer(Attempt::Action, cx),
                    "{name}"
                );
                this.dismiss_error(cx);
                assert_eq!(said(this, cx), Said::NOWHERE, "{name}");
                refuse(this, Some("a"), Attempt::Action, cx);
                assert_eq!(
                    said(this, cx),
                    Said::in_conversation(Attempt::Action, cx),
                    "{name}"
                );
                this.select(None, cx);
            }
        });
    });
}

#[test]
fn the_footer_says_what_was_refused_with_no_conversation_open() {
    run("none_open_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn none_open_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let in_footer = Said::in_footer(Attempt::Change, cx);
            for thread in [Some("a"), None] {
                this.dismiss_error(cx);
                refuse(this, thread, Attempt::Change, cx);
                assert_eq!(said(this, cx), in_footer);
            }
            // Neither a thread nor a new one opened next says it as its own.
            this.new_thread(ProjectId("project".into()), cx);
            assert_eq!(said(this, cx), in_footer);
            this.select(Some(id("a")), cx);
            assert_eq!(said(this, cx), in_footer);
        });
    });
}

#[test]
fn with_the_sidebar_put_away_the_conversation_says_it_once_it_is_back() {
    run("sidebar_hidden_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn sidebar_hidden_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_pages(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.sidebar_hidden = true;
            for (name, cover, uncover) in COVERS {
                this.select(Some(id("a")), cx);
                cover(this, window, cx);
                refuse(this, Some("a"), Attempt::Action, cx);
                uncover(this, window, cx);
                assert_eq!(
                    said(this, cx),
                    Said::in_conversation(Attempt::Action, cx),
                    "{name}"
                );
                this.select(None, cx);
            }
            // With none to go back to, the footer keeps it.
            refuse(this, Some("a"), Attempt::Action, cx);
            assert_eq!(said(this, cx), Said::in_footer(Attempt::Action, cx));
        });
    });
}

const QUESTION: &str = "/side Is it so?";

/// Opens the thread `a` and asks [`QUESTION`] there, and gives the fork the
/// server is then asked for.
fn ask_aside(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Refused {
    let (backend, mut sent) = Backend::record_dispatches();
    let view = workspace.update(cx, |this, cx| {
        this.answer_by(backend);
        let forks = serde_json::json!({ "providers": [], "environment": {
            "environmentId": "home", "capabilities": { "sideChats": true },
        } });
        let forks = serde_json::from_value(forks).unwrap();
        this.receive(&server(SERVER), Event::Config(forks), cx);
        this.select(Some(id("a")), cx);
        this.stage.conversations.main.clone()
    });
    write(&view, QUESTION, cx);
    workspace.read_with(cx, |this, cx| {
        assert!(this.state.starting_side_chat().is_some());
        assert_eq!(this.stage.conversations.main.read(cx).typed(cx), "");
    });
    let sent = sent();
    let mut forks = sent
        .iter()
        .filter(|command| matches!(command, Command::ThreadFork { .. }));
    Refused::of(forks.next().expect("the thread is forked"))
}

#[test]
fn a_side_chat_that_was_refused_is_said_once_too() {
    run("side_chat_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn side_chat_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    for covered in [false, true] {
        let fork = ask_aside(&workspace, cx);
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                if covered {
                    this.open_page(Page::Archive, window, cx);
                }
                refuse_from(this, &server(SERVER), fork, cx);
                assert!(this.state.starting_side_chat().is_none());
                // Its question is back either way.
                assert_eq!(this.stage.conversations.main.read(cx).typed(cx), QUESTION);
                let expected = if covered {
                    Said::in_footer(Attempt::Action, cx)
                } else {
                    Said::in_conversation(Attempt::Action, cx)
                };
                assert_eq!(said(this, cx), expected);
                this.stage
                    .conversations
                    .main
                    .update(cx, |view, cx| view.take_draft(cx));
                this.select(None, cx);
            });
        });
    }
}

#[test]
fn a_message_that_did_not_go_comes_back_and_says_why_once() {
    run("message_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn message_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    // One no conversation sent, such as a move's, is the footer's.
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            refuse_message(this, MessageId("the move's".into()), "b, moved", cx);
            assert_eq!(said(this, cx), Said::in_footer(Attempt::Action, cx));
            this.dismiss_error(cx);
        });
    });

    let message = send(&workspace, "First", cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            refuse_message(this, message, "a", cx);
            assert_eq!(this.stage.conversations.main.read(cx).typed(cx), "First");
            assert_eq!(said(this, cx), Said::in_conversation(Attempt::Message, cx));
        });
    });

    // Its thread is gone from the screen before the answer comes.
    for next in [None, Some("b")] {
        draw(cx);
        let text = format!("Then to {next:?}");
        let message = send(&workspace, &text, cx);
        cx.update(|_, cx| {
            workspace.update(cx, |this, cx| {
                this.select(next.map(id), cx);
                refuse_message(this, message, "a", cx);
                assert_eq!(said(this, cx), Said::in_footer(Attempt::Message, cx));
                this.select(Some(id("a")), cx);
                assert!(
                    this.stage
                        .conversations
                        .main
                        .read(cx)
                        .typed(cx)
                        .contains(&text)
                );
                assert_eq!(said(this, cx), Said::in_footer(Attempt::Message, cx));
                this.dismiss_error(cx);
            });
        });
    }
}

#[test]
fn the_footer_says_what_a_server_not_on_screen_refused() {
    run("other_server_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn other_server_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let (backend, _) = Backend::record_requests();
            let mut shell = Shell::default();
            shell.threads.push(test_support::thread("theirs"));
            shell.synchronized = true;
            this.add_server(&server(OTHER), backend, shell, cx);
            this.select(Some(id("a")), cx);
        });
    });
    // The message goes to the server that is then left.
    let message = send(&workspace, "Wait for me", cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.switch_to(&server(OTHER), cx);
            this.select(Some(id("theirs")), cx);
            // Two servers can name a thread alike.
            this.open_subagent_tab(id("a"), cx);
            begin(this, Pane::Main, cx);
            begin(this, Pane::Beside, cx);
            let name = this.server_name(&server(SERVER)).unwrap();
            let of_home = |attempt, cx: &App| Said {
                footer: Some(format!("{name}: {}", words(attempt, cx))),
                ..Said::NOWHERE
            };

            for thread in [Some("a"), Some("theirs"), None] {
                let refused = Refused::request(Attempt::Change, thread.map(id));
                refuse_from(this, &server(SERVER), refused, cx);
                assert_eq!(said(this, cx), of_home(Attempt::Change, cx));
                // Nothing under way on the server on screen ends with it.
                assert!(waits(this, Pane::Main));
                assert!(waits(this, Pane::Beside));
                this.dismiss_error(cx);
            }

            // Nor does what the conversation says of its own server go.
            refuse(this, Some("theirs"), Attempt::Action, cx);
            let refused = Event::SendFailed(message, id("a"), REFUSED.to_owned().into());
            this.receive(&server(SERVER), refused, cx);
            let expected = Said {
                conversation: Some(words(Attempt::Action, cx)),
                ..of_home(Attempt::Message, cx)
            };
            assert_eq!(said(this, cx), expected);
            assert_eq!(this.stage.conversations.main.read(cx).typed(cx), "");

            // The message waits in the composer it was written in.
            this.switch_to(&server(SERVER), cx);
            this.select(Some(id("a")), cx);
            assert_eq!(
                this.stage.conversations.main.read(cx).typed(cx),
                "Wait for me"
            );
        });
    });
}
