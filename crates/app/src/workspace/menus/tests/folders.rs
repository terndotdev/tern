//! The dialogs that list a server's folders, which the system's own picker cannot see.

use gpui_kit::component::WindowExt as _;
use tern_backend::{RecordedCall, RecordedGit};
use tern_protocol::filesystem::FILESYSTEM_BROWSE;
use tern_protocol::ids::ProjectId;
use tern_protocol::project::PROJECTS_MUTATE;
use tern_sidebar::menus::ProjectAction;
use tern_sidebar_view::menus::Ask;

use super::servers::{away, failure, gone, here};
use super::*;

/// A window on a server whose projects can change folders, with another beside it, and what
/// the first is asked.
struct Scene<'a> {
    workspace: Entity<Workspace>,
    asked: Box<dyn FnMut() -> Vec<RecordedGit>>,
    cx: &'a mut VisualTestContext,
}

impl<'a> Scene<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let (workspace, cx) = open_window(cx);
        let (backend, asked) = Backend::record_git();
        workspace.update(cx, |this, cx| {
            this.answer_by(backend);
            let config = json!({
                "environment": {
                    "environmentId": "one", "label": "One",
                    "platform": { "os": "linux", "arch": "x64" }, "serverVersion": "1",
                    "capabilities": { "projectFolderChange": true }
                },
                "providers": []
            });
            this.set_config(&here(), serde_json::from_value(config).unwrap(), cx);
            let (other, _) = Backend::record_requests();
            let shell = this.shell().clone();
            this.add_server(&away(), other, shell, cx);
        });
        Self {
            workspace,
            asked: Box::new(asked),
            cx,
        }
    }

    fn calls(&mut self, method: &str) -> Vec<RecordedCall> {
        let asked = (self.asked)().into_iter();
        let calls = asked.filter_map(|asked| match asked {
            RecordedGit::Call(call) if call.method == method => Some(call),
            _ => None,
        });
        calls.collect()
    }

    fn asks(&mut self) -> bool {
        self.cx.update(|window, cx| window.has_active_dialog(cx))
    }

    /// Opens the dialog that changes the folder of the project.
    fn change_folder(&mut self) {
        self.cx.update(|window, cx| {
            self.workspace.update(cx, |this, cx| {
                let ask = Ask::Project {
                    server: here(),
                    project: ProjectId("project".into()),
                    title: "Project".into(),
                    action: ProjectAction::ChangeFolder,
                };
                this.answer_menu(ask, window, cx);
            });
        });
        draw(self.cx);
        assert!(self.asks());
    }

    /// Lists the folders in the home, which is the one to take then.
    fn list(&mut self) {
        let [list] = <[_; 1]>::try_from(self.calls(FILESYSTEM_BROWSE))
            .ok()
            .unwrap();
        list.answer(Ok(json!({ "parentPath": "/home/me", "entries": [] })));
        draw(self.cx);
    }

    /// Has the window follow the server no more.
    fn remove(&mut self) {
        self.workspace.update(self.cx, |this, cx| {
            this.drop_server(&here(), cx);
            // What it was asked for goes nowhere.
            assert!(this.run(&here()).is_none());
        });
        draw(self.cx);
    }

    fn take(&mut self) {
        self.cx.simulate_keystrokes("enter");
        draw(self.cx);
    }
}

#[test]
fn a_projects_folder_changes_on_the_server_the_dialog_was_opened_for() {
    run("folders::changed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn changed_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Scene::new(cx);
    desk.change_folder();
    desk.list();
    desk.workspace
        .update(desk.cx, |this, cx| this.switch_to(&away(), cx));
    draw(desk.cx);
    desk.take();
    assert!(!desk.asks());
    let changes = desk.calls(PROJECTS_MUTATE);
    let [change] = &changes[..] else {
        panic!("one change goes");
    };
    assert_eq!(change.input["workspaceRoot"], "/home/me");
}

#[test]
fn a_dialog_says_that_its_server_was_removed() {
    run("folders::removed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn removed_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Scene::new(cx);
    desk.change_folder();
    desk.list();
    desk.remove();
    desk.take();
    assert!(desk.calls(PROJECTS_MUTATE).is_empty());
    assert_eq!(failure(&desk.workspace, desk.cx), Some(gone()));
}

#[test]
fn a_folder_is_added_to_the_server_the_dialog_was_opened_for() {
    run("folders::added_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn added_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Scene::new(cx);
    desk.cx.update(|window, cx| {
        desk.workspace
            .update(cx, |this, cx| this.pick_project(window, cx))
    });
    draw(desk.cx);
    desk.list();
    desk.remove();
    desk.take();
    assert!(!desk.asks());
    assert_eq!(failure(&desk.workspace, desk.cx), Some(gone()));
}
