//! The settings' Backup and migration section (`docs/backup.md`): what to
//! export, the button that opens a backup file from another computer in a
//! dialog with what it would change here, and how the last import went. [`show_taken_in`] says that
//! after the restart. The section reaches the server through a [`Host`].

mod export;
mod import;
mod outcome;
mod parts;
mod preview;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(test)]
mod tests;
mod text;

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::*;
use serde_json::Value;
use tern_backup::{Choice, Import, Part, refusal};
use tern_core::RpcError;
use tern_protocol::backup::*;
use tern_ui::look::{self, Lucide};
use tokio::sync::oneshot;

pub use outcome::show_taken_in;
pub use text::{Text, t};

/// What this computer's server answers. The sender dropped means the
/// connection went away.
pub type Answer<T> = oneshot::Receiver<Result<T, RpcError>>;

/// What the section asks of the app: this computer's server, whichever
/// server is on screen, and the restart that takes an import in. A call
/// gives `None` while tern is not connected to it.
pub trait Host {
    fn connected(&self, cx: &App) -> bool;
    /// Where the app keeps its files. `None` without a home folder.
    fn folders(&self) -> Option<BackupFolders>;
    fn survey(&self, input: BackupFolders, cx: &App) -> Option<Answer<BackupSurvey>>;
    fn export(&self, input: BackupExportInput, cx: &App) -> Option<Answer<BackupExported>>;
    fn inspect(&self, input: BackupInspectInput, cx: &App) -> Option<Answer<BackupPreview>>;
    fn import(&self, input: BackupImportInput, cx: &App) -> Option<Answer<BackupStaged>>;
    fn discard(&self, input: BackupRef, cx: &App) -> Option<Answer<Value>>;
    fn last_import(&self, cx: &App) -> Option<Answer<BackupLastImport>>;
    /// Restarts tern, asking about unsaved files first as any quit does.
    fn restart(&self, cx: &mut App);
}

/// Why something was not done.
#[derive(Debug, Clone)]
enum Problem {
    Refused(BackupError),
    /// The connection went away.
    Lost,
    Other(String),
}

impl Problem {
    fn of(error: &RpcError) -> Self {
        match (refusal(error), error) {
            (Some(refused), _) => Self::Refused(refused),
            (None, RpcError::Closed(_) | RpcError::Interrupted) => Self::Lost,
            (None, error) => Self::Other(error.to_string()),
        }
    }

    /// What to do about it, and what it is about.
    fn said(&self, t: &Text) -> (&'static str, Option<String>) {
        match self {
            Self::Refused(error) => {
                let about = match error.reason {
                    // The system's own words, such as that the disk is full.
                    BackupErrorReason::Disk => vec![error.message.clone()],
                    BackupErrorReason::NotAllowed | BackupErrorReason::Running => Vec::new(),
                    _ => error.paths.clone(),
                };
                let about = Some(about.join("\n")).filter(|about| !about.is_empty());
                ((t.reasons)(error.reason), about)
            }
            Self::Lost => (t.lost, None),
            Self::Other(error) => (t.other, Some(error.clone())),
        }
    }
}

/// Where the export stands.
enum Exporting {
    Idle,
    Running,
    Done(BackupExported),
    Failed(Problem),
}

/// The backup file in the dialog. It stays once the dialog closes, which
/// fades out with it, until another file is opened.
struct Opened {
    name: String,
    import: Import,
    /// The server makes what was chosen ready.
    preparing: bool,
    problem: Option<Problem>,
    scroll: ScrollHandle,
}

/// Where the import stands outside of the dialog.
enum Importing {
    Idle,
    /// The server checks the file.
    Opening,
    /// The next start takes it in.
    Staged {
        import_id: String,
        /// Why it could not be dropped.
        problem: Option<Problem>,
    },
    Failed(Problem),
}

/// A list that shows only its count until the user opens it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Fold {
    /// What an export left out.
    LeftOut,
    /// The projects whose folders are here.
    Found,
    EnterAgain,
    Commands,
    /// The files outside of tern past the first few.
    Replaces,
}

/// The section. The app keeps one while it runs, so an export goes on when
/// the settings close.
pub struct BackupView {
    app: Rc<dyn Host>,
    shown: bool,
    /// What there is to export, or why that is not known.
    survey: Option<Result<BackupSurvey, Problem>>,
    surveying: bool,
    /// What to export, once the first survey said what there is.
    chosen: Option<Choice>,
    exporting: Exporting,
    /// The lists the user opened.
    unfolded: HashSet<Fold>,
    importing: Importing,
    opened: Option<Opened>,
    last: Option<BackupOutcome>,
}

