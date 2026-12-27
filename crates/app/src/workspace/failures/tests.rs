//! What a server refused shows in one place that the user sees: the
//! conversation, or the sidebar's footer while no conversation is on screen.

use gpui_kit::{App, Context, Entity, Modifiers, TestAppContext, VisualTestContext, Window};
use tern_backend::{Backend, Event};
use tern_composer_view::card::Host as _;
use tern_connections::servers::ServerKey;
use tern_conversation_view::turns::Host as _;
use tern_core::Shell;
use tern_core::command::{Attempt, Refused};
use tern_core::panel::{PanelTab, ToolTab};
use tern_panel_view::placement::PanelMode;
use tern_protocol::command::Command;
use tern_protocol::ids::{MessageId, ProjectId, ThreadId};
use tern_sidebar_view::footer::{Host as _, Page};

use crate::prefs;
use crate::thread_view::ThreadView;
use crate::workspace::test_support::{
    self, SERVER, fake_server, open_window, receive_workflows, turn_workflows,
};
use crate::workspace::{Links, Workspace, install_listings};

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
    footer: Option<String>,
}

impl Said {
    fn in_conversation(attempt: Attempt, cx: &App) -> Self {
        Self {
            conversation: Some(words(attempt, cx)),
            footer: None,
        }
    }

    fn in_footer(attempt: Attempt, cx: &App) -> Self {
        Self {
            conversation: None,
            footer: Some(words(attempt, cx)),
        }
    }

    const NOWHERE: Self = Self {
        conversation: None,
        footer: None,
    };
}

fn words(attempt: Attempt, cx: &App) -> String {
    tern_composer_view::text::t(cx).failed(attempt, REFUSED)
}

fn said(this: &Workspace, cx: &App) -> Said {
    let t = tern_composer_view::text::t(cx);
    let conversation = this.thread_view.read(cx).failure();
    Said {
        conversation: conversation.map(|(attempt, reason)| t.failed(*attempt, reason)),
        footer: this.error.as_ref().map(|error| error.says(cx)),
    }
}

/// Has the server at `from` refuse a command.
fn refuse(this: &mut Workspace, from: &str, attempt: Attempt, cx: &mut Context<Workspace>) {
    let refused = Event::CommandFailed(Refused::request(attempt, None), REFUSED.into());
    this.receive(&server(from), refused, cx);
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// Sends `text` from the thread's conversation, and gives the id of the
/// message that went.
fn send(workspace: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext) -> MessageId {
    let view = workspace.read_with(cx, |this, _| this.thread_view.clone());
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
        this.servers.active_mut().unwrap().backend = backend;
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.fill_draft(text.into(), window, cx));
    });
    draw(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.send_clicked(Modifiers::default(), window, cx)
        });
    });
    cx.run_until_parked();
    let Some(Command::MessageDispatch { message_id, .. }) = sent().pop() else {
        panic!("the message goes to the server");
    };
    message_id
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
    let conversations: [(&str, Show); 3] = [
        ("a thread", |this, cx| this.select(Some(id("a")), cx)),
        ("a new thread", |this, cx| {
            this.new_thread(ProjectId("project".into()), cx)
        }),
        ("a subagent no list has", |this, cx| {
            this.select_unlisted(id("child"), "Child".into(), Some(id("a")), cx)
        }),
    ];
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            for (name, show) in conversations {
                show(this, cx);
                for attempt in [Attempt::Change, Attempt::Action] {
                    refuse(this, SERVER, attempt, cx);
                    assert_eq!(said(this, cx), Said::in_conversation(attempt, cx), "{name}");
                }
            }

            // What the footer says of something else stays there.
            this.error = Some("a git step failed".into());
            refuse(this, SERVER, Attempt::Change, cx);
            assert_eq!(
                said(this, cx).conversation,
                Some(words(Attempt::Change, cx))
            );
            assert!(said(this, cx).footer.unwrap().contains("a git step failed"));
        });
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
        |this, window, cx| this.open_page(Page::Workflows, window, cx),
        |this, window, cx| this.go_back(window, cx),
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
                this.thread_view.update(cx, |view, cx| view.stop(cx));
                cover(this, window, cx);
                refuse(this, SERVER, Attempt::Action, cx);
                assert_eq!(
                    said(this, cx),
                    Said::in_footer(Attempt::Action, cx),
                    "{name}"
                );
                // What the refusal ends is over all the same.
                assert!(!this.thread_view.read(cx).stopping(), "{name}");

                // Back on it, the conversation does not say it as news.
                uncover(this, window, cx);
                assert_eq!(
                    said(this, cx),
                    Said::in_footer(Attempt::Action, cx),
                    "{name}"
                );
                this.dismiss_error(cx);
                assert_eq!(said(this, cx), Said::NOWHERE, "{name}");
                refuse(this, SERVER, Attempt::Action, cx);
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
            refuse(this, SERVER, Attempt::Change, cx);
            assert_eq!(said(this, cx), in_footer);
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
                refuse(this, SERVER, Attempt::Action, cx);
                uncover(this, window, cx);
                assert_eq!(
                    said(this, cx),
                    Said::in_conversation(Attempt::Action, cx),
                    "{name}"
                );
                this.select(None, cx);
            }
            // With none to go back to, the footer keeps it.
            refuse(this, SERVER, Attempt::Action, cx);
            assert_eq!(said(this, cx), Said::in_footer(Attempt::Action, cx));
        });
    });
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
        let view = workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            this.thread_view.update(cx, |view, _| {
                view.set_side_chat_support(Some(true));
            });
            this.thread_view.clone()
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.fill_draft("/side Is it so?".into(), window, cx)
            });
        });
        draw(cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.send_clicked(Modifiers::default(), window, cx)
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                assert!(this.side_chats.is_starting());
                assert_eq!(this.thread_view.read(cx).typed(cx), "");
                if covered {
                    this.open_page(Page::Archive, window, cx);
                }
                refuse(this, SERVER, Attempt::Action, cx);
                assert!(!this.side_chats.is_starting());
                // Its question is back either way.
                assert_eq!(this.thread_view.read(cx).typed(cx), "/side Is it so?");
                let expected = if covered {
                    Said::in_footer(Attempt::Action, cx)
                } else {
                    Said::in_conversation(Attempt::Action, cx)
                };
                assert_eq!(said(this, cx), expected);
                this.thread_view.update(cx, |view, cx| view.take_draft(cx));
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
    let refuse_send = |this: &mut Workspace, message: MessageId, cx: &mut Context<Workspace>| {
        let refused = Event::SendFailed(message, id("a"), REFUSED.into());
        this.receive(&server(SERVER), refused, cx);
    };
    // One no conversation sent, such as a move's, is the footer's.
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            this.moving_from = Some(id("b"));
            refuse_send(this, MessageId("a move's".into()), cx);
            assert_eq!(said(this, cx), Said::in_footer(Attempt::Action, cx));
            assert_eq!(this.moving_from, None);
            this.dismiss_error(cx);
        });
    });

    let message = send(&workspace, "First", cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            refuse_send(this, message, cx);
            assert_eq!(this.thread_view.read(cx).typed(cx), "First");
            assert_eq!(said(this, cx), Said::in_conversation(Attempt::Message, cx));
        });
    });

    // Its thread is gone from the screen before the answer comes.
    draw(cx);
    let message = send(&workspace, "Second", cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.select(None, cx);
            refuse_send(this, message, cx);
            assert_eq!(said(this, cx), Said::in_footer(Attempt::Message, cx));
            this.select(Some(id("a")), cx);
            assert!(this.thread_view.read(cx).typed(cx).contains("Second"));
            assert_eq!(said(this, cx), Said::in_footer(Attempt::Message, cx));
        });
    });
}

