//! Saving the files the user edits in the file panel: one
//! [`SaveQueue`] per file, kept by the workspace so a tab that closes
//! still finishes its last write, as upstream's `fileSaveSessions` keeps a
//! session open until its flush settles. Each write goes to the server
//! that read the file.
//!
//! With auto save off, an edit is written only when the user saves it, and
//! a save first reads the file again: one that changed on disk since tern
//! last saw it is not overwritten until the user chooses
//! ([`Workspace::overwrite_file`], [`Workspace::reload_file`]).

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::rc::Rc;
use std::time::{Duration, Instant};

use tern_backend::Backend;
use tern_conversation::file_save::{Next, SaveQueue, SaveTarget};
use tern_conversation_view::file_panel::Saver;
use tern_core::RpcError;
use tern_core::panel::PanelTab;
use tern_protocol::project::{
    READ_FILE, ReadFileInput, ReadFileResult, WRITE_FILE, WriteFileInput, WriteFileResult,
};

use super::*;

/// One file's queue, with the server its writes go to and the timer that
/// waits for the user to pause.
pub(super) struct FileSave {
    queue: SaveQueue,
    backend: Backend,
    timer: Option<Task<()>>,
    /// The file as it is on disk now, when it changed after the edits not
    /// saved yet: kept until the user overwrites it or reloads it.
    newer: Option<Newer>,
    /// The next write goes without reading the file first: the user chose
    /// to overwrite one tern could not compare.
    overwrite: bool,
}

/// A file on disk that changed after the edits not saved yet.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Newer {
    /// Its text now, which a reload shows.
    Text(String),
    /// The server could not read it whole as text, so tern cannot tell
    /// what changed: it grew past what the server reads whole, turned
    /// binary, or was deleted or locked. A reload reads it again, and it
    /// opens read-only or says why it cannot.
    Unknown,
}

/// What a save with auto save off finds on disk, `read` before the write,
/// when tern last saw the file as `seen`: whether it changed since. A file
/// cut short, or one the server answers it cannot read, cannot be compared
/// and counts as changed, so it is not replaced without asking. A read
/// with no answer from the server fails the save, which keeps its edits
/// and says why.
fn changed_since(
    seen: u64,
    read: Result<ReadFileResult, RpcError>,
) -> Result<Option<Newer>, RpcError> {
    let read = match read {
        Ok(read) => read,
        Err(RpcError::Failed(_)) => return Ok(Some(Newer::Unknown)),
        Err(error) => return Err(error),
    };
    if read.truncated {
        return Ok(Some(Newer::Unknown));
    }
    Ok((fingerprint(&read.contents) != seen).then_some(Newer::Text(read.contents)))
}

/// The server's answer to one write.
type WriteAnswer = tokio::sync::oneshot::Receiver<Result<WriteFileResult, RpcError>>;

/// The server's answer to a read that checks a file before a save.
type ReadAnswer = tokio::sync::oneshot::Receiver<Result<ReadFileResult, RpcError>>;

/// How long quitting waits for the last writes before it goes anyway, and
/// how long a save the user asked for before closing is waited for.
pub(super) const QUIT_WAIT: Duration = Duration::from_secs(3);

/// How long a quit sent by macOS, which did not wait, still waits for them.
const LAST_WRITES_WAIT: Duration = Duration::from_secs(1);

fn write_input(target: &SaveTarget, contents: String) -> WriteFileInput {
    WriteFileInput {
        cwd: target.cwd.clone(),
        relative_path: target.relative_path.clone(),
        contents,
    }
}

