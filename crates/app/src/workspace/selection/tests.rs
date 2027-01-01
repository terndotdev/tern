//! Which conversation a server is asked for, which of the two takes what it sends, and
//! what goes with the thread on screen.

use gpui_kit::{App, Context, Entity, TestAppContext, VisualTestContext};
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus, Event, RecordedConversation};
use tern_composer::command::Setting;
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_core::panel::{PanelTab, owners::Owner};
use tern_protocol::command::Command;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::ModelSelection;

use crate::thread_view::{PaneAsk, ThreadView};
use crate::workspace::test_support::{self, SERVER, answer, open_window, snapshot, thread};
use crate::workspace::{Picker, Target, Workspace};
use tern_conversation_view::conversation::Ask;

const OTHER: &str = "wss://other.invalid";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn server(origin: &str) -> ServerKey {
    ServerKey(origin.into())
}

fn project() -> ProjectId {
    ProjectId("project".into())
}

/// The threads the server on screen is asked to follow in the main conversation. That
/// there is none can be said more than once.
fn opens(asked: Vec<RecordedConversation>) -> Vec<Option<ThreadId>> {
    let mut threads: Vec<_> = asked
        .into_iter()
        .filter_map(|asked| match asked {
            RecordedConversation::Open(thread) => Some(thread),
            RecordedConversation::OpenSide(_) | RecordedConversation::LoadAttachment(_) => None,
        })
        .collect();
    threads.dedup_by(|next, before| next.is_none() && before.is_none());
    threads
}

fn rows(view: &Entity<ThreadView>, cx: &App) -> usize {
    view.read(cx).scroller(cx).read(cx).item_count()
}

/// `count` answers of a thread, one row each.
fn answers(count: usize) -> Vec<String> {
    vec!["An answer".into(); count]
}

/// Has the connection to the server on screen drop and come back, as far as its
/// conversations: the backend has it follow the same threads before it says that it is
/// connected.
fn reconnect(this: &mut Workspace, cx: &mut Context<Workspace>) {
    for status in [
        ConnectionStatus::Disconnected("gone".into()),
        ConnectionStatus::Connecting,
        ConnectionStatus::Connected,
    ] {
        this.receive(&server(SERVER), Event::Status(status), cx);
    }
}

