//! With another thread's conversation in a tab beside the one on screen, each
//! says what was refused of its own thread, and none of the other's.

use gpui_kit::component::WindowExt as _;
use tern_backend::Recorded;
use tern_protocol::server::ServerConfig;
use tern_providers_interface::provider_status::CLAUDE_SDK_MISSING;

use super::*;
use crate::state::{
    ClaudeSetupChange, DraftPlace, Input, PageChange, TabChange, TerminalAct, TerminalChange,
};

/// A tab beside `a` that shows the thread `child`, and what opens it.
type Tab = (PanelTab, fn(&mut Workspace, &mut Context<Workspace>));

fn tabs() -> [Tab; 2] {
    [
        (PanelTab::Subagent(id("child")), |this, cx| {
            this.open_subagent_tab(id("child"), cx)
        }),
        (PanelTab::SideChat(id("child")), |this, cx| {
            this.open_side_chat("a", "child", cx);
        }),
    ]
}

/// As [`open_with_pages`], on a server that lists `child` and `other` too.
fn open_with_children(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_with_pages(cx);
    workspace.update(cx, |this, cx| {
        let children = ["child", "other"].map(test_support::thread);
        this.change_shell(|shell| shell.threads.extend(children), cx);
    });
    (workspace, cx)
}

#[test]
fn each_conversation_says_what_was_refused_of_its_own_thread() {
    run("beside::own_thread_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn own_thread_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_children(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            for (tab, open) in tabs() {
                this.select(Some(id("a")), cx);
                open(this, cx);
                assert!(this.panel().tabs().is_active(&tab));

                let main = begin(this, Pane::Main, cx);
                let beside = begin(this, Pane::Beside, cx);
                refuse_begun(this, beside, cx);
                assert_eq!(said(this, cx), Said::in_tab(Attempt::Action, cx), "{tab:?}");
                // Only what was refused is over.
                assert!(
                    !waits(this, Pane::Beside) && waits(this, Pane::Main),
                    "{tab:?}"
                );

                // Pressed again, the tab's own failure is out of date.
                let beside = begin(this, Pane::Beside, cx);
                refuse(this, Some("a"), Attempt::Change, cx);
                let expected = Said::in_conversation(Attempt::Change, cx);
                assert_eq!(said(this, cx), expected, "{tab:?}");
                // Another command of the thread than what waits.
                assert!(
                    waits(this, Pane::Beside) && waits(this, Pane::Main),
                    "{tab:?}"
                );
                refuse_begun(this, main, cx);
                assert!(
                    waits(this, Pane::Beside) && !waits(this, Pane::Main),
                    "{tab:?}"
                );

                // A thread that neither shows has the footer, and ends nothing
                // of theirs.
                let main = begin(this, Pane::Main, cx);
                refuse(this, Some("b"), Attempt::Action, cx);
                let expected = Said::in_footer(Attempt::Action, cx);
                assert_eq!(said(this, cx), expected, "{tab:?}");
                assert!(
                    waits(this, Pane::Beside) && waits(this, Pane::Main),
                    "{tab:?}"
                );
                this.dismiss_error(cx);

                // What is no thread's shows where it does without a tab, and
                // ends nothing under way either.
                refuse(this, None, Attempt::Action, cx);
                let expected = Said::in_conversation(Attempt::Action, cx);
                assert_eq!(said(this, cx), expected, "{tab:?}");
                assert!(
                    waits(this, Pane::Beside) && waits(this, Pane::Main),
                    "{tab:?}"
                );

                // For the next, as what is on its way stays so in a thread that is left.
                for begun in [main, beside] {
                    refuse_begun(this, begun, cx);
                }
                this.dismiss_error(cx);
                this.close_panel_tab(&tab, cx);
                this.select(None, cx);
            }
        });
    });
}

/// What takes a tab beside `a` off the screen, and whether it is still open
/// then, to say what failed once the user goes back to it.
type Leave = (
    &'static str,
    bool,
    fn(&mut Workspace, &PanelTab, &mut Window, &mut Context<Workspace>),
);