#[test]
fn a_message_from_beside_the_thread_says_why_there_while_its_tab_is_open() {
    run("beside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn beside_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let tab = PanelTab::Subagent(id("child"));
    let beside = workspace.update(cx, |this, cx| {
        this.select(Some(id("a")), cx);
        this.open_subagent_tab(id("child"), cx);
        this.side_view.clone()
    });
    for closed in [false, true] {
        let message = send_from(&beside, &workspace, "Look again", cx);
        cx.update(|_, cx| {
            workspace.update(cx, |this, cx| {
                if closed {
                    this.close_panel_tab(&tab, cx);
                }
                let refused = Event::SendFailed(message, id("a"), REFUSED.into());
                this.receive(&server(SERVER), refused, cx);
                let expected = if closed {
                    Said::in_footer(Attempt::Message, cx)
                } else {
                    Said::NOWHERE
                };
                // The thread's conversation never says it as its own.
                assert_eq!(said(this, cx), expected);
                assert_eq!(this.side_view.read(cx).failure().is_some(), !closed);
            });
        });
        draw(cx);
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
            let other = fake_server(backend, shell, cx);
            this.servers.insert(server(OTHER), other);
            this.select(Some(id("a")), cx);
        });
    });
    // The message goes to the server that is then left.
    let message = send(&workspace, "Wait for me", cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.switch_to(&server(OTHER), cx);
            this.select(Some(id("theirs")), cx);
            this.thread_view.update(cx, |view, cx| view.stop(cx));
            this.moving_from = Some(id("theirs"));
            let name = this.server_name(&server(SERVER)).unwrap();
            let of_home = |attempt, cx: &App| Said {
                conversation: None,
                footer: Some(format!("{name}: {}", words(attempt, cx))),
            };

            refuse(this, SERVER, Attempt::Change, cx);
            assert_eq!(said(this, cx), of_home(Attempt::Change, cx));
            // Nothing under way on the server on screen ends with it.
            assert!(this.thread_view.read(cx).stopping());
            assert_eq!(this.moving_from, Some(id("theirs")));

            // Nor does what the conversation says of its own server go.
            refuse(this, OTHER, Attempt::Action, cx);
            this.moving_from = Some(id("theirs"));
            let refused = Event::SendFailed(message, id("a"), REFUSED.into());
            this.receive(&server(SERVER), refused, cx);
            let expected = Said {
                conversation: Some(words(Attempt::Action, cx)),
                ..of_home(Attempt::Message, cx)
            };
            assert_eq!(said(this, cx), expected);
            assert_eq!(this.moving_from, Some(id("theirs")));
            assert_eq!(this.thread_view.read(cx).typed(cx), "");

            // The message waits in the composer it was written in.
            this.switch_to(&server(SERVER), cx);
            this.select(Some(id("a")), cx);
            assert_eq!(this.thread_view.read(cx).typed(cx), "Wait for me");
        });
    });
}