impl BackupView {
    pub fn new(app: Rc<dyn Host>) -> Self {
        Self {
            app,
            shown: false,
            survey: None,
            surveying: false,
            chosen: None,
            exporting: Exporting::Idle,
            unfolded: HashSet::new(),
            importing: Importing::Idle,
            opened: None,
            last: None,
        }
    }

    /// Called as the settings draw: looks at what there is each time the
    /// section comes on screen, and again once tern connects.
    pub fn follow(&mut self, shown: bool, cx: &mut Context<Self>) {
        let comes = shown && !self.shown;
        self.shown = shown;
        if shown && !self.surveying && (comes || self.survey.is_none()) && self.app.connected(cx) {
            self.refresh(cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(folders) = self.app.folders() else {
            self.survey = Some(Err(Problem::Other(tern_core::dirs::UNKNOWN.to_owned())));
            return;
        };
        self.surveying = true;
        let survey = self.app.survey(folders, cx);
        self.ask(survey, cx, |this, survey, _| {
            this.surveying = false;
            if let Ok(survey) = &survey
                && this.chosen.is_none()
            {
                let sections = survey.sections.iter().map(|size| size.section);
                this.chosen = Some(Choice::of(sections));
            }
            this.survey = Some(survey);
        });
        let last = self.app.last_import(cx);
        self.ask(last, cx, |this, last, _| {
            if let Ok(last) = last {
                this.last = last.outcome;
            }
        });
    }

    /// Hands `then` what the server answered.
    fn ask<T: Send + 'static>(
        &mut self,
        answer: Option<Answer<T>>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<T, Problem>, &mut Context<Self>) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let result = match answer {
                None => Err(Problem::Lost),
                Some(answer) => match answer.await {
                    Ok(result) => result.map_err(|error| Problem::of(&error)),
                    Err(_) => Err(Problem::Lost),
                },
            };
            let _ = this.update(cx, |this, cx| {
                then(this, result, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle(&mut self, fold: Fold, cx: &mut Context<Self>) {
        if !self.unfolded.remove(&fold) {
            self.unfolded.insert(fold);
        }
        cx.notify();
    }

    fn choose_export(&mut self, part: Part, on: bool, cx: &mut Context<Self>) {
        if let Some(chosen) = &mut self.chosen {
            chosen.set(part, on);
            cx.notify();
        }
    }

    /// Asks where to save the backup file, then writes it.
    fn export(&mut self, cx: &mut Context<Self>) {
        let home = tern_core::dirs::home().unwrap_or_default();
        let downloads = home.join("Downloads");
        let folder = if downloads.is_dir() { downloads } else { home };
        let day = jiff::ZonedDateTime::now().strftime("%Y-%m-%d").to_string();
        let name = format!("tern-{day}.{}", tern_backup::EXTENSION);
        let to = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(to))) = to.await {
                let _ = this.update(cx, |this, cx| this.export_to(to, cx));
            }
        })
        .detach();
    }

    fn export_to(&mut self, to: PathBuf, cx: &mut Context<Self>) {
        let (Some(folders), Some(chosen)) = (self.app.folders(), &self.chosen) else {
            return;
        };
        let input = BackupExportInput {
            path: to.display().to_string(),
            folders,
            sections: chosen.sections(),
            agents: chosen.agents(),
        };
        self.exporting = Exporting::Running;
        self.unfolded.remove(&Fold::LeftOut);
        cx.notify();
        let answer = self.app.export(input, cx);
        self.ask(answer, cx, |this, result, cx| {
            this.exporting = match result {
                Ok(exported) => Exporting::Done(exported),
                Err(problem) => {
                    // Such as a thread that started to run.
                    this.refresh(cx);
                    Exporting::Failed(problem)
                }
            };
        });
    }