const LEAVES: [Leave; 9] = [
    ("closed", false, |this, tab, _, cx| {
        this.close_panel_tab(tab, cx)
    }),
    ("for another subagent's", false, |this, _, _, cx| {
        this.open_subagent_tab(id("other"), cx)
    }),
    ("for another thread's", false, |this, _, _, cx| {
        this.select(Some(id("b")), cx)
    }),
    ("behind another tab", true, |this, _, _, cx| {
        this.open_changes(None, cx)
    }),
    ("with the panel", true, |this, _, _, cx| {
        this.change_tabs_here(TabChange::Toggle, cx);
    }),
    ("behind the archive", true, |this, _, window, cx| {
        this.open_page(Page::Archive, window, cx)
    }),
    ("behind the issues", true, |this, _, window, cx| {
        this.open_page(Page::Issues, window, cx)
    }),
    ("behind the workflows", true, |this, _, window, cx| {
        this.toggle_workflows(window, cx)
    }),
    ("behind the settings", true, |this, _, window, cx| {
        this.open_settings(window, cx)
    }),
];

/// Runs `check` on a window whose tab beside `a` waits for the server, and
/// has just left the screen, for each way it can, with how what it waits for is refused.
fn leave_tabs(
    cx: &mut TestAppContext,
    check: fn(&mut Workspace, Vec<Refused>, &str, bool, &mut Context<Workspace>),
) {
    let (workspace, cx) = open_with_children(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            for (tab, open) in tabs() {
                for (name, still_open, leave) in LEAVES {
                    this.select(Some(id("a")), cx);
                    open(this, cx);
                    let begun = begin(this, Pane::Beside, cx);
                    leave(this, &tab, window, cx);
                    check(this, begun, &format!("{tab:?} {name}"), still_open, cx);

                    // As it was, for the next.
                    this.close_settings(window, cx);
                    this.leave_page(cx);
                    this.select(Some(id("a")), cx);
                    while let Some(tab) = this.panel().tabs().tabs().first().cloned() {
                        this.close_panel_tab(&tab, cx);
                    }
                    this.dismiss_error(cx);
                    this.select(None, cx);
                }
            }
        });
    });
}

#[test]
fn the_footer_says_what_was_refused_in_a_tab_that_is_off_the_screen() {
    run("beside::off_screen_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn off_screen_in_scratch(cx: &mut TestAppContext) {
    leave_tabs(cx, |this, begun, name, _, cx| {
        refuse_begun(this, begun, cx);
        let expected = Said::in_footer(Attempt::Action, cx);
        assert_eq!(said(this, cx), expected, "{name}");
        // Its buttons are not left waiting for the user to come back to.
        assert!(!waits(this, Pane::Beside), "{name}");
    });
}

#[test]
fn with_the_sidebar_put_away_an_open_tab_keeps_what_was_refused_there() {
    run("beside::sidebar_hidden_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn sidebar_hidden_in_scratch(cx: &mut TestAppContext) {
    leave_tabs(cx, |this, begun, name, still_open, cx| {
        this.hide_sidebar(true, cx);
        refuse_begun(this, begun, cx);
        let expected = if still_open {
            Said::in_tab(Attempt::Action, cx)
        } else {
            Said::in_footer(Attempt::Action, cx)
        };
        assert_eq!(said(this, cx), expected, "{name}");
    });
}

#[test]
fn a_tab_that_shows_without_its_thread_still_says_its_own() {
    run("beside::alone_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn alone_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_children(cx);
    type Alone = (
        &'static str,
        fn(&mut Workspace, &mut Window, &mut Context<Workspace>),
    );
    let alone: [Alone; 3] = [
        ("filling the window", |_, _, cx| {
            prefs::update_panels(|panels| panels.tools.mode = PanelMode::Maximized, cx)
        }),
        ("beside a drawer that fills the rest", |this, _, cx| {
            let act = TerminalChange::Act {
                thread: id("a"),
                act: TerminalAct::Toggle,
            };
            this.take(Input::Terminals(act), cx);
            prefs::update_panels(|panels| panels.terminal.mode = PanelMode::Maximized, cx);
        }),
        ("beside a page that opened the panel", |this, window, cx| {
            this.open_page(Page::Issues, window, cx);
            this.change_pages(PageChange::ListingPanel(true), cx);
        }),
    ];
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            this.open_subagent_tab(id("child"), cx);
            for (name, show) in alone {
                show(this, window, cx);
                refuse(this, Some("child"), Attempt::Action, cx);
                refuse(this, Some("a"), Attempt::Change, cx);
                let expected = Said {
                    tab: Some(words(Attempt::Action, cx)),
                    ..Said::in_footer(Attempt::Change, cx)
                };
                assert_eq!(said(this, cx), expected, "{name}");
                begin(this, Pane::Beside, cx);
                this.dismiss_error(cx);
                prefs::update_panels(|panels| *panels = Default::default(), cx);
            }
        });
    });
}

