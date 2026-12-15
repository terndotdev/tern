use gpui_kit::component::Root;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use serde_json::json;
use tern_backend::{Backend, Event};
use tern_connections::servers::ServerKey;
use tern_connections::{local_server, saved};
use tern_conversation::file_save::SaveTarget;
use tern_core::Shell;
use tern_core::panel::{PanelTab, ToolTab};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::project::ReadFileResult;
use tern_protocol::shell::{ShellStreamItem, ThreadLocation, ThreadShell};

use crate::prefs::{self, panels::PanelMode};
use crate::workspace::{Workspace, test_support};

const SERVER: &str = "wss://fake.invalid";
const FOLDER: &str = "/project";

fn thread(id: &str) -> ThreadShell {
    serde_json::from_value(json!({
        "id": id, "projectId": "project", "title": id,
        "modelSelection": { "instanceId": "codex", "model": "fake-model" },
        "runtimeMode": "full-access", "interactionMode": "default",
        "lineage": { "relationshipToParent": null }, "status": "idle",
        "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
    }))
    .unwrap()
}

fn file_tab(name: &str) -> PanelTab {
    PanelTab::File(format!("{FOLDER}/{name}"))
}

/// A window on a server with a project and the threads `a` and `b`.
fn open_window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        prefs::install(
            prefs::Prefs {
                dismissed_local: [local_server::home_origin(local_server::DEFAULT_PORT)].into(),
                ..Default::default()
            },
            cx,
        );
    });
    let mut made = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(saved::Saved::default(), window, cx));
        made = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = made.unwrap();
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let shell = Shell {
                projects: vec![
                    serde_json::from_value(json!({
                        "id": "project", "title": "Project", "workspaceRoot": FOLDER,
                        "createdAt": "2026-12-01T12:00:00Z",
                        "updatedAt": "2026-12-01T12:00:00Z"
                    }))
                    .unwrap(),
                ],
                threads: vec![thread("a"), thread("b")],
                synchronized: true,
                ..Default::default()
            };
            let (backend, _) = Backend::record_requests();
            let server = test_support::fake_server(backend, shell, cx);
            this.servers.insert(ServerKey(SERVER.into()), server);
        })
    });
    (workspace, cx)
}

fn select(this: &mut Workspace, id: &str, cx: &mut gpui_kit::Context<Workspace>) {
    this.select(Some(ThreadId(id.into())), cx);
}

/// The server's answer to a file the panel asked for.
fn arrive(this: &mut Workspace, name: &str, cx: &mut gpui_kit::Context<Workspace>) {
    let read = Event::FileRead {
        cwd: FOLDER.into(),
        path: format!("{FOLDER}/{name}"),
        line: None,
        result: Ok(ReadFileResult {
            relative_path: name.into(),
            contents: "text".into(),
            truncated: false,
            read_only: false,
        }),
    };
    this.receive(&ServerKey(SERVER.into()), read, cx);
}

fn open(this: &mut Workspace, name: &str, cx: &mut gpui_kit::Context<Workspace>) {
    this.read_for_panel(FOLDER.into(), format!("{FOLDER}/{name}"), None);
    arrive(this, name, cx);
}

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

#[test]
fn a_thread_comes_back_to_its_own_panel() {
    run("own_panel_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn own_panel_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            select(this, "a", cx);
            open(this, "one.rs", cx);
            open(this, "two.rs", cx);
            this.open_files_tab(window, cx);
            this.open_changes(None, cx);
            this.panel.tabs.activate(&file_tab("one.rs"));
            prefs::update_panels(
                |panels| panels.set_mode(prefs::panels::Surface::Tools, PanelMode::Maximized),
                cx,
            );
            let left = this.panel.tabs.clone();

            select(this, "b", cx);
            assert!(this.panel.tabs.is_empty() && !this.panel.tabs.is_shown());
            assert_eq!(prefs::get(cx).panels.tools.mode, PanelMode::Collapsed);
            open(this, "other.rs", cx);
            // Put away, and kept so.
            this.toggle_right_panel(window, cx);

            // The new thread has a panel of its own too.
            this.new_thread(ProjectId("project".into()), cx);
            assert!(this.panel.tabs.is_empty() && !this.panel.tabs.is_shown());
            open(this, "draft.rs", cx);

            select(this, "a", cx);
            assert_eq!(this.panel.tabs, left);
            assert_eq!(this.panel.files.len(), 2);
            assert_eq!(this.panel.files_tabs.len(), 1);
            assert!(this.panel.changes.is_some());
            assert_eq!(prefs::get(cx).panels.tools.mode, PanelMode::Maximized);

            select(this, "b", cx);
            assert_eq!(this.panel.tabs.tabs(), [file_tab("other.rs")]);
            assert!(this.panel.tabs.is_collapsed());

            this.new_thread(ProjectId("project".into()), cx);
            assert_eq!(this.panel.tabs.tabs(), [file_tab("draft.rs")]);
        });
    });
}

