//! Pointing a project at the folder it was moved to: the dialog that says to move the folder
//! first, the picker that adding a project uses, and what the server answers.

mod text;

use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use tern_connections::folders::Picker;
use tern_connections::project::{self, FolderAnswer};
use tern_protocol::ids::ProjectId;
use tern_protocol::project::{ChangedFolder, FolderChange, FolderRefusal, PROJECTS_MUTATE};
use tern_ui::Sends;

use self::text::t;
use crate::folder_browser;

/// The user wants to change a folder of a server that was removed.
pub struct Gone;

/// The project to change the folder of, and the server it is on.
#[derive(Clone)]
pub struct Project {
    pub server: folder_browser::Server,
    /// Says that the server was removed, so that the folder did not change.
    pub say_gone: Sends<Gone>,
    /// How the user picks a folder of the server's.
    pub picker: Picker,
    /// Whether the server says it can change a project's folder.
    pub supported: bool,
    pub id: ProjectId,
    pub title: SharedString,
    pub folder: SharedString,
}

/// Says that a project's folder is not there, for what did not find it, beside a button that changes
/// the folder. Each sentence is a line.
pub fn missing(cx: &App) -> &'static str {
    t(cx).missing
}

/// Asks where the project's folder is now and changes it.
pub fn open(project: Project, window: &mut Window, cx: &mut App) {
    if !project.supported {
        say(t(cx).old_server.into(), window, cx);
        return;
    }
    let project = Rc::new(project);
    let help = (t(cx).help)(&project.title, &project.folder);
    if project.picker == Picker::Server {
        let (server, t) = (project.server.clone(), t(cx));
        let words = folder_browser::Words {
            heading: t.heading,
            help: Some(help.into()),
            choose: t.change,
        };
        folder_browser::pick(server, words, window, cx, move |folder, window, cx| {
            change(project.clone(), folder, false, window, cx);
        });
        return;
    }
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (project, words) = (project.clone(), t(cx));
        tern_ui::surfaces::alert(alert, cx)
            .title(words.heading)
            .description(help.clone())
            .ok_text(words.choose)
            .cancel_text(crate::text::t(cx).cancel)
            .show_cancel(true)
            .on_ok(move |_, window, cx| {
                choose(project.clone(), window, cx);
                true
            })
    });
}

/// Shows the system's own folder picker.
fn choose(project: Rc<Project>, window: &mut Window, cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(t(cx).change.into()),
    });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(folder) = paths.first().and_then(|path| path.to_str()) else {
                return;
            };
            // The window may have closed meanwhile.
            let _ = cx.update(|window, cx| {
                change(project, folder.to_owned(), false, window, cx);
            });
        })
        .detach();
}

/// Sends the change. `anyway` says that the user confirmed a folder of another repository.
fn change(project: Rc<Project>, folder: String, anyway: bool, window: &mut Window, cx: &mut App) {
    let id = project.id.clone();
    let Some(mutation) = project::change_folder(id, &project.folder, &folder, anyway) else {
        return;
    };
    if !(project.server.is_followed)(cx) {
        project.say_gone.send(Gone, cx);
        return;
    }
    let answer = project
        .server
        .backend
        .call::<_, ChangedFolder>(PROJECTS_MUTATE, mutation);
    window
        .spawn(cx, async move |cx| {
            // The connection ended, which the window says on its own.
            let Ok(answer) = answer.await else {
                return;
            };
            let answer = project::folder_answer(answer);
            let _ = cx.update(|window, cx| match answer {
                FolderAnswer::Changed(left) => changed(&project, &left, window, cx),
                FolderAnswer::Refused(FolderRefusal::OtherRepository { is_repository }) => {
                    confirm(project, folder, is_repository, window, cx);
                }
                FolderAnswer::Refused(refusal) => {
                    say((t(cx).refused)(&refusal).into(), window, cx);
                }
                FolderAnswer::OldServer => say(t(cx).old_server.into(), window, cx),
                FolderAnswer::Failed(error) => {
                    say((t(cx).failed)(&error).into(), window, cx);
                }
            });
        })
        .detach();
}

/// Says that the folder changed, and what the user has to look at themselves.
fn changed(project: &Project, left: &FolderChange, window: &mut Window, cx: &mut App) {
    if left.is_whole() {
        let done = (t(cx).changed)(&project.title);
        window.push_notification(Notification::success(done), cx);
        return;
    }
    let left = (t(cx).left)(left);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let words = t(cx);
        tern_ui::surfaces::alert(alert, cx)
            .title(words.changed_partly)
            .description(left.clone())
            .ok_text(words.close)
            .show_cancel(false)
    });
}

/// Asks before the project gets a folder of another repository, which is more likely a wrong pick
/// than a move.
fn confirm(
    project: Rc<Project>,
    folder: String,
    is_repository: bool,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let words = t(cx);
        let (project, folder) = (project.clone(), folder.clone());
        tern_ui::surfaces::alert(alert, cx)
            .title(words.other_repository_title)
            .description((words.other_repository)(&folder, is_repository))
            .ok_text(words.change)
            .cancel_text(crate::text::t(cx).cancel)
            .show_cancel(true)
            .on_ok(move |_, window, cx| {
                change(project.clone(), folder.clone(), true, window, cx);
                true
            })
    });
}

/// Says why the folder did not change.
fn say(why: SharedString, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let words = t(cx);
        tern_ui::surfaces::alert(alert, cx)
            .title(words.not_changed)
            .description(why.clone())
            .ok_text(words.close)
            .show_cancel(false)
    });
}
