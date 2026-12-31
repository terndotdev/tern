use gpui_kit::{Context, EntityId, TestAppContext, Window};
use tern_backend::{Backend, Event};
use tern_connections::servers::ServerKey;
use tern_conversation::file_save::SaveTarget;
use tern_core::Shell;
use tern_core::panel::PanelTab;
use tern_explorer_view::files_tab::Host as _;
use tern_panel_view::placement::{PanelMode, Surface};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::project::ReadFileResult;
use tern_protocol::shell::{ShellStreamItem, ThreadLocation};

use crate::prefs;
use crate::state::TabChange;
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, FOLDER, SERVER, open_window, open_window_with, thread};

fn file_tab(name: &str) -> PanelTab {
    PanelTab::File(format!("{FOLDER}/{name}"))
}

fn select(this: &mut Workspace, id: &str, cx: &mut Context<Workspace>) {
    this.select(Some(ThreadId(id.into())), cx);
}

/// How many panels wait for their thread to show again.
fn put_away(this: &Workspace) -> usize {
    this.state.panels().count() - 1
}

/// The server's answer to a file the panel asked for.
fn arrive(this: &mut Workspace, name: &str, cx: &mut Context<Workspace>) {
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

fn open(this: &mut Workspace, name: &str, cx: &mut Context<Workspace>) {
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
            this.change_tabs_here(TabChange::Activate(file_tab("one.rs")), cx);
            // As its button does.
            prefs::update_panels(
                |panels| panels.set_mode(Surface::Tools, PanelMode::Maximized),
                cx,
            );
        });
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let left = this.panel().tabs().clone();
            select(this, "b", cx);
            assert!(this.panel().tabs().is_empty() && !this.panel().tabs().is_shown());
            assert_eq!(prefs::get(cx).panels.tools.mode, PanelMode::Collapsed);
            open(this, "other.rs", cx);
            // Put away, and kept so.
            this.toggle_right_panel(window, cx);

            // The new thread has a panel of its own too.
            this.new_thread(ProjectId("project".into()), cx);
            assert!(this.panel().tabs().is_empty() && !this.panel().tabs().is_shown());
            open(this, "draft.rs", cx);

            select(this, "a", cx);
            assert_eq!(*this.panel().tabs(), left);
            assert_eq!(this.views().unwrap().files.len(), 2);
            assert_eq!(this.views().unwrap().files_tabs.len(), 1);
            assert!(this.views().unwrap().changes.is_some());
            assert_eq!(prefs::get(cx).panels.tools.mode, PanelMode::Maximized);

            select(this, "b", cx);
            assert_eq!(this.panel().tabs().tabs(), [file_tab("other.rs")]);
            assert!(this.panel().tabs().is_collapsed());

            this.new_thread(ProjectId("project".into()), cx);
            assert_eq!(this.panel().tabs().tabs(), [file_tab("draft.rs")]);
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
            assert!(this.panel().tabs().is_empty());
            assert_eq!(this.state.selected(), Some(&ThreadId("b".into())));
            select(this, "a", cx);
            assert!(this.panel().tabs().is_active(&file_tab("late.rs")));
        });
    });
}

/// The views of the panel on screen, by what they are.
fn views(this: &Workspace) -> Vec<EntityId> {
    let trees = this.views().unwrap().files_tabs.iter().map(|tab| {
        let (tree, _) = this.files_tree(tab.id).unwrap();
        tree.entity_id()
    });
    let changes = this
        .views()
        .unwrap()
        .changes
        .iter()
        .map(|(view, _)| view.entity_id());
    let search = this.views().unwrap().project_search.iter();
    let search = search.map(|(view, _)| view.entity_id());
    trees.chain(changes).chain(search).collect()
}

fn open_views(this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    this.open_files_tab(window, cx);
    this.open_changes(None, cx);
    this.toggle_project_search(window, cx);
}

#[test]
fn a_new_threads_panel_goes_along_with_all_it_holds_as_it_starts() {
    run("started_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn started_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let project = || ProjectId("project".into());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.new_thread(project(), cx);
            open(this, "draft.rs", cx);
            open_views(this, window, cx);
            let (tabs, held) = (this.panel().tabs().clone(), views(this));
            assert_eq!(held.len(), 3);
            let slot = this.panel().slot();
            this.read_for_panel(FOLDER.into(), format!("{FOLDER}/late.rs"), None);

            this.starts_as("c", cx);
            // The user looks elsewhere until the server lists it.
            select(this, "a", cx);
            assert!(this.panel().tabs().is_empty());
            this.change_shell(|shell| shell.threads.push(thread("c")), cx);
            select(this, "c", cx);
            assert_eq!(*this.panel().tabs(), tabs);
            assert_eq!(views(this), held);
            assert_eq!(this.panel().slot(), slot);
            assert_eq!(this.views().unwrap().files.len(), 1);

            // What the new thread asked for opens where its panel went.
            select(this, "a", cx);
            arrive(this, "late.rs", cx);
            assert!(this.panel().tabs().is_empty());
            select(this, "c", cx);
            assert!(this.panel().tabs().is_active(&file_tab("late.rs")));

            // The next new thread of the project has a panel of its own.
            this.new_thread(project(), cx);
            assert!(this.panel().tabs().is_empty());
            assert_ne!(this.panel().slot(), slot);
        });
    });
}

