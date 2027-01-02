use gpui_kit::{Context, TestAppContext};
use tern_backend::{Backend, Recorded};
use tern_connections::servers::ServerThread;
use tern_core::panel::owners::Owner;
use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::mini_player::Source;
use tern_devices_view::mini_player::Host as _;
use tern_panel_view::placement::PanelMode;
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::preview_automation::{PanelOpened, PanelTarget};
use tern_protocol::project::ReadFileResult;

use super::Doing;
use crate::prefs;
use crate::state::{Input, SideChatChange};
use crate::workspace::test_support::{
    self, FOLDER, SERVER, device, devices, open_window, tell_devices,
};
use crate::workspace::{ServerKey, Window, Workspace};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn open(
    this: &mut Workspace,
    thread: &str,
    panel: PanelTarget,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Result<PanelOpened, String> {
    match this.open_agents_panel(&id(thread), panel, window, cx)? {
        Doing::Done(opened) => Ok(opened),
        Doing::File(_) | Doing::SideChat(_) => panic!("it waits for the server"),
    }
}

fn terminal(id: Option<&str>, fresh: bool) -> PanelTarget {
    PanelTarget::Terminal {
        terminal_id: id.map(str::to_owned),
        fresh,
    }
}

const TOOLS: [(PanelTarget, ToolTab); 3] = [
    (PanelTarget::Search, ToolTab::Search),
    (PanelTarget::SourceControl, ToolTab::SourceControl),
    (PanelTarget::Changes, ToolTab::Changes),
];

#[test]
fn a_tab_opens_in_front_of_the_user_and_leaves_the_keys() {
    run("on_screen_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn on_screen_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            window.focus(&this.stage.chrome.focus_handle, cx);
            for (target, tool) in TOOLS {
                let opened = open(this, "a", target, window, cx).unwrap();
                assert!(opened.visible);
                assert!(
                    this.panel().tabs().is_active(&PanelTab::Tool(tool)),
                    "{tool:?}"
                );
            }
            open(this, "a", PanelTarget::Explorer, window, cx).unwrap();
            assert!(matches!(
                this.panel().tabs().active(),
                Some(PanelTab::Files(_))
            ));
            // Asked again, the tab is the same one.
            let count = this.panel().tabs().tabs().len();
            this.toggle_right_panel(window, cx);
            open(this, "a", PanelTarget::Explorer, window, cx).unwrap();
            open(this, "a", PanelTarget::Search, window, cx).unwrap();
            assert_eq!(this.panel().tabs().tabs().len(), count);
            assert!(this.panel().tabs().is_shown());

            let first = open(this, "a", terminal(None, false), window, cx).unwrap();
            let shown = first.terminal_id.unwrap();
            assert!(
                this.panel()
                    .tabs()
                    .is_active(&PanelTab::Terminal(shown.clone()))
            );
            let again = open(this, "a", terminal(None, false), window, cx).unwrap();
            assert_eq!(again.terminal_id.as_ref(), Some(&shown));
            let fresh = open(this, "a", terminal(None, true), window, cx).unwrap();
            assert_ne!(fresh.terminal_id.as_ref(), Some(&shown));
            open(this, "a", terminal(Some(&shown), false), window, cx).unwrap();
            assert!(this.panel().tabs().is_active(&PanelTab::Terminal(shown)));
            let unknown = open(this, "a", terminal(Some("term-9"), false), window, cx);
            assert!(unknown.unwrap_err().contains("term-1, term-2"));

            assert!(this.stage.chrome.focus_handle.is_focused(window));
        });
    });
}

#[test]
fn the_last_terminal_of_the_drawer_closes_it_as_it_goes_to_the_panel() {
    run("drawer_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn drawer_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let kept = |cx: &gpui_kit::App| prefs::get(cx).panels.terminal.mode;
            this.select(Some(id("a")), cx);
            this.toggle_terminal(window, cx);
            this.new_terminal(window, cx);
            for (shown, stays) in [("term-1", true), ("term-2", false)] {
                let opened = open(this, "a", terminal(Some(shown), false), window, cx).unwrap();
                assert_eq!(opened.terminal_id.as_deref(), Some(shown));
                assert!(
                    this.panel()
                        .tabs()
                        .is_active(&PanelTab::Terminal(shown.into()))
                );
                assert_eq!(this.drawer_is_open(), stays);
                assert_eq!(kept(cx) != PanelMode::Collapsed, stays);
            }
        });
    });
}

