//! What the window keeps of a project by its folder goes along when the project moves.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{App, Context, TestAppContext, VisualTestContext, Window, px, size};
use serde_json::json;
use tern_backend::Event;
use tern_connections::servers::{ServerKey, ServerProject};
use tern_conversation::file_save::SaveTarget;
use tern_conversation_view::file_panel::FilePanel;
use tern_core::command::{Attempt, NotSent};
use tern_core::panel::PanelTab;
use tern_protocol::ids::{MessageId, ProjectId, ThreadId};
use tern_protocol::shell::ShellStreamItem;
use tern_sidebar::groups::group_key;
use tern_sidebar::settings::Grouping;
use tern_terminal::server::TerminalEvent;

use crate::prefs;
use crate::workspace::Workspace;
use crate::workspace::events::Incoming;
use crate::workspace::test_support::{self, FOLDER, SERVER, follow_channel, open_window};

/// What the server sends once the project `id` is in `folder`.
fn updated(id: &str, sequence: u64, folder: &str) -> Event {
    let project = json!({
        "id": id, "title": "Moved", "workspaceRoot": folder,
        "repositoryIdentity": { "canonicalKey": "github.com/o/r" },
        "createdAt": "2026-12-31T12:00:00Z", "updatedAt": "2026-12-31T12:00:00Z",
    });
    Event::Shell(ShellStreamItem::ProjectUpdated {
        sequence,
        project: Box::new(serde_json::from_value(project).unwrap()),
    })
}

/// Has the server send the project `moved` in `folder`.
fn update(this: &mut Workspace, sequence: u64, folder: &str, cx: &mut Context<Workspace>) {
    let event = updated("moved", sequence, folder);
    this.receive(&ServerKey(SERVER.into()), event, cx);
}

/// The key of the group the project is in, and whether the group is folded.
fn group(this: &Workspace, cx: &App) -> (String, bool) {
    let prefs = prefs::get(cx);
    let mut projects = this.shell().projects.iter();
    let project = projects.find(|project| project.id.0 == "moved").unwrap();
    let key = group_key(project, &prefs.sidebar);
    let folded = prefs.collapsed_groups.contains(&key);
    (key, folded)
}

#[test]
fn a_moved_project_keeps_its_group_and_lets_go_of_the_files_of_its_old_folder() {
    test_support::run_in_scratch(concat!(module_path!(), "::moved_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn moved_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            update(this, 1, "/old/place", cx);
            let mut listed = prefs::get(cx);
            let separate = Some(Grouping::Separate);
            listed.sidebar.set_grouping_for("/old/place", separate);
            prefs::install(listed, cx);
            prefs::toggle_group("folder:/old/place", cx);
            assert_eq!(group(this, cx), ("folder:/old/place".to_owned(), true));
            for path in ["/old/place/a.rs", "/old/placement/b.rs"] {
                let file = FilePanel::new(path.into(), None, String::new(), false);
                this.open_file(this.panel().slot(), path.into(), file, cx);
            }

            update(this, 2, "/new/place", cx);
            assert_eq!(group(this, cx), ("folder:/new/place".to_owned(), true));
            let kept = PanelTab::File("/old/placement/b.rs".into());
            assert_eq!(this.panel().tabs().tabs(), [kept]);

            // Nothing is left that another project in the old folder would take over.
            let prefs = prefs::get(cx);
            assert_eq!(prefs.sidebar.grouping_overrides.len(), 1);
            assert_eq!(prefs.collapsed_groups.len(), 1);
        });
    });
}

