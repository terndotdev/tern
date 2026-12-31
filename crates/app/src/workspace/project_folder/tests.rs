//! What the window keeps of a project by its folder goes along when the project moves.

use gpui_kit::{App, Context, TestAppContext};
use serde_json::json;
use tern_backend::Event;
use tern_connections::servers::ServerKey;
use tern_conversation_view::file_panel::FilePanel;
use tern_core::panel::PanelTab;
use tern_protocol::shell::ShellStreamItem;
use tern_sidebar::groups::group_key;
use tern_sidebar::settings::Grouping;

use crate::prefs;
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, SERVER, open_window};

/// Has the server send the project `moved` in `folder`.
fn update(this: &mut Workspace, sequence: u64, folder: &str, cx: &mut Context<Workspace>) {
    let project = json!({
        "id": "moved", "title": "Moved", "workspaceRoot": folder,
        "repositoryIdentity": { "canonicalKey": "github.com/o/r" },
        "createdAt": "2026-12-31T12:00:00Z", "updatedAt": "2026-12-31T12:00:00Z",
    });
    let item = ShellStreamItem::ProjectUpdated {
        sequence,
        project: Box::new(serde_json::from_value(project).unwrap()),
    };
    this.receive(&ServerKey(SERVER.into()), Event::Shell(item), cx);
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
                this.open_file(path.into(), file, cx);
            }

            update(this, 2, "/new/place", cx);
            assert_eq!(group(this, cx), ("folder:/new/place".to_owned(), true));
            let kept = PanelTab::File("/old/placement/b.rs".into());
            assert_eq!(this.panel.tabs.tabs(), [kept]);

            // Nothing is left that another project in the old folder would take over.
            let prefs = prefs::get(cx);
            assert_eq!(prefs.sidebar.grouping_overrides.len(), 1);
            assert_eq!(prefs.collapsed_groups.len(), 1);
        });
    });
}