#[test]
fn a_side_chat_deleted_elsewhere_has_no_conversation_to_say_it() {
    run("beside::deleted_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn deleted_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_children(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            let [_, (_, open_side_chat)] = tabs();
            open_side_chat(this, cx);
            let gone = id("child");
            this.change_shell(|shell| shell.threads.retain(|row| row.id != gone), cx);
            refuse(this, Some("child"), Attempt::Action, cx);
            assert_eq!(said(this, cx), Said::in_footer(Attempt::Action, cx));
        });
    });
}

#[test]
fn a_message_from_a_tab_says_why_it_did_not_go_there_or_in_the_footer() {
    run("beside::message_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn message_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_children(cx);
    let side = workspace.update(cx, |this, cx| {
        this.select(Some(id("a")), cx);
        this.open_subagent_tab(id("child"), cx);
        this.stage.conversations.beside.clone()
    });
    for (name, leave) in [
        ("shown", None),
        (LEAVES[0].0, Some(LEAVES[0].2)),
        (LEAVES[1].0, Some(LEAVES[1].2)),
        (LEAVES[3].0, Some(LEAVES[3].2)),
    ] {
        draw(cx);
        let text = format!("Look again, {name}");
        let message = send_from(&side, &workspace, &text, cx);
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                if let Some(leave) = leave {
                    leave(this, &PanelTab::Subagent(id("child")), window, cx);
                }
                refuse_message(this, message, "child", cx);
                let expected = if leave.is_some() {
                    Said::in_footer(Attempt::Message, cx)
                } else {
                    Said::in_tab(Attempt::Message, cx)
                };
                // The thread's conversation never says it as its own, nor
                // does another tab.
                assert_eq!(said(this, cx), expected, "{name}");
                this.dismiss_error(cx);
                this.open_subagent_tab(id("child"), cx);
            });
        });
        side.read_with(cx, |side, cx| {
            assert!(side.typed(cx).contains(&text), "{name}");
        });
        // Taken out of the composer for the next.
        fill(&side, "", cx);
    }
}

#[test]
fn what_no_composer_sent_is_said_in_the_conversation_it_was_for() {
    run("beside::resume_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn resume_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_children(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            for (thread, expected) in [
                ("a", Said::in_conversation(Attempt::Action, cx)),
                ("child", Said::in_tab(Attempt::Action, cx)),
                // On no screen, as the runs an account switch resumes can be.
                ("b", Said::in_footer(Attempt::Action, cx)),
            ] {
                this.select(None, cx);
                this.select(Some(id("a")), cx);
                this.open_subagent_tab(id("child"), cx);
                // Resume goes as a message that nobody wrote.
                refuse_message(this, MessageId("resume".into()), thread, cx);
                assert_eq!(said(this, cx), expected, "{thread}");
            }
        });
    });
}