#[test]
fn another_threads_tabs_wait_in_its_own_panel() {
    run("off_screen_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn off_screen_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            for (target, _) in TOOLS {
                assert!(!open(this, "b", target, window, cx).unwrap().visible);
            }
            open(this, "b", PanelTarget::Explorer, window, cx).unwrap();
            open(this, "b", PanelTarget::Device, window, cx).unwrap();
            let opened = open(this, "b", terminal(None, false), window, cx).unwrap();
            let shown = PanelTab::Terminal(opened.terminal_id.unwrap());
            // The user stays where they are.
            assert_eq!(this.state.selected(), Some(&id("a")));
            assert!(this.panel().tabs().is_empty() && !this.panel().tabs().is_shown());

            this.select(Some(id("b")), cx);
            assert!(this.panel().tabs().is_active(&shown));
            for (_, tool) in TOOLS {
                assert!(
                    this.panel().tabs().contains(&PanelTab::Tool(tool)),
                    "{tool:?}"
                );
            }
            assert!(
                this.panel()
                    .tabs()
                    .contains(&PanelTab::Tool(ToolTab::Device))
            );
            // What they show is the thread's.
            let (search, _) = this.views().unwrap().project_search.as_ref().unwrap();
            assert_eq!(search.read(cx).folder(), Some(FOLDER));
            assert!(this.views().unwrap().changes.is_some());
            assert_eq!(this.views().unwrap().trees.len(), 1);
        });
    });
}

/// An agent that asked for the device tab took the simulator the user had
/// floated into the panel.
#[test]
fn a_screen_the_user_put_elsewhere_stays_there_when_an_agent_asks_for_its_tab() {
    run("apart_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn apart_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let phone = Source::Device(device("phone"));
    let server = ServerKey(SERVER.into());
    let phones = [("a", "phone"), ("b", "phone")];
    workspace.update(cx, |this, cx| this.select(Some(id("a")), cx));
    tell_devices(&workspace, devices(&[], &["phone", "tablet"]), cx);
    tell_devices(&workspace, devices(&phones, &["tablet"]), cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            // On the card, of the thread on screen and of another.
            for thread in ["a", "b"] {
                let opened = open(this, thread, PanelTarget::Device, window, cx).unwrap();
                assert!(opened.note.unwrap().contains("over the conversation"));
                assert_eq!(opened.visible, thread == "a");
                let key = ServerThread::new(server.clone(), id(thread));
                assert!(this.floating.screens.cards.floats(&key, &phone), "{thread}");
                let panel = this.state.panel_of(&Owner::Thread(id(thread)));
                assert!(
                    panel.is_none_or(|panel| panel.tabs().is_empty()),
                    "{thread}"
                );
            }
            // In a window of its own, with its tab put away.
            this.player_to_panel(&phone, cx);
            this.toggle_window(phone.clone(), cx);
            this.toggle_right_panel(window, cx);
            this.floating
                .screens
                .cards
                .close(&this.thread_key().unwrap());
            let opened = open(this, "a", PanelTarget::Device, window, cx).unwrap();
            assert!(opened.note.unwrap().contains("window of its own"));
            assert!(this.in_window(&phone));
            assert!(!this.panel().tabs().is_shown());
            this.toggle_window(phone.clone(), cx);
            // Without a place of its own it shows in the panel.
            let opened = open(this, "a", PanelTarget::Device, window, cx).unwrap();
            assert_eq!(opened.note, None);
            assert!(this.panel().tabs().is_active(&device("phone").tab()));

            // Another device of the thread can show in the panel meanwhile.
            this.float(phone.clone(), cx);
        });
    });
    let both = [("a", "phone"), ("a", "tablet")];
    tell_devices(&workspace, devices(&both, &[]), cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let opened = open(this, "a", PanelTarget::Device, window, cx).unwrap();
            assert_eq!(opened.note, None);
            assert!(this.panel().tabs().is_active(&device("tablet").tab()));
            assert!(this.floats_now(&phone));
        });
    });
}

#[test]
// Not on Linux, Windows: only macOS shows another app's window in tern.
#[cfg(target_os = "macos")]
fn the_mac_apps_window_stays_where_the_user_put_it_too() {
    run("mac_app_apart_in_scratch");
}

// Not on Linux, Windows: only macOS shows another app's window in tern.
#[cfg(target_os = "macos")]
#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn mac_app_apart_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, cx| {
        this.select(Some(id("a")), cx);
        let thread = this.thread_key().unwrap();
        this.floating.screens.cards.open(thread, Source::MacApp);
    });
    // An agent's device does not take its card.
    tell_devices(&workspace, devices(&[], &["phone"]), cx);
    tell_devices(&workspace, devices(&[("a", "phone")], &[]), cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let opened = open(this, "a", PanelTarget::MacApp, window, cx).unwrap();
            assert!(opened.note.unwrap().contains("Mac app"));
            assert!(this.floats_now(&Source::MacApp));
            assert!(!this.panel().tabs().contains(&PanelTab::MacApp));
            assert!(!this.panel().tabs().is_shown());
        });
    });
}