#[test]
fn each_thread_that_the_window_goes_to_is_asked_for_once() {
    run("asked_once_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn asked_once_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (backend, mut asked) = Backend::record_conversations();
    workspace.update(cx, |this, cx| {
        this.answer_by(backend);
        this.select(Some(id("a")), cx);
        this.select(Some(id("a")), cx);
        assert_eq!(opens(asked()), [Some(id("a"))]);

        // One it only passes through is asked for as well, by the user or as threads
        // open by themselves in one batch.
        this.select(Some(id("b")), cx);
        this.select(None, cx);
        this.select(Some(id("a")), cx);
        assert_eq!(opens(asked()), [Some(id("b")), None, Some(id("a"))]);
        for started in ["b", "a"] {
            this.receive(&server(SERVER), Event::Launched(id(started)), cx);
        }
        assert_eq!(opens(asked()), [Some(id("b")), Some(id("a"))]);

        // A new thread has nothing to follow, nor has the server that is left.
        this.new_thread(project(), cx);
        assert_eq!(opens(asked()), [None]);
        this.select(Some(id("a")), cx);
        asked();
        let (elsewhere, mut asked_elsewhere) = Backend::record_conversations();
        this.add_server(&server(OTHER), elsewhere, Shell::default(), cx);
        this.switch_to(&server(OTHER), cx);
        assert_eq!(opens(asked()), [None]);
        assert_eq!(opens(asked_elsewhere()), []);
        this.switch_to(&server(SERVER), cx);
        this.select(Some(id("a")), cx);
        assert_eq!(opens(asked()), [Some(id("a"))]);
    });
}

#[test]
fn a_reconnect_asks_for_no_conversation_again() {
    run("reconnect_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn reconnect_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (backend, mut asked) = Backend::record_conversations();
    workspace.update(cx, |this, cx| {
        this.answer_by(backend);
        this.change_shell(|shell| shell.threads.push(thread("child")), cx);
        this.select(Some(id("a")), cx);
        this.open_subagent_tab(id("child"), cx);
        let side = RecordedConversation::OpenSide(Some(id("child")));
        assert!(asked().contains(&side));
        answer(this, "a", &answers(2), cx);
        answer(this, "child", &answers(3), cx);
        let (main, beside) = (
            this.stage.conversations.main.clone(),
            this.stage.conversations.beside.clone(),
        );
        assert_eq!((rows(&main, cx), rows(&beside, cx)), (2, 3));

        reconnect(this, cx);
        // What they held may be out of date until each stream starts over.
        assert_eq!((rows(&main, cx), rows(&beside, cx)), (0, 0));
        let shell = snapshot(this.shell().clone());
        this.receive(&server(SERVER), Event::Shell(shell), cx);
        answer(this, "a", &answers(2), cx);
        answer(this, "child", &answers(3), cx);
        assert_eq!((rows(&main, cx), rows(&beside, cx)), (2, 3));
        assert_eq!(asked(), []);
    });
}

#[test]
fn what_a_server_streams_goes_to_the_conversation_of_its_thread_alone() {
    run("pieces_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn pieces_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, cx| {
        this.change_shell(|shell| shell.threads.push(thread("child")), cx);
        this.select(Some(id("a")), cx);
        this.open_subagent_tab(id("child"), cx);
        let (main, beside) = (
            this.stage.conversations.main.clone(),
            this.stage.conversations.beside.clone(),
        );
        let shown = |cx: &App| (rows(&main, cx), rows(&beside, cx));

        answer(this, "a", &answers(2), cx);
        assert_eq!(shown(cx), (2, 0));
        answer(this, "child", &answers(3), cx);
        assert_eq!(shown(cx), (2, 3));
        // It was left, and what was on its way comes late.
        answer(this, "b", &answers(4), cx);
        assert_eq!(shown(cx), (2, 3));

        // Another server can have threads that go by the same ids.
        let shell = this.shell().clone();
        this.add_server(&server(OTHER), Backend::unconnected(), shell, cx);
        for thread in ["a", "child"] {
            let closed = Event::ThreadClosed(id(thread), "gone".into());
            this.receive(&server(OTHER), closed, cx);
        }
        assert!(!main.read(cx).is_closed(cx) && !beside.read(cx).is_closed(cx));
        let closed = Event::ThreadClosed(id("child"), "gone".into());
        this.receive(&server(SERVER), closed, cx);
        assert!(!main.read(cx).is_closed(cx) && beside.read(cx).is_closed(cx));
    });
}

/// The files that the panel of the thread `of` has open.
fn files(this: &Workspace, of: &str) -> Vec<String> {
    let panel = this.state.panel_of(&Owner::Thread(id(of)));
    let tabs = panel.map(|panel| panel.tabs().tabs().to_vec());
    let tabs = tabs.unwrap_or_default().into_iter();
    tabs.filter_map(|tab| match tab {
        PanelTab::File(path) => Some(path),
        _ => None,
    })
    .collect()
}

fn click_attachment(this: &Workspace, attachment: &str, cx: &mut Context<Workspace>) {
    let open = Ask::OpenAttachment(attachment.into(), format!("{attachment}.txt"));
    let open = PaneAsk::Conversation(None, open);
    let view = this.stage.conversations.main.clone();
    view.update(cx, |view, cx| view.ask_window(open, cx));
}

#[test]
fn an_attachment_opens_in_the_panel_it_was_clicked_for() {
    run("attachments_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn attachments_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (backend, mut asked) = Backend::record_conversations();
    let came = |this: &mut Workspace, origin: &str, attachment: &str, cx: &mut Context<_>| {
        let bytes = Event::AttachmentBytes(attachment.into(), Ok(b"text".into()));
        this.receive(&server(origin), bytes, cx);
    };
    workspace.update(cx, |this, cx| {
        this.answer_by(backend);
        this.add_server(&server(OTHER), Backend::unconnected(), Shell::default(), cx);
        this.select(Some(id("a")), cx);
        asked();
        click_attachment(this, "one", cx);
        click_attachment(this, "two", cx);
    });
    cx.run_until_parked();
    let load = |attachment: &str| RecordedConversation::LoadAttachment(attachment.into());
    assert_eq!(asked(), [load("one"), load("two")]);
    workspace.update(cx, |this, cx| {
        // An image a message shows, which nobody clicked.
        came(this, SERVER, "image", cx);
        assert!(files(this, "a").is_empty());

        // The panel is the one of the thread it was clicked in, wherever the user is.
        this.select(Some(id("b")), cx);
        came(this, SERVER, "one", cx);
        assert_eq!(files(this, "a"), ["one.txt"]);
        assert!(files(this, "b").is_empty());
        // It opened, so what comes again is an image's.
        came(this, SERVER, "one", cx);
        assert_eq!(files(this, "a"), ["one.txt"]);

        // What comes while another server is on screen is out of date. What the user
        // clicked is kept, though, for when the bytes come once more.
        this.switch_to(&server(OTHER), cx);
        came(this, SERVER, "two", cx);
        this.switch_to(&server(SERVER), cx);
        assert!(files(this, "a").is_empty());
        this.select(Some(id("a")), cx);
        came(this, OTHER, "two", cx);
        assert!(files(this, "a").is_empty());
        came(this, SERVER, "two", cx);
        assert_eq!(files(this, "a"), ["two.txt"]);
    });
}

fn model(slug: &str) -> ModelSelection {
    ModelSelection(json!({ "instanceId": "codex", "model": slug }))
}

/// Has `target` run on another model and in other modes than the project's threads.
fn choose(this: &mut Workspace, target: &Target, cx: &mut Context<Workspace>) {
    for setting in [
        Setting::Model(model("other-model")),
        Setting::RuntimeMode("approval-required".into()),
        Setting::InteractionMode("plan".into()),
    ] {
        this.pick_setting(target.clone(), setting, cx);
    }
}

#[test]
fn what_is_chosen_for_a_new_thread_goes_with_it() {
    run("choices_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn choices_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (backend, mut sent) = Backend::record_dispatches();
    let inherited = (
        model("fake-model"),
        "full-access".to_owned(),
        "default".to_owned(),
    );
    let chosen = (
        model("other-model"),
        "approval-required".to_owned(),
        "plan".to_owned(),
    );
    workspace.update(cx, |this, cx| {
        this.answer_by(backend);
        let target = Target::Draft(project());
        this.new_thread(project(), cx);
        assert_eq!(this.current_settings(&target), Some(inherited.clone()));
        this.fail("before", cx);
        choose(this, &target, cx);
        // Whoever goes on has seen what failed.
        assert_eq!(this.state.failure(), None);
        assert_eq!(this.current_settings(&target), Some(chosen.clone()));
        // Another project's new threads take none of it, as a scheduled task's.
        let task = this.state.settings_of_new(&project(), &Default::default());
        assert_eq!(task, Some(inherited.clone()));
        this.new_thread(project(), cx);
        assert_eq!(this.current_settings(&target), Some(inherited.clone()));

        choose(this, &target, cx);
        this.select(Some(id("a")), cx);
        this.new_thread(project(), cx);
        assert_eq!(this.current_settings(&target), Some(inherited.clone()));
        assert!(sent().iter().all(is_visit), "nothing was started yet");

        // A thread that is there changes once the server says so.
        let target = Target::Thread(id("a"));
        this.select(Some(id("a")), cx);
        sent();
        choose(this, &target, cx);
        let commands = sent();
        assert!(
            matches!(
                &commands[..],
                [
                    Command::ThreadModelSet { model_selection, .. },
                    Command::ThreadRuntimeModeSet { runtime_mode, .. },
                    Command::ThreadInteractionModeSet { interaction_mode, .. },
                ] if *model_selection == chosen.0
                    && *runtime_mode == chosen.1
                    && *interaction_mode == chosen.2
            ),
            "{commands:?}"
        );
        assert_eq!(this.current_settings(&target), Some(inherited.clone()));
        // What it has already is not sent.
        let (model, runtime, interaction) = inherited.clone();
        for setting in [
            Setting::Model(model),
            Setting::RuntimeMode(runtime),
            Setting::InteractionMode(interaction),
        ] {
            this.pick_setting(target.clone(), setting, cx);
        }
        assert!(sent().is_empty());
    });
}

/// Picks the first of the modes that the open menu lists.
fn pick_first_mode(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("down enter");
    draw(cx);
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    cx.run_until_parked();
}

// A thread opens by itself as the first message of a new one has it, also while a menu of
// that is open. A mode picked there then may let the agent do more than the user meant.
#[test]
fn a_mode_picked_in_the_menu_of_a_new_thread_goes_to_no_thread() {
    run("open_menu_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn open_menu_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (backend, mut sent) = Backend::record_dispatches();
    cx.update(|window, _| window.activate_window());
    workspace.update(cx, |this, _| this.answer_by(backend));
    let mode = |this: &Workspace| this.state.chosen().unwrap().runtime_mode.clone();
    for leaves in [false, true] {
        workspace.update(cx, |this, cx| this.new_thread(project(), cx));
        draw(cx);
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.toggle_picker(Picker::Mode, window, cx);
            });
        });
        draw(cx);
        if leaves {
            workspace.update(cx, |this, cx| {
                this.receive(&server(SERVER), Event::Launched(id("a")), cx);
            });
        }
        draw(cx);
        sent();
        let open =
            |cx: &VisualTestContext| workspace.read_with(cx, |this, _| this.state.open_picker());
        assert_eq!(open(cx), Some(Picker::Mode));
        pick_first_mode(cx);
        assert_eq!(open(cx), None);
        assert_eq!(sent(), [], "left: {leaves}");
        workspace.read_with(cx, |this, _| {
            if leaves {
                assert_eq!(this.state.selected(), Some(&id("a")));
            } else {
                assert_eq!(mode(this).as_deref(), Some("approval-required"));
            }
        });
    }
    // Nor to the new thread of another project that shows by then.
    workspace.update(cx, |this, cx| {
        this.new_thread(project(), cx);
        let picked = Setting::RuntimeMode("approval-required".into());
        this.pick_setting(Target::Draft(ProjectId("other".into())), picked, cx);
        assert_eq!(mode(this), None);
    });
}

fn is_visit(command: &Command) -> bool {
    matches!(command, Command::ThreadVisit { .. })
}