/// Opens the file at `path` in a Files tab of its own, and returns what types in it.
fn open_in_files_tab(
    this: &mut Workspace,
    path: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> impl FnOnce(&str, &mut App) + use<> {
    this.open_files_tab(window, cx);
    let (folder, name) = path.rsplit_once('/').unwrap();
    let bare = this.views_mut().files_tabs.iter_mut();
    let mut bare = bare.filter(|tab| tab.preview.is_none());
    bare.next().unwrap().pending = Some((path.to_owned(), name.to_owned()));

    let target = SaveTarget::of_read(SERVER, folder, name, false, false).unwrap();
    let saver = this.file_saver(cx);
    let file = FilePanel::new(path.to_owned(), None, String::new(), false);
    let file = file.editable(target.clone(), saver.clone());
    this.open_file(this.panel().slot(), path.to_owned(), file, cx);
    move |text, cx| saver(&target, text.to_owned(), cx)
}

#[test]
fn an_edited_file_of_a_files_tab_gets_a_tab_of_its_own_as_the_project_moves() {
    test_support::run_in_scratch(concat!(module_path!(), "::edited_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn edited_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let away = "/old/place/away.rs";
    let shown = "/old/place/shown.rs";
    let alone = |path: &str| PanelTab::File(path.to_owned());
    cx.update(|_, cx| prefs::set_auto_save(false, cx));
    cx.update(|window, cx| {
        let (type_away, type_shown) = workspace.update(cx, |this, cx| {
            update(this, 1, "/old/place", cx);
            this.select(Some(ThreadId("a".into())), cx);
            let type_away = open_in_files_tab(this, away, window, cx);
            this.new_thread(ProjectId("moved".into()), cx);
            let type_shown = open_in_files_tab(this, shown, window, cx);
            let _ = open_in_files_tab(this, "/old/place/untouched.rs", window, cx);
            (type_away, type_shown)
        });
        type_away("typed", cx);
        type_shown("typed", cx);

        workspace.update(cx, |this, cx| {
            update(this, 2, "/new/place", cx);
            // The tab of the file that was not edited is left with its tree.
            let tabs = this.panel().tabs().tabs();
            assert!(matches!(tabs, [first, PanelTab::Files(_)] if *first == alone(shown)));
            assert!(this.views().unwrap().files.contains_key(shown));
            let [tree] = this.views().unwrap().files_tabs.as_slice() else {
                panic!("one Files tab is left");
            };
            assert!(tree.preview.is_none());

            // A thread that is not on screen keeps its edited file as well.
            this.select(Some(ThreadId("a".into())), cx);
            assert_eq!(this.panel().tabs().tabs(), [alone(away)]);
            assert!(this.views().unwrap().files.contains_key(away));
            assert_eq!(this.unsaved_shown().len(), 2);
        });
    });
}

/// The folder that the composer says is not there, and the project the footer says it of.
fn said(this: &Workspace, cx: &App) -> (Option<String>, Option<String>) {
    let view = this.stage.conversations.main.read(cx);
    let footer = this.state.failure();
    let footer = footer.and_then(|failure| failure.without_folder.clone());
    (
        view.missing_folder().map(ToString::to_string),
        footer.map(|project| project.id.0),
    )
}

/// Has the server refuse to start a thread in `moved`, whose folder is gone.
fn refuse_start(this: &mut Workspace, cx: &mut Context<Workspace>) {
    let refused = NotSent {
        reason: "no folder".into(),
        folder_missing: Some(ProjectId("moved".into())),
    };
    let event = Event::SendFailed(MessageId("m".into()), ThreadId("new".into()), refused);
    this.receive(&ServerKey(SERVER.into()), event, cx);
}

#[test]
fn a_missing_folder_is_said_where_the_user_is_until_the_project_has_another() {
    test_support::run_in_scratch(concat!(module_path!(), "::missing_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn missing_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let old = Some("/old/place".to_owned());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            update(this, 1, "/old/place", cx);

            // The user left the new thread, so the sidebar says it, and still does when they put
            // the dialog away.
            refuse_start(this, cx);
            assert_eq!(said(this, cx), (None, Some("moved".to_owned())));
            let project = ServerProject::new(ServerKey(SERVER.into()), ProjectId("moved".into()));
            this.change_project_folder(project, window, cx);
            assert_eq!(said(this, cx), (None, Some("moved".to_owned())));
            update(this, 2, "/new/place", cx);
            assert_eq!(said(this, cx), (None, None));

            // Still on the new thread, they read it above the composer.
            update(this, 3, "/old/place", cx);
            this.stage.conversations.main.update(cx, |view, cx| {
                view.say_missing_folder("/old/place".into(), cx)
            });
            assert_eq!(said(this, cx), (old.clone(), None));
            // Another failure there takes its place, and the other way round.
            this.stage.conversations.main.update(cx, |view, cx| {
                view.say_failure(Attempt::Action, "no".into(), cx);
                assert!(view.missing_folder().is_none());
                view.say_missing_folder("/old/place".into(), cx);
                assert!(view.failure().is_none());
            });
            update(this, 4, "/new/place", cx);
            assert_eq!(said(this, cx), (None, None));
        });
    });
}

#[test]
fn a_terminal_offers_to_change_a_missing_folder_until_the_project_has_another() {
    test_support::run_in_scratch(concat!(module_path!(), "::terminal_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn terminal_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1400.), px(800.)));
    let server = follow_channel(&workspace, cx);
    let offers = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, _| window.try_find("change-folder").is_some())
    };
    let thread = ThreadId("a".into());
    let terminal = cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(thread.clone()), cx);
            this.open_terminal_in_panel(window, cx);
            let Some(PanelTab::Terminal(id)) = this.panel().tabs().active() else {
                panic!("the terminal shows");
            };
            id.clone()
        })
    });
    assert!(!offers(cx));

    let missing = Incoming::Terminal(TerminalEvent::FolderMissing {
        thread,
        terminal,
        folder: FOLDER.into(),
        message: "no folder".into(),
    });
    server.send(missing).ok().unwrap();
    assert!(offers(cx));

    let moved = updated("project", 1, "/new/place");
    server
        .send(Incoming::Backend(Box::new(moved)))
        .ok()
        .unwrap();
    assert!(!offers(cx));
}