/// A short mark of a file's text, which tells whether the file changed on
/// disk since tern last read or wrote it.
pub(super) fn fingerprint(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Quits once every file the user edited is written, or after
/// [`QUIT_WAIT`] when the server does not answer, so a quit right after
/// typing keeps the edit. With auto save off, it asks first about the
/// edits not saved.
pub fn quit_when_saved(cx: &mut App) {
    if ask_before_quitting(cx) {
        return;
    }
    if !save_files(cx) {
        wait_then_quit(cx);
    } else {
        cx.quit();
    }
}

/// Whether the main window may close now. Closing it quits the app, so
/// with edits still on their way it waits for them, then quits. With auto
/// save off, it asks first about the edits not saved.
pub fn close_when_saved(cx: &mut App) -> bool {
    if ask_before_quitting(cx) {
        return false;
    }
    if save_files(cx) {
        return true;
    }
    wait_then_quit(cx);
    false
}

/// Asks whether to save the edits not saved, with auto save off, before
/// tern quits, and whether it asked. The answer quits once they are
/// saved or discarded.
fn ask_before_quitting(cx: &mut App) -> bool {
    let Some(workspace) = cx.try_global::<Links>().and_then(|Links(w)| w.upgrade()) else {
        return false;
    };
    workspace.update(cx, |workspace, cx| {
        let unsaved = workspace.unsaved_files(cx);
        if unsaved.is_empty() {
            return false;
        }
        workspace.ask_unsaved(unsaved, |_, cx| wait_then_quit(cx), cx);
        true
    })
}

/// Writes the edits waiting, after auto save was turned back on, and lets
/// the ones waiting for the pause wait no more when it was turned off.
pub fn auto_save_changed(cx: &mut App) {
    let Some(workspace) = cx.try_global::<Links>().and_then(|Links(w)| w.upgrade()) else {
        return;
    };
    workspace.update(cx, |workspace, cx| {
        let targets: Vec<SaveTarget> = workspace.file_saves.keys().cloned().collect();
        for target in targets {
            workspace.pump_save(target, cx);
        }
    });
}

/// For a quit that did not ask first, such as logging out: sends the last
/// writes and waits a moment for them, before tern's server stops. With
/// auto save off too, since there is no one to ask and an edit let go
/// without a word is worse than one written.
pub fn finish_file_saves(cx: &mut App) {
    let Some(workspace) = cx.try_global::<Links>().and_then(|Links(w)| w.upgrade()) else {
        return;
    };
    let answers = workspace.update(cx, |workspace, _| workspace.last_writes());
    if answers.is_empty() {
        return;
    }
    let all = async move {
        for answer in answers {
            let _ = answer.await;
        }
    };
    let _ = cx
        .foreground_executor()
        .block_with_timeout(LAST_WRITES_WAIT, all);
}

/// Writes every file's last edits now, and whether all are written.
fn save_files(cx: &mut App) -> bool {
    let Some(workspace) = cx.try_global::<Links>().and_then(|Links(w)| w.upgrade()) else {
        return true;
    };
    workspace.update(cx, |workspace, cx| {
        workspace.flush_files(cx);
        workspace.files_saved()
    })
}

fn wait_then_quit(cx: &mut App) {
    let workspace = cx
        .try_global::<Links>()
        .map(|Links(workspace)| workspace.clone());
    cx.spawn(async move |cx| {
        let deadline = Instant::now() + QUIT_WAIT;
        while Instant::now() < deadline {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            let saved = workspace.as_ref().is_none_or(|workspace| {
                workspace
                    .read_with(cx, |workspace, _| workspace.files_saved())
                    .unwrap_or(true)
            });
            if saved {
                break;
            }
        }
        // With auto save off, edits that could not be saved, such as a file
        // that changed on disk, are not let go without asking again.
        cx.update(|cx| {
            if !ask_before_quitting(cx) {
                cx.quit();
            }
        });
    })
    .detach();
}

/// Waits for the server's `answer` to the write of `revision`, the text
/// marked `written`, of the file at `target`, and reports it.
async fn report_write(
    this: WeakEntity<Workspace>,
    target: SaveTarget,
    revision: u64,
    written: u64,
    answer: WriteAnswer,
    cx: &mut AsyncApp,
) {
    let answer = answer.await;
    let _ = this.update(cx, |this, cx| {
        let result = match answer {
            Ok(result) => result.map(|_| written).map_err(|error| refusal(&error, cx)),
            Err(_) => Err(RpcError::Interrupted.to_string()),
        };
        this.file_written(target, revision, result, cx)
    });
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

    /// The panel for `read`, the file at `path` that the server `from`
    /// read in `cwd`. The user can edit and save it when the server can
    /// write it back, and it opens on the edits still waiting to be written,
    /// as upstream reopens a file on its session's unconfirmed contents.
    /// Markdown shows as the user last chose.
    pub(super) fn read_file_panel(
        &mut self,
        from: &ServerKey,
        cwd: &str,
        path: String,
        line: Option<u32>,
        read: &tern_protocol::project::ReadFileResult,
        cx: &mut Context<Self>,
    ) -> FilePanel {
        // The Files tab and links name a file by its absolute path.
        let relative = path
            .strip_prefix(cwd.trim_end_matches('/'))
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(&read.relative_path);
        let target =
            SaveTarget::of_read(from.origin(), cwd, relative, read.truncated, read.read_only);
        if let Some(target) = &target {
            self.file_read(target, &read.contents, cx);
        }
        let save = target
            .as_ref()
            .and_then(|target| self.file_saves.get(target));
        let contents = save
            .and_then(|save| save.queue.unconfirmed())
            .unwrap_or(&read.contents)
            .to_owned();
        let failure = save.and_then(|save| save.queue.failure().map(str::to_owned));
        let changed_on_disk = save.is_some_and(|save| save.newer.is_some());
        let file = FilePanel::new(path.clone(), line, contents, read.truncated)
            .show_rendered(prefs::get(cx).render_markdown)
            .read_from(file_panel::FileSource {
                server: from.origin().to_owned(),
                cwd: cwd.to_owned(),
            });
        match target {
            Some(target) => {
                let mut file = file.editable(target.clone(), self.file_saver(cx));
                file.set_save_failure(failure);
                file.set_changed_on_disk(changed_on_disk);
                // The same file open in several tabs is one text, so none
                // writes back what another replaced. The panel this one
                // replaces is left out: it closes.
                let into = self.tab_for_file(&path);
                let tabs = self
                    .panel
                    .files
                    .iter_mut()
                    .filter(|(open, _)| into != PanelTab::File((*open).clone()))
                    .map(|(_, open)| open);
                let previews = self
                    .panel
                    .files_tabs
                    .iter_mut()
                    .filter(|tab| into != PanelTab::Files(tab.id))
                    .filter_map(|tab| tab.preview.as_mut());
                for open in tabs.chain(previews) {
                    if open.save_target() == Some(&target) {
                        file.share_editor(open);
                    }
                }
                // A thread that left it open shows what was read now, edits
                // not written yet included.
                for open in self
                    .panels
                    .away_mut()
                    .flat_map(own_panel::ThreadPanel::open_files_mut)
                    .filter(|open| open.save_target() == Some(&target))
                {
                    open.take_editor(&file);
                }
                file
            }
            None => file,
        }
    }

    /// The server read the file at `target` as `contents`. Without edits
    /// waiting, that is the file as tern last saw it. With edits not saved
    /// and auto save off, a file that changed since is kept for the user to
    /// choose: neither side is overwritten without asking.
    fn file_read(&mut self, target: &SaveTarget, contents: &str, cx: &mut Context<Self>) {
        let read = fingerprint(contents);
        let Some(save) = self
            .file_saves
            .get_mut(target)
            .filter(|save| save.queue.pending())
        else {
            self.file_disk.insert(target.clone(), read);
            return;
        };
        let seen = self.file_disk.get(target);
        if !prefs::auto_save(cx) && seen.is_some_and(|seen| *seen != read) {
            save.newer = Some(Newer::Text(contents.to_owned()));
            self.mark_files(target);
        }
    }

    /// The user changed the file at `target` to `text`.
    fn file_edited(&mut self, target: SaveTarget, text: String, cx: &mut Context<Self>) {
        // A file shown again as it is on disk, as after a reload, has no
        // edit to save.
        if !self.file_saves.contains_key(&target)
            && self.file_disk.get(&target) == Some(&fingerprint(&text))
        {
            return;
        }
        // Written back by the server that read it, even after the window
        // moved to another.
        let backend = match self.file_saves.get(&target) {
            Some(save) => save.backend.clone(),
            None => match self.servers.get(&ServerKey(target.server.clone())) {
                Some(server) => server.backend.clone(),
                // The server was removed: there is nowhere to write.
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
                newer: None,
                overwrite: false,
            });
        save.queue.change(text, Instant::now());
        self.pump_save(target, cx);
    }

    /// Writes what is left of the file at `target` without waiting, as its
    /// tab closes, with auto save on. With it off, the edits wait for the
    /// user, who was asked before the last tab of the file closed, and show
    /// again when the file opens.
    pub(super) fn flush_file(&mut self, target: Option<&SaveTarget>, cx: &mut Context<Self>) {
        let Some(target) = target else {
            return;
        };
        if prefs::auto_save(cx) {
            self.save_file(target, cx);
        }
        self.forget_disk(target);
    }

    /// Writes the edits of the file at `target` now, as the user saves it,
    /// with auto save on or off.
    pub(super) fn save_file(&mut self, target: &SaveTarget, cx: &mut Context<Self>) {
        if let Some(save) = self.file_saves.get_mut(target) {
            save.queue.flush();
            self.pump_save(target.clone(), cx);
        }
    }

    /// Lets go of the edits of the file at `target`, as the user chose not
    /// to save them.
    pub(super) fn discard_file(&mut self, target: &SaveTarget, cx: &mut Context<Self>) {
        if let Some(save) = self.file_saves.get_mut(target) {
            save.queue.discard();
            save.newer = None;
            self.mark_files(target);
            self.pump_save(target.clone(), cx);
        }
    }

    /// Saves the file in the tab that shows, as Cmd-S does.
    pub(super) fn save_active_file(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = self.active_file().and_then(FilePanel::save_target).cloned() {
            self.save_file(&target, cx);
        }
    }

    /// Writes the edits over the file in the tab that shows, which changed
    /// on disk since: the user chose to keep the edits.
    pub(super) fn overwrite_file(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.active_file().and_then(FilePanel::save_target).cloned() else {
            return;
        };
        let Some(save) = self.file_saves.get_mut(&target) else {
            return;
        };
        let Some(newer) = save.newer.take() else {
            return;
        };
        match newer {
            // Saved over what the user saw, should it change once more.
            Newer::Text(newer) => {
                self.file_disk.insert(target.clone(), fingerprint(&newer));
            }
            // Nothing to compare with: this one write goes as the user
            // chose, and any later one is checked again.
            Newer::Unknown => save.overwrite = true,
        }
        self.mark_files(&target);
        self.save_file(&target, cx);
    }

    /// Shows the file in the tab that shows as it is on disk now, which
    /// changed since: the user chose to let the edits go.
    pub(super) fn reload_file(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.active_file().and_then(FilePanel::save_target).cloned() else {
            return;
        };
        let Some(save) = self.file_saves.get_mut(&target) else {
            return;
        };
        let Some(newer) = save.newer.take() else {
            return;
        };
        save.queue.discard();
        let path = self
            .active_file()
            .map(|file| file.path().to_string())
            .unwrap_or_default();
        let Newer::Text(newer) = newer else {
            // Read again, it opens cut short and read-only in place of the
            // edits, or says why it cannot be read. What tern last saw
            // stays, so a save from another tab of the file, which still
            // has its editor, is checked again and asks rather than
            // writing over a file it could not compare.
            self.mark_files(&target);
            self.pump_save(target.clone(), cx);
            self.read_for_panel(target.cwd, path, None);
            return;
        };
        self.file_disk.insert(target.clone(), fingerprint(&newer));
        let fresh = FilePanel::new(path, None, newer, false);
        for open in std::iter::once(&mut self.panel)
            .chain(self.panels.away_mut())
            .flat_map(own_panel::ThreadPanel::open_files_mut)
            .filter(|open| open.save_target() == Some(&target))
        {
            open.take_editor(&fresh);
        }
        self.mark_files(&target);
        self.pump_save(target, cx);
    }

    /// Writes what is left of every file without waiting, as the app quits
    /// or leaves a server, with auto save on.
    pub(super) fn flush_files(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<SaveTarget> = self.file_saves.keys().cloned().collect();
        for target in targets {
            self.flush_file(Some(&target), cx);
        }
    }

    /// Whether every write has ended, written or failed, so the app can quit
    /// without losing an edit it could still save.
    fn files_saved(&self) -> bool {
        self.file_saves.values().all(|save| save.queue.settled())
    }

    /// The edits of the file at `target` not saved yet, why the last save
    /// failed, and whether the file changed on disk since.
    #[cfg(test)]
    pub(super) fn save_state(&self, target: &SaveTarget) -> (Option<&str>, Option<&str>, bool) {
        self.file_saves
            .get(target)
            .map_or((None, None, false), |save| {
                (
                    save.queue.unconfirmed(),
                    save.queue.failure(),
                    save.newer.is_some(),
                )
            })
    }

    /// Whether the edits of the file at `target` go through `backend`.
    #[cfg(test)]
    pub(super) fn saves_through(&self, target: &SaveTarget, backend: &Backend) -> bool {
        self.file_saves
            .get(target)
            .is_some_and(|save| save.backend.same_backend(backend))
    }

    /// Whether an edit is on its way to the server, not waiting for the
    /// user to pause.
    #[cfg(test)]
    pub(super) fn writing_files(&self) -> bool {
        self.file_saves.values().any(|save| save.timer.is_none())
    }

    /// Sends what is left of every file not being written now, for a quit
    /// that did not wait for [`quit_when_saved`]: the answers come on the
    /// backend's thread, so they can be awaited as the app stops.
    fn last_writes(&mut self) -> Vec<WriteAnswer> {
        let now = Instant::now();
        let mut answers = Vec::new();
        for (target, save) in &mut self.file_saves {
            save.queue.flush();
            // Asked for by the flush, with auto save on or off.
            if let Next::Write { contents, .. } = save.queue.next(now, true) {
                answers.push(save.backend.call(WRITE_FILE, write_input(target, contents)));
            }
        }
        answers
    }

    /// Whether the save of the file at `target` has ended, written or not.
    pub(super) fn file_settled(&self, target: &SaveTarget) -> bool {
        self.file_saves
            .get(target)
            .is_none_or(|save| save.queue.settled())
    }

    /// Whether the file at `target` has edits not written yet.
    pub(super) fn file_pending(&self, target: Option<&SaveTarget>) -> bool {
        target
            .and_then(|target| self.file_saves.get(target))
            .is_some_and(|save| save.queue.pending())
    }

    /// Sends the edits waiting for the server at `key` through `backend`, its
    /// new connection, as one paired again or added back after removal.
    pub(super) fn rebind_file_saves(&mut self, key: &ServerKey, backend: &Backend) {
        for (target, save) in &mut self.file_saves {
            if target.server == key.origin() {
                save.backend = backend.clone();
            }
        }
    }

    /// Forgets how the file at `target` was on disk, once no tab shows it
    /// and it has no edits on their way.
    fn forget_disk(&mut self, target: &SaveTarget) {
        let shown = self
            .all_panels()
            .flat_map(own_panel::ThreadPanel::open_files)
            .any(|open| open.save_target() == Some(target));
        if !shown && !self.file_saves.contains_key(target) {
            self.file_disk.remove(target);
        }
    }

    /// Shows on every open panel of the file at `target` why its edits
    /// could not be saved, and whether it changed on disk since.
    fn mark_files(&mut self, target: &SaveTarget) {
        let save = self.file_saves.get(target);
        let failure = save.and_then(|save| save.queue.failure().map(str::to_owned));
        let changed = save.is_some_and(|save| save.newer.is_some());
        let open = std::iter::once(&mut self.panel)
            .chain(self.panels.away_mut())
            .flat_map(own_panel::ThreadPanel::open_files_mut)
            .filter(|file| file.save_target() == Some(target));
        for file in open {
            file.set_save_failure(failure.clone());
            file.set_changed_on_disk(changed);
        }
    }

    /// Does what the queue of `target` asks for now.
    fn pump_save(&mut self, target: SaveTarget, cx: &mut Context<Self>) {
        let auto_save = prefs::auto_save(cx);
        let Some(save) = self.file_saves.get_mut(&target) else {
            return;
        };
        match save.queue.next(Instant::now(), auto_save) {
            Next::Idle => {
                if save.queue.settled() && !save.queue.pending() {
                    self.file_saves.remove(&target);
                    self.forget_disk(&target);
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
                let written = fingerprint(&contents);
                // With auto save off, the file is read first, so one that
                // changed on disk since is not overwritten without asking.
                let overwrite = std::mem::take(&mut save.overwrite);
                let seen = self
                    .file_disk
                    .get(&target)
                    .copied()
                    .filter(|_| !auto_save && !overwrite);
                let backend = save.backend.clone();
                let Some(seen) = seen else {
                    let answer = backend.call(WRITE_FILE, write_input(&target, contents));
                    cx.spawn(async move |this, cx| {
                        report_write(this, target, revision, written, answer, cx).await
                    })
                    .detach();
                    cx.notify();
                    return;
                };
                let read: ReadAnswer = backend.call(
                    READ_FILE,
                    ReadFileInput {
                        cwd: target.cwd.clone(),
                        relative_path: target.relative_path.clone(),
                    },
                );
                cx.spawn(async move |this, cx| {
                    let now = read.await.unwrap_or(Err(RpcError::Interrupted));
                    match changed_since(seen, now) {
                        Ok(None) => {}
                        Ok(Some(newer)) => {
                            let _ = this.update(cx, |this, cx| {
                                this.file_changed_on_disk(target, revision, newer, cx)
                            });
                            return;
                        }
                        Err(error) => {
                            let _ = this.update(cx, |this, cx| {
                                this.file_written(target, revision, Err(error.to_string()), cx)
                            });
                            return;
                        }
                    }
                    let answer = backend.call(WRITE_FILE, write_input(&target, contents));
                    report_write(this, target, revision, written, answer, cx).await
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// The save of `revision` of the file at `target` found it changed on
    /// disk to `newer` since tern last saw it: the edits wait for the user
    /// to overwrite it or reload it.
    fn file_changed_on_disk(
        &mut self,
        target: SaveTarget,
        revision: u64,
        newer: Newer,
        cx: &mut Context<Self>,
    ) {
        let Some(save) = self.file_saves.get_mut(&target) else {
            return;
        };
        let name = target.relative_path.rsplit('/').next().unwrap_or_default();
        let why = (conversation_text(cx).changed_on_disk)(name);
        save.queue.finished(revision, Err(why));
        save.newer = Some(newer);
        self.mark_files(&target);
        self.pump_save(target, cx);
    }

    /// The write of `revision` of the file at `target` ended with `result`,
    /// the mark of the text written when it was.
    fn file_written(
        &mut self,
        target: SaveTarget,
        revision: u64,
        result: Result<u64, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(save) = self.file_saves.get_mut(&target) else {
            return;
        };
        if let Ok(written) = &result {
            // What is on disk now is what the user saved, whatever it was
            // before, as when auto save was turned on over a change.
            self.file_disk.insert(target.clone(), *written);
            save.newer = None;
        }
        save.queue.finished(revision, result.map(drop));
        self.mark_files(&target);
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

#[cfg(test)]
mod changed_tests {
    use super::{Newer, ReadFileResult, RpcError, changed_since, fingerprint};

    fn read(contents: &str, truncated: bool) -> Result<ReadFileResult, RpcError> {
        Ok(ReadFileResult {
            relative_path: "a.rs".into(),
            contents: contents.into(),
            truncated,
            read_only: false,
        })
    }

    #[test]
    fn a_save_asks_unless_the_file_on_disk_is_as_tern_left_it() {
        let seen = fingerprint("as left");
        let on_disk = |read| changed_since(seen, read).map_err(|error| error.to_string());
        assert_eq!(on_disk(read("as left", false)), Ok(None));
        assert_eq!(
            on_disk(read("changed", false)),
            Ok(Some(Newer::Text("changed".into())))
        );
        // Grown past what the server reads whole, or turned binary, gone
        // or locked: it cannot be compared, so it is not replaced without
        // asking.
        assert_eq!(on_disk(read("as left", true)), Ok(Some(Newer::Unknown)));
        let refused = RpcError::Failed(serde_json::json!({ "failure": "binary_file" }));
        assert_eq!(on_disk(Err(refused)), Ok(Some(Newer::Unknown)));
        // No answer: the save fails and says why, rather than writing.
        assert_eq!(
            on_disk(Err(RpcError::Interrupted)),
            Err(RpcError::Interrupted.to_string())
        );
    }

    #[test]
    fn a_file_tern_cannot_compare_stays_checked_after_reload_or_overwrite() {
        crate::workspace::test_support::run_in_scratch(concat!(
            module_path!(),
            "::uncompared_in_scratch"
        ));
    }

    #[gpui_kit::test]
    #[ignore = "runs in the subprocess with a scratch home"]
    fn uncompared_in_scratch(cx: &mut gpui_kit::TestAppContext) {
        use crate::workspace::test_support::{FOLDER, SERVER, open_window};
        use tern_backend::Event;
        use tern_connections::servers::ServerKey;
        use tern_conversation::file_save::SaveTarget;
        use tern_protocol::ids::ThreadId;

        let (workspace, cx) = open_window(cx);
        let target = SaveTarget::of_read(SERVER, FOLDER, "one.rs", false, false).unwrap();
        let open = |this: &mut super::Workspace, cx: &mut gpui_kit::Context<super::Workspace>| {
            let path = format!("{FOLDER}/one.rs");
            this.read_for_panel(FOLDER.into(), path.clone(), None);
            let read = Event::FileRead {
                cwd: FOLDER.into(),
                path,
                line: None,
                result: Ok(ReadFileResult {
                    relative_path: "one.rs".into(),
                    contents: "as left".into(),
                    truncated: false,
                    read_only: false,
                }),
            };
            this.receive(&ServerKey(SERVER.into()), read, cx);
        };
        cx.update(|_, cx| {
            crate::prefs::set_auto_save(false, cx);
            workspace.update(cx, |this, cx| {
                this.select(Some(ThreadId("a".into())), cx);
                open(this, cx);
            });
            let save = workspace.update(cx, |this, cx| this.file_saver(cx));
            save(&target, "edited".into(), cx);
        });
        let seen = Some(fingerprint("as left"));
        workspace.update(cx, |this, cx| {
            // Reload lets the edits go but keeps what tern last saw, so a
            // save from another tab of the file asks again.
            this.file_saves.get_mut(&target).unwrap().newer = Some(Newer::Unknown);
            this.reload_file(cx);
            assert!(!this.file_pending(Some(&target)));
            assert_eq!(this.file_disk.get(&target).copied(), seen);
        });
        cx.update(|_, cx| {
            let save = workspace.update(cx, |this, cx| this.file_saver(cx));
            save(&target, "edited again".into(), cx);
        });
        workspace.update(cx, |this, cx| {
            // Overwrite skips the check for its one write only.
            this.file_saves.get_mut(&target).unwrap().newer = Some(Newer::Unknown);
            this.overwrite_file(cx);
            let save = &this.file_saves[&target];
            assert!(save.newer.is_none() && !save.overwrite);
            assert_eq!(this.file_disk.get(&target).copied(), seen);
        });
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Decorations, Modifiers, TestAppContext, px, size};
    use tern_connections::{local_server, saved};

    use super::{Backend, FileSave, Links, SaveQueue, SaveTarget, Workspace};
    use crate::prefs;

    #[test]
    fn close_button_waits_for_pending_file_edits() {
        crate::workspace::test_support::run_in_scratch(concat!(
            module_path!(),
            "::close_in_scratch"
        ));
    }

    #[gpui_kit::test]
    #[ignore = "runs in the subprocess with a scratch home"]
    fn close_in_scratch(cx: &mut TestAppContext) {
        let scratch = std::path::PathBuf::from(std::env::var_os("TERN_TEST_CLAUDE_FILES").unwrap());
        assert_eq!(std::env::var_os("HOME").unwrap(), scratch.join("home"));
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
        let mut workspace = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Workspace::new(saved::Saved::default(), window, cx));
            cx.set_global(Links(view.downgrade()));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        let workspace = workspace.unwrap();
        cx.simulate_resize(size(px(1100.), px(720.)));
        let window = cx.windows()[0];
        cx.simulate_window_decorations_change(window, Decorations::Server);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(window.try_find("close").is_none());
        });
        cx.simulate_window_decorations_change(
            window,
            Decorations::Client {
                tiling: Default::default(),
            },
        );
        let close = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.find("close").bounds().center()
        });

        // Hold the backend's reply so closing must leave the window open.
        let (backend, _requests) = Backend::record_dispatches();
        let target = SaveTarget::of_read("fake", "/project", "file.txt", false, false).unwrap();
        workspace.update(cx, |workspace, cx| {
            workspace.file_saves.insert(
                target.clone(),
                FileSave {
                    queue: SaveQueue::default(),
                    backend,
                    timer: None,
                    newer: None,
                    overwrite: false,
                },
            );
            workspace.file_edited(target.clone(), "last edit".into(), cx);
            assert!(workspace.file_saves[&target].timer.is_some());
        });
        cx.simulate_click(close, Modifiers::default());
        assert!(cx.windows().contains(&window));
        workspace.update(cx, |workspace, _| {
            let save = &workspace.file_saves[&target];
            assert!(save.timer.is_none());
            assert_eq!(save.queue.unconfirmed(), Some("last edit"));
            assert!(!workspace.files_saved());
        });
    }
}