    /// Asks for a backup file, then has the server check it.
    fn open_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let window = window.window_handle();
        let files = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t(cx).open_prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(files))) = files.await
                && let Some(file) = files.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| this.inspect(file, window, cx));
            }
        })
        .detach();
    }

    /// Has the server check `file`, then opens it in a dialog of `window`.
    fn inspect(&mut self, file: PathBuf, window: AnyWindowHandle, cx: &mut Context<Self>) {
        let Some(folders) = self.app.folders() else {
            return;
        };
        let name = file.file_name().unwrap_or(file.as_os_str());
        let name = name.to_string_lossy().into_owned();
        let input = BackupInspectInput {
            path: file.display().to_string(),
            folders,
        };
        self.importing = Importing::Opening;
        cx.notify();
        let answer = self.app.inspect(input, cx);
        self.ask(answer, cx, move |this, result, cx| {
            let preview = match result {
                Ok(preview) => preview,
                Err(problem) => {
                    this.importing = Importing::Failed(problem);
                    return;
                }
            };
            this.importing = Importing::Idle;
            this.unfolded.retain(|fold| *fold == Fold::LeftOut);
            this.opened = Some(Opened {
                name,
                import: Import::new(preview),
                preparing: false,
                problem: None,
                scroll: ScrollHandle::new(),
            });
            let view = cx.entity();
            // It fails when the window closed meanwhile.
            let _ = window.update(cx, |_, window, cx| preview::show(view, window, cx));
        });
    }

    /// Changes what the user chose of the opened file.
    fn change_import(&mut self, change: impl FnOnce(&mut Import), cx: &mut Context<Self>) {
        if let Some(opened) = self.opened.as_mut().filter(|opened| !opened.preparing) {
            change(&mut opened.import);
            opened.problem = None;
            cx.notify();
        }
    }

    /// Asks where the project that was in `from` is on this computer.
    fn choose_folder(&mut self, from: String, cx: &mut Context<Self>) {
        let folders = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t(cx).open_prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(folders))) = folders.await
                && let Some(folder) = folders.first()
            {
                let folder = folder.display().to_string();
                let _ = this.update(cx, |this, cx| {
                    this.change_import(|import| import.move_project(&from, folder), cx)
                });
            }
        })
        .detach();
    }

    /// Makes what was chosen ready, then closes the dialog in `window` and
    /// restarts tern, which takes it in.
    fn take_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(opened) = self.opened.as_mut().filter(|opened| !opened.preparing) else {
            return;
        };
        let Some(input) = opened.import.input() else {
            return;
        };
        (opened.preparing, opened.problem) = (true, None);
        cx.notify();
        let window = window.window_handle();
        let answer = self.app.import(input, cx);
        self.ask(answer, cx, move |this, result, cx| match result {
            Ok(staged) => {
                this.importing = Importing::Staged {
                    import_id: staged.import_id,
                    problem: None,
                };
                let _ = window.update(cx, |_, window, cx| window.close_dialog(cx));
                this.app.clone().restart(cx);
            }
            Err(failed) => {
                if let Some(opened) = &mut this.opened {
                    (opened.preparing, opened.problem) = (false, Some(failed));
                }
            }
        });
    }

    /// Tells the server that the opened file is not taken in.
    fn drop_opened(&mut self, cx: &mut Context<Self>) {
        if let Some(opened) = &self.opened {
            let import_id = opened.import.preview().import_id.clone();
            let answer = self.app.discard(BackupRef { import_id }, cx);
            // The next file the server opens takes its place anyway.
            self.ask(answer, cx, |_, _, _| {});
        }
    }

    /// Drops the staged import.
    fn discard(&mut self, cx: &mut Context<Self>) {
        let Importing::Staged { import_id, .. } = &self.importing else {
            return;
        };
        let import_id = import_id.clone();
        let answer = self.app.discard(BackupRef { import_id }, cx);
        self.ask(answer, cx, move |this, result, _| {
            // It is gone only once the server says so.
            if let Importing::Staged { problem, .. } = &mut this.importing {
                match result {
                    Ok(_) => this.importing = Importing::Idle,
                    Err(failed) => *problem = Some(failed),
                }
            }
        });
    }
}

impl Render for BackupView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.app.connected(cx) && matches!(self.survey, None | Some(Err(_))) {
            let empty = look::empty_state(Lucide::ArchiveRestore, t(cx).connect, None, cx);
            return div().w_full().h(px(240.)).child(empty);
        }
        v_flex()
            .w_full()
            .gap_8()
            .pt_2()
            .child(self.render_export(cx))
            .child(self.render_import(cx))
            .children(self.last.as_ref().map(|last| outcome::last(last, cx)))
    }
}