#[test]
fn what_a_thread_asked_for_opens_in_it() {
    run("late_file_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn late_file_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            select(this, "a", cx);
            this.read_for_panel(FOLDER.into(), format!("{FOLDER}/late.rs"), None);
            select(this, "b", cx);
            arrive(this, "late.rs", cx);
            assert!(this.panel.tabs.is_empty());
            assert_eq!(this.selected, Some(ThreadId("b".into())));
            select(this, "a", cx);
            assert!(this.panel.tabs.is_active(&file_tab("late.rs")));
        });
    });
}

#[test]
fn an_edit_made_just_before_a_switch_is_written() {
    run("edit_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn edit_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            select(this, "a", cx);
            open(this, "one.rs", cx);
            let target = SaveTarget::of_read(SERVER, FOLDER, "one.rs", false, false).unwrap();
            let save = this.file_saver(cx);
            cx.defer(move |cx| save(&target, "edited".into(), cx));
        });
    });
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            assert!(!this.writing_files());
            select(this, "b", cx);
            // Without waiting for the pause in typing.
            assert!(this.writing_files());
        });
    });
}

#[test]
fn a_panel_goes_with_its_thread_and_server() {
    run("gone_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn gone_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let server = ServerKey(SERVER.into());
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let removed = |sequence, id: &str| {
                Event::Shell(ShellStreamItem::ThreadRemoved {
                    sequence,
                    location: ThreadLocation::Active,
                    thread_id: ThreadId(id.into()),
                })
            };
            select(this, "a", cx);
            open(this, "one.rs", cx);
            select(this, "b", cx);
            open(this, "other.rs", cx);
            this.read_for_panel(FOLDER.into(), format!("{FOLDER}/late.rs"), None);
            this.receive(&server, removed(1, "a"), cx);
            assert_eq!(this.panels.away().count(), 0);
            assert_eq!(this.panel.tabs.tabs(), [file_tab("other.rs")]);
            // The one on screen goes too, and a file it asked for opens
            // nowhere.
            this.receive(&server, removed(2, "b"), cx);
            assert_eq!(this.selected, None);
            arrive(this, "late.rs", cx);
            assert!(this.panel.tabs.is_empty());
            assert_eq!(this.panels.away().count(), 0);
        });
        workspace.update(cx, |this, cx| {
            this.new_thread(ProjectId("project".into()), cx);
            open(this, "draft.rs", cx);
            this.switch_to(&server, cx);
            assert!(this.panel.tabs.is_empty());
            this.new_thread(ProjectId("project".into()), cx);
            assert!(this.panel.tabs.is_empty());
        });
    });
}

#[test]
fn a_tool_of_the_whole_window_stays_while_a_thread_has_it() {
    run("shared_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn shared_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let board = PanelTab::Tool(ToolTab::WorkBoard);
            select(this, "a", cx);
            this.open_work_board(window, cx);
            select(this, "b", cx);
            this.sync_work_board(cx);
            assert!(this.work_board.is_none());
            select(this, "a", cx);
            this.make_shown_work_board(window, cx);
            assert!(this.work_board.is_some());
            // Floated from another thread, it shows nowhere else.
            select(this, "b", cx);
            this.open_work_board(window, cx);
            this.float(tern_devices::mini_player::Source::WorkBoard, cx);
            select(this, "a", cx);
            assert!(!this.panel.tabs.contains(&board));
        });
    });
}