#[test]
fn what_starts_a_thread_ends_only_when_it_is_refused_itself() {
    run("beside::starting_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn starting_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_children(cx);
    for next in ["a", "b"] {
        let fork = ask_aside(&workspace, cx);
        cx.update(|_, cx| {
            workspace.update(cx, |this, cx| {
                this.select(Some(id(next)), cx);
                // Neither another thread's failure ends them, nor another
                // command's of the thread that forks.
                for thread in [Some("b"), Some("a"), None] {
                    refuse(this, thread, Attempt::Change, cx);
                    assert!(this.state.starting_side_chat().is_some(), "{thread:?}");
                }
                refuse_message(this, MessageId("resume".into()), "b", cx);

                begin(this, Pane::Main, cx);
                this.dismiss_error(cx);
                refuse_from(this, &server(SERVER), fork, cx);
                assert!(this.state.starting_side_chat().is_none());
                let expected = if next == "a" {
                    Said::in_conversation(Attempt::Action, cx)
                } else {
                    Said::in_footer(Attempt::Action, cx)
                };
                assert_eq!(said(this, cx), expected);
                this.select(Some(id("a")), cx);
            });
        });
        workspace.update(cx, |this, cx| {
            assert_eq!(this.stage.conversations.main.read(cx).typed(cx), QUESTION);
            this.dismiss_error(cx);
            this.select(None, cx);
        });
        // Taken out of the composer for the next.
        let view = workspace.read_with(cx, |this, _| this.stage.conversations.main.clone());
        workspace.update(cx, |this, cx| this.select(Some(id("a")), cx));
        fill(&view, "", cx);
    }
}

#[test]
fn a_side_chat_that_takes_too_long_is_said_where_it_was_asked() {
    run("beside::timeout_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn timeout_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_children(cx);
    for next in ["b", "a"] {
        ask_aside(&workspace, cx);
        workspace.update(cx, |this, cx| this.select(Some(id(next)), cx));
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(21));
        cx.run_until_parked();
        cx.update(|_, cx| {
            workspace.update(cx, |this, cx| {
                assert!(this.state.starting_side_chat().is_none());
                let Said {
                    conversation,
                    tab,
                    footer,
                } = said(this, cx);
                assert_eq!((conversation.is_some(), tab), (next == "a", None));
                assert_eq!(footer.is_some(), next == "b");
                this.dismiss_error(cx);
                this.select(Some(id("a")), cx);
                assert_eq!(this.stage.conversations.main.read(cx).typed(cx), QUESTION);
            });
        });
        let view = workspace.read_with(cx, |this, _| this.stage.conversations.main.clone());
        fill(&view, "", cx);
    }
}

#[test]
fn a_new_subagent_s_tab_says_only_what_was_refused_of_its_own_thread() {
    run("beside::new_subagent_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn new_subagent_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_children(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("b")), cx);
            this.open_new_subagent_tab(window, cx);
            this.select(Some(id("a")), cx);
            this.open_new_subagent_tab(window, cx);
            let failure = TalkFailure::Of(Attempt::Message, REFUSED.into());
            this.fail_in(Pane::Beside, failure, cx);
            assert_eq!(said(this, cx), Said::in_tab(Attempt::Message, cx));
            this.select(Some(id("b")), cx);
            assert_eq!(
                this.state.talk(Pane::Beside).place,
                Some(DraftPlace::NewSubagent(id("b")))
            );
            assert_eq!(said(this, cx), Said::NOWHERE);
        });
    });
}

