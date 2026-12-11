//! Saving the files the user edits in the file panel: one
//! [`SaveQueue`] per file, kept by the workspace so a tab that closes
//! still finishes its last write, as upstream's `fileSaveSessions` keeps a
//! session open until its flush settles. Each write goes to the server
//! that read the file.

use std::rc::Rc;
use std::time::Instant;

use tern_backend::Backend;
use tern_conversation::file_save::{Next, SaveQueue, SaveTarget};
use tern_conversation_view::file_panel::Saver;
use tern_core::RpcError;
use tern_protocol::project::{WRITE_FILE, WriteFileInput, WriteFileResult};

use super::*;

/// One file's queue, with the server its writes go to and the timer that
/// waits for the user to pause.
pub(super) struct FileSave {
    queue: SaveQueue,
    backend: Backend,
    timer: Option<Task<()>>,
}

/// Why the server would not write a file, in words the user reads.
fn refusal(error: &RpcError, cx: &App) -> String {
    use tern_protocol::project::{ReadFileError, ReadFileFailure::*};
    let t = conversation_text(cx);
    let RpcError::Failed(value) = error else {
        return error.to_string();
    };
    match ReadFileError::from_server(value, error.to_string()).failure {
        Some(WorkspacePathOutsideRoot) => t.save_refused_folder.to_owned(),
        Some(ResolvedPathOutsideRoot) => t.save_refused_link.to_owned(),
        Some(OperationFailed | PathNotFile | BinaryFile) => t.save_refused_write.to_owned(),
        None => error.to_string(),
    }
}

impl Workspace {
    /// What the file panel calls with each edit of a file it can save.
    pub(super) fn file_saver(&self, cx: &mut Context<Self>) -> Saver {
        let this = cx.weak_entity();
        Rc::new(move |target: &SaveTarget, text: String, cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.file_edited(target.clone(), text, cx));
        })
    }

    /// Makes `file`, read from `cwd` at `path`, one the user can edit and
    /// save, when the server can write it back, and shows markdown as the
    /// user last chose.
    pub(super) fn editable_file(
        &self,
        file: FilePanel,
        cwd: &str,
        path: &str,
        read: &tern_protocol::project::ReadFileResult,
        cx: &mut Context<Self>,
    ) -> FilePanel {
        let file = file.show_rendered(prefs::get(cx).render_markdown);
        // The Files tab and links name a file by its absolute path.
        let relative = path
            .strip_prefix(cwd.trim_end_matches('/'))
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(&read.relative_path);
        match SaveTarget::of_read(cwd, relative, read.truncated, read.read_only) {
            Some(target) => {
                let failure = self
                    .file_saves
                    .get(&target)
                    .and_then(|save| save.queue.failure().map(str::to_owned));
                let mut file = file.editable(target, self.file_saver(cx));
                file.set_save_failure(failure);
                file
            }
            None => file,
        }
    }

    /// The user changed the file at `target` to `text`.
    fn file_edited(&mut self, target: SaveTarget, text: String, cx: &mut Context<Self>) {
        let backend = match self.file_saves.get(&target) {
            Some(save) => save.backend.clone(),
            None => match self.backend() {
                Some(backend) => backend.clone(),
                None => return,
            },
        };
        let save = self
            .file_saves
            .entry(target.clone())
            .or_insert_with(|| FileSave {
                queue: SaveQueue::default(),
                backend,
                timer: None,
            });
        save.queue.change(text, Instant::now());
        self.pump_save(target, cx);
    }

    /// Writes what is left of the file at `target` without waiting, as its
    /// tab closes.
    pub(super) fn flush_file(&mut self, target: Option<&SaveTarget>, cx: &mut Context<Self>) {
        let Some(target) = target else {
            return;
        };
        if let Some(save) = self.file_saves.get_mut(target) {
            save.queue.flush();
            self.pump_save(target.clone(), cx);
        }
    }

    /// Whether the file at `target` has edits not written yet.
    pub(super) fn file_pending(&self, target: Option<&SaveTarget>) -> bool {
        target
            .and_then(|target| self.file_saves.get(target))
            .is_some_and(|save| save.queue.pending())
    }

    /// Does what the queue of `target` asks for now.
    fn pump_save(&mut self, target: SaveTarget, cx: &mut Context<Self>) {
        let Some(save) = self.file_saves.get_mut(&target) else {
            return;
        };
        match save.queue.next(Instant::now()) {
            Next::Idle => {
                if save.queue.settled() && !save.queue.pending() {
                    self.file_saves.remove(&target);
                }
            }
            Next::Wait(delay) => {
                let timer = cx.background_executor().timer(delay);
                let waiting = target.clone();
                save.timer = Some(cx.spawn(async move |this, cx| {
                    timer.await;
                    let _ = this.update(cx, |this, cx| this.pump_save(waiting, cx));
                }));
            }
            Next::Write { revision, contents } => {
                save.timer = None;
                let input = WriteFileInput {
                    cwd: target.cwd.clone(),
                    relative_path: target.relative_path.clone(),
                    contents,
                };
                let answer = save.backend.call::<_, WriteFileResult>(WRITE_FILE, input);
                cx.spawn(async move |this, cx| {
                    let answer = answer.await;
                    let _ = this.update(cx, |this, cx| {
                        let result = match answer {
                            Ok(result) => result.map(drop).map_err(|error| refusal(&error, cx)),
                            Err(_) => Err(RpcError::Interrupted.to_string()),
                        };
                        this.file_written(target, revision, result, cx)
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// The write of `revision` of the file at `target` ended with `result`.
    fn file_written(
        &mut self,
        target: SaveTarget,
        revision: u64,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        let Some(save) = self.file_saves.get_mut(&target) else {
            return;
        };
        save.queue.finished(revision, result);
        let failure = save.queue.failure().map(str::to_owned);
        let open = self
            .files
            .values_mut()
            .chain(self.files_preview.as_mut())
            .filter(|file| file.save_target() == Some(&target));
        for file in open {
            file.set_save_failure(failure.clone());
        }
        self.pump_save(target, cx);
    }

    /// Asks where to save a copy of the file in the tab that shows, in
    /// Downloads first, and writes it there.
    pub(super) fn save_file_copy(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.active_file() else {
            return;
        };
        let (name, text) = (file.name().to_string(), file.text(cx));
        let home = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        let downloads = home.join("Downloads");
        let directory = if downloads.is_dir() { downloads } else { home };
        let chosen = cx.prompt_for_new_path(&directory, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let written = cx
                .background_spawn(async move { std::fs::write(&path, text) })
                .await;
            if let Err(error) = written {
                let _ = this.update(cx, |this, cx| {
                    let message =
                        (conversation_text(cx).could_not_save_file)(&name, &error.to_string());
                    this.error = Some(message.into());
                    cx.notify();
                });
            }
        })
        .detach();
    }
}