#[test]
fn the_panel_open_at_the_last_quit_opens_on_the_first_thread_alone() {
    run("launch_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn launch_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window_with(cx, |kept| {
        kept.panels.set_mode(Surface::Tools, PanelMode::Maximized);
    });
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            assert!(this.panel().tabs().is_shown());
            select(this, "a", cx);
            assert!(this.panel().tabs().is_shown() && this.panel().tabs().is_empty());
            assert_eq!(prefs::get(cx).panels.tools.mode, PanelMode::Maximized);
            select(this, "b", cx);
            assert!(!this.panel().tabs().is_shown());
            assert_eq!(prefs::get(cx).panels.tools.mode, PanelMode::Collapsed);
            select(this, "a", cx);
            assert!(this.panel().tabs().is_shown());
            assert_eq!(prefs::get(cx).panels.tools.mode, PanelMode::Maximized);
            // The first thread took the panel of the empty screen along.
            this.select(None, cx);
            assert!(!this.panel().tabs().is_shown());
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
            let saves = this.state.file_saves();
            let [target] = &saves.targets()[..] else {
                panic!("one file is edited");
            };
            assert!(!saves.writing(target));
            select(this, "b", cx);
            // Without waiting for the pause in typing.
            assert!(this.state.file_saves().writing(target));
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
            assert_eq!(put_away(this), 0);
            assert_eq!(this.panel().tabs().tabs(), [file_tab("other.rs")]);
            // The one on screen goes too, and a file it asked for opens
            // nowhere.
            this.receive(&server, removed(2, "b"), cx);
            assert_eq!(this.state.selected(), None);
            arrive(this, "late.rs", cx);
            assert!(this.panel().tabs().is_empty());
            assert_eq!(put_away(this), 0);
        });
        workspace.update(cx, |this, cx| {
            this.new_thread(ProjectId("project".into()), cx);
            open(this, "draft.rs", cx);
            this.switch_to(&server, cx);
            assert!(this.panel().tabs().is_empty());
            this.new_thread(ProjectId("project".into()), cx);
            assert!(this.panel().tabs().is_empty());
        });
    });
}

#[test]
fn a_panel_stays_until_the_whole_list_lacks_its_thread() {
    run("unlisted_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn unlisted_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    // Its list starts to come, and is not whole yet.
    let server = ServerKey("wss://other.invalid".into());
    let listed = |sequence, id: &str| {
        Event::Shell(ShellStreamItem::ThreadUpdated {
            sequence,
            location: ThreadLocation::Active,
            thread: Box::new(thread(id)),
        })
    };
    let removed = |sequence, id: &str| {
        Event::Shell(ShellStreamItem::ThreadRemoved {
            sequence,
            location: ThreadLocation::Active,
            thread_id: ThreadId(id.into()),
        })
    };
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let shell = Shell {
                synchronized: false,
                ..this.shell().clone()
            };
            this.add_server(&server, Backend::unconnected(), shell, cx);
            this.switch_to(&server, cx);
            // A subagent the list leaves out, opened from `a`.
            let parent = Some(ThreadId("a".into()));
            this.select_unlisted(ThreadId("child".into()), "child".into(), parent, cx);
            this.open_changes(None, cx);
            select(this, "a", cx);
            this.open_changes(None, cx);
            select(this, "b", cx);
            assert_eq!(put_away(this), 2);
            this.receive(&server, removed(1, "a"), cx);
            assert_eq!(put_away(this), 2);

            this.receive(&server, listed(2, "a"), cx);
            this.receive(&server, Event::Shell(ShellStreamItem::Synchronized), cx);
            this.receive(&server, listed(3, "b"), cx);
            assert_eq!(put_away(this), 2);
            // The panel of a subagent goes with that of its thread.
            this.receive(&server, removed(4, "a"), cx);
            assert_eq!(put_away(this), 0);
        });
    });
}