#[test]
fn a_message_that_was_refused_leaves_the_approvals_it_declined_to_answer() {
    run("beside::declined_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn declined_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_children(cx);
    let side = workspace.update(cx, |this, cx| {
        this.select(Some(id("a")), cx);
        this.open_subagent_tab(id("child"), cx);
        begin(this, Pane::Main, cx);
        wait_for_approval(this, Pane::Beside, cx);
        this.stage.conversations.beside.clone()
    });
    let responding = |this: &Workspace, pane| {
        let shown = this.talk_shown(pane);
        shown.responding.contains(&an_approval())
    };
    let message = send_from(&side, &workspace, "Do this instead", cx);
    workspace.update(cx, |this, cx| {
        assert!(responding(this, Pane::Beside), "it was declined");
        refuse_message(this, message, "child", cx);
        assert!(!responding(this, Pane::Beside));
        assert!(responding(this, Pane::Main));
    });
}

/// The config of a server whose Claude cannot run until the user installs the SDK.
fn without_claude_sdk() -> ServerConfig {
    let config = serde_json::json!({ "providers": [{
        "instanceId": "codex", "displayName": "Claude", "driver": "claudeAgent",
        "enabled": true, "installed": true, "status": "error",
        "message": CLAUDE_SDK_MISSING,
        "setup": { "canAuthenticate": true, "canInstall": true }, "models": [],
    }] });
    serde_json::from_value(config).unwrap()
}

#[test]
fn a_message_that_waited_for_the_claude_sdk_comes_back_to_its_own_conversation() {
    run("beside::claude_sdk_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn claude_sdk_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_children(cx);
    let (main, side) = workspace.update(cx, |this, cx| {
        this.receive(&server(SERVER), Event::Config(without_claude_sdk()), cx);
        this.select(Some(id("a")), cx);
        this.open_subagent_tab(id("child"), cx);
        (
            this.stage.conversations.main.clone(),
            this.stage.conversations.beside.clone(),
        )
    });
    write(&main, "From the thread", cx);
    write(&side, "From the tab", cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            // The install fails once the user went on to something else.
            this.select(Some(id("b")), cx);
            let refused = ClaudeSetupChange::SdkRefused {
                server: server(SERVER),
                reason: REFUSED.into(),
            };
            this.take(Input::ClaudeSetup(refused), cx);
            assert_eq!(said(this, cx), Said::in_footer(Attempt::Message, cx));
            this.select(Some(id("a")), cx);
            assert_eq!(main.read(cx).typed(cx), "From the thread");
            assert_eq!(side.read(cx).typed(cx), "From the tab");
            assert_eq!(said(this, cx), Said::in_footer(Attempt::Message, cx));
        });
    });
}

#[test]
fn messages_that_wait_for_the_claude_sdk_ask_once_and_go_or_come_back_once() {
    run("beside::claude_sdk_question_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn claude_sdk_question_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_with_children(cx);
    let (main, side, mut recorded) = workspace.update(cx, |this, cx| {
        let (backend, recorded) = Backend::record_requests();
        this.add_server(&server(SERVER), backend, this.shell().clone(), cx);
        this.receive(&server(SERVER), Event::Config(without_claude_sdk()), cx);
        this.select(Some(id("a")), cx);
        this.open_subagent_tab(id("child"), cx);
        let main = this.stage.conversations.main.clone();
        (main, this.stage.conversations.beside.clone(), recorded)
    });
    let mut sent = || {
        let sent = recorded()
            .into_iter()
            .filter_map(|recorded| match recorded {
                Recorded::Dispatch(Command::MessageDispatch { text, .. }) => Some(text),
                _ => None,
            });
        sent.collect::<Vec<_>>()
    };
    let asks = |cx: &mut VisualTestContext| cx.update(|window, cx| window.has_active_dialog(cx));

    // Whoever does not want it gets the message back.
    write(&main, "From the thread", cx);
    assert!(asks(cx));
    draw(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!asks(cx));
    cx.update(|_, cx| assert_eq!(main.read(cx).typed(cx), "From the thread"));
    assert!(sent().is_empty());

    // It is asked once for both.
    write(&main, "From the thread", cx);
    write(&side, "From the tab", cx);
    cx.update(|window, cx| window.close_dialog(cx));
    assert!(!asks(cx));
    let install = |state: serde_json::Value| {
        Event::ProviderInstall("codex".into(), serde_json::from_value(state).unwrap())
    };
    let say = |state, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            this.receive(&server(SERVER), install(state), cx)
        });
        cx.run_until_parked();
    };
    say(serde_json::json!({ "phase": "downloading" }), cx);
    assert!(sent().is_empty());
    let installed = || serde_json::json!({ "phase": "succeeded", "installedVersion": "0.3.321" });
    say(installed(), cx);
    assert_eq!(sent(), ["From the thread", "From the tab"]);
    say(installed(), cx);
    assert!(sent().is_empty());
}