/// The user put the panel away, which floated its device. The agent opened a
/// tab beside the device's and closed it, and the device was in the panel.
#[test]
fn a_tab_an_agent_opens_and_closes_leaves_the_floating_device() {
    run("beside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn beside_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let phone = Source::Device(device("phone"));
    workspace.update(cx, |this, cx| this.select(Some(id("a")), cx));
    tell_devices(&workspace, devices(&[("a", "phone")], &[]), cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.show_devices(cx);
            this.toggle_right_panel(window, cx);
            assert!(this.floats_now(&phone));
            open(this, "a", PanelTarget::Changes, window, cx).unwrap();
            this.close_panel_tab(&PanelTab::Tool(ToolTab::Changes), cx);
            assert!(this.floats_now(&phone));
            assert_eq!(this.panel_source(), None);
            assert!(!this.panel().tabs().is_shown());
        });
    });
}

#[test]
fn a_tab_that_cannot_open_says_why() {
    run("refused_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn refused_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        let mut hidden = prefs::get(cx).clone();
        hidden.panel_tools.hide(ToolTab::Search);
        prefs::install(hidden, cx);
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            let mut refused = |thread, panel| open(this, thread, panel, window, cx).unwrap_err();
            assert!(refused("a", PanelTarget::Search).contains("The search tab is hidden"));
            assert!(refused("a", PanelTarget::PullRequest).contains("no pull request"));
            // The test's server is on another machine.
            assert!(refused("a", PanelTarget::Docker).contains("another machine"));
            assert!(refused("gone", PanelTarget::Changes).contains("does not list this thread"));
            // An older server still asks for the work board, which is gone.
            let board = refused("a", PanelTarget::WorkBoard);
            assert!(board.contains("removed it"), "{board}");
            assert!(board.contains("Pull Requests and Issues pages"), "{board}");
            assert!(this.panel().tabs().is_empty());
        });
    });
}

#[test]
fn only_a_file_of_the_threads_folder_opens() {
    run("file_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn file_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            let file = |path: &str| PanelTarget::File {
                path: path.into(),
                line: Some(2),
            };
            for path in ["../secret", "src/../../secret", "/etc/hosts", "src/..", ""] {
                let refused = this.open_agents_panel(&id("b"), file(path), window, cx);
                assert!(
                    refused.is_err_and(|why| why.contains("not in this thread's folder")),
                    "{path:?}"
                );
            }
            let Ok(Doing::File(reading)) =
                this.open_agents_panel(&id("b"), file("src/a.rs"), window, cx)
            else {
                panic!("the server is asked for the file");
            };
            assert_eq!(reading.path, format!("{FOLDER}/src/a.rs"));

            let server = ServerKey(SERVER.into());
            let mut read = ReadFileResult {
                relative_path: "src/a.rs".into(),
                contents: "one\ntwo".into(),
                truncated: false,
                read_only: true,
            };
            let show = |this: &mut Workspace, read: &ReadFileResult, cx: &mut Context<_>| {
                let path = reading.path.clone();
                this.show_agents_file(&id("b"), &server, FOLDER, path, reading.line, read, cx)
            };
            // It turned out to lie outside, through a link.
            assert!(show(this, &read, cx).is_err());
            read.read_only = false;
            assert!(!show(this, &read, cx).unwrap().visible);
            assert!(this.panel().tabs().is_empty());
            this.select(Some(id("b")), cx);
            assert!(
                this.panel()
                    .tabs()
                    .is_active(&PanelTab::File(reading.path.clone()))
            );
        });
    });
}

#[test]
fn a_side_chat_opens_beside_the_thread_that_asked() {
    run("side_chat_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn side_chat_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            let (backend, mut sent) = Backend::record_requests();
            this.answer_by(backend);

            let mut opening = this.start_agents_side_chat(id("b"), cx).unwrap();
            let Some(Recorded::Dispatch(Command::ThreadFork {
                source_thread_id,
                target_thread_id: side,
                ..
            })) = sent().pop()
            else {
                panic!("the thread is forked");
            };
            assert_eq!(source_thread_id, id("b"));
            assert!(opening.try_recv().is_err());
            let listed = test_support::thread(side.as_str());
            this.change_shell(|shell| shell.threads.push(listed), cx);
            assert_eq!(opening.try_recv(), Ok(Ok(())));
            let opened = this.show_agents_side_chat(&id("b"), cx).unwrap();
            assert_eq!(opened.side_chat_thread_id.as_ref(), Some(&side));
            assert!(!opened.visible && this.panel().tabs().is_empty());

            this.select(Some(id("b")), cx);
            assert!(this.panel().tabs().is_active(&PanelTab::SideChat(side)));

            // One the server refuses tells the agent why.
            let mut refused = this.start_agents_side_chat(id("a"), cx).unwrap();
            let refused_fork = SideChatChange::Refused {
                side: this.state.starting_side_chat().unwrap().clone(),
                reason: "no".into(),
            };
            this.take(Input::SideChats(refused_fork), cx);
            assert_eq!(refused.try_recv(), Ok(Err("no".to_owned())));
        });
    });
}
