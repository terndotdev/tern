//! Saving the files the user edits in the file panel. Which edits wait, go
//! or ask the user first is [`tern_conversation::file_saves`]'s, kept by the
//! workspace so a tab that closes still finishes its last write, as
//! upstream's `fileSaveSessions` keeps a session open until its flush
//! settles. This sends its reads and writes to the server that read the
//! file, runs its timers and tells the open panels.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use std::rc::Rc;
use std::time::{Duration, Instant};

use tern_backend::Backend;
use tern_conversation::file_save::SaveTarget;
use tern_conversation::file_saves::{Newer, Step, Write, changed_since};
use tern_conversation_view::file_panel::{Saver, save_refusal};
use tern_core::RpcError;
use tern_core::panel::PanelTab;
use tern_protocol::project::{
    READ_FILE, ReadFileInput, ReadFileResult, WRITE_FILE, WriteFileInput, WriteFileResult,
};

use super::stage::PanelViews;
use super::*;
use crate::state::Slot;

/// What writes one file: the server its writes go to and the timer that
/// waits for the user to pause.
pub(super) struct Writer {
    backend: Backend,
    timer: Option<Task<()>>,
    /// Dropped as the write on its way ends, which tells who waits for it.
    waiting: Vec<tokio::sync::oneshot::Sender<()>>,
}

impl Writer {
    fn new(backend: Backend) -> Self {
        Self {
            backend,
            timer: None,
            waiting: Vec::new(),
        }
    }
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

/// How tern ends once the files are saved: for good, or to open again.
type Leave = fn(&mut App);

fn quit(cx: &mut App) {
    cx.quit();
}

/// Quits once every file the user edited is written, or after
/// [`QUIT_WAIT`] when the server does not answer, so a quit right after
/// typing keeps the edit. With auto save off, it asks first about the
/// edits not saved.
pub fn quit_when_saved(cx: &mut App) {
    leave_when_saved(quit, cx);
}

/// A failed or timed-out autosave counts as settled for ordinary quit,
/// but an update must leave the app open so the person can recover it.
pub fn update_when_saved(cx: &mut App) {
    leave_when_saved(finish_update, cx);
}

fn finish_update(cx: &mut App) {
    let saved = cx
        .try_global::<Links>()
        .and_then(|Links(w)| w.upgrade())
        .is_some_and(|workspace| {
            let saves = &workspace.read(cx).file_saves;
            saves.all_settled() && saves.unsaved().is_empty()
        });
    tern_updater_view::updater::after_save(saved, cx);
}

/// [`quit_when_saved`], and opens tern again.
pub fn restart_when_saved(cx: &mut App) {
    leave_when_saved(App::restart, cx);
}

fn leave_when_saved(leave: Leave, cx: &mut App) {
    if ask_before_leaving(leave, cx) {
        return;
    }
    if !save_files(cx) {
        wait_then_leave(leave, cx);
    } else {
        leave(cx);
    }
}

/// Whether the main window may close now. Closing it quits the app, so
/// with edits still on their way it waits for them, then quits. With auto
/// save off, it asks first about the edits not saved.
pub fn close_when_saved(cx: &mut App) -> bool {
    if ask_before_leaving(quit, cx) {
        return false;
    }
    if save_files(cx) {
        return true;
    }
    wait_then_leave(quit, cx);
    false
}

/// Asks whether to save the edits not saved, with auto save off, before
/// tern ends, and whether it asked. The answer calls `leave` once they are
/// saved or discarded.
fn ask_before_leaving(leave: Leave, cx: &mut App) -> bool {
    let Some(workspace) = cx.try_global::<Links>().and_then(|Links(w)| w.upgrade()) else {
        return false;
    };
    workspace.update(cx, |workspace, cx| {
        let unsaved = workspace.unsaved_files(cx);
        if unsaved.is_empty() {
            return false;
        }
        workspace.ask_unsaved(unsaved, move |_, cx| wait_then_leave(leave, cx), cx);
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
        for target in workspace.file_saves.targets() {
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
        workspace.file_saves.all_settled()
    })
}

fn wait_then_leave(leave: Leave, cx: &mut App) {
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
                    .read_with(cx, |workspace, _| workspace.file_saves.all_settled())
                    .unwrap_or(true)
            });
            if saved {
                break;
            }
        }
        // With auto save off, edits that could not be saved, such as a file
        // that changed on disk, are not let go without asking again.
        cx.update(|cx| {
            if !ask_before_leaving(leave, cx) {
                leave(cx);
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
            Ok(result) => result
                .map(|_| written)
                .map_err(|error| save_refusal(&error, cx)),
            Err(_) => Err(RpcError::Interrupted.to_string()),
        };
        this.file_written(target, revision, result, cx)
    });
}

impl Workspace {
    /// What the file panel calls with each edit of a file it can save.
    pub(super) fn file_saver(&self, cx: &mut Context<Self>) -> Saver {
        let this = cx.weak_entity();
        Rc::new(move |target: &SaveTarget, text: String, cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.file_edited(target.clone(), text, cx));
        })
    }

    /// The view of `read`, the file at `path` that the server `from` read in `cwd`, for
    /// the panel at `slot`. The user can edit and save it when the server can
    /// write it back, and it opens on the edits still waiting to be written,
    /// as upstream reopens a file on its session's unconfirmed contents.
    /// Markdown shows as the user last chose.
    pub(super) fn read_file_panel(
        &mut self,
        slot: Slot,
        from: &ServerKey,
        (cwd, path, line, read): (&str, String, Option<u32>, &ReadFileResult),
        cx: &mut Context<Self>,
    ) -> FilePanel {
        let source = file_panel::FileSource {
            server: from.origin().to_owned(),
            cwd: cwd.to_owned(),
        };
        let target = file_refresh::save_target(&source, &path, read);
        if let Some(target) = &target
            && self
                .file_saves
                .read(target, &read.contents, prefs::auto_save(cx))
        {
            self.mark_files(target);
        }
        let save = target
            .as_ref()
            .map(|target| self.file_saves.standing(target))
            .unwrap_or_default();
        let contents = save.unconfirmed.unwrap_or(&read.contents).to_owned();
        let failure = save.failure.map(str::to_owned);
        let changed_on_disk = save.changed_on_disk;
        let file = FilePanel::new(path.clone(), line, contents, read.truncated)
            .show_rendered(prefs::get(cx).render_markdown)
            .read_from(file_panel::Origin::Server(source));
        match target {
            Some(target) => {
                let mut file = file.editable(target.clone(), self.file_saver(cx));
                file.set_save_failure(failure);
                file.set_changed_on_disk(changed_on_disk);
                // The same file open in several tabs is one text, so none
                // writes back what another replaced. The panel this one
                // replaces is left out: it closes.
                let into = self.tab_for_file(slot, &path);
                let views = self.stage.panels.views_mut(slot);
                let tabs = views
                    .files
                    .iter_mut()
                    .filter(|(open, _)| into != PanelTab::File((*open).clone()))
                    .map(|(_, open)| open);
                let previews = views
                    .files_tabs
                    .iter_mut()
                    .filter(|tab| into != PanelTab::Files(tab.id))
                    .filter_map(|tab| tab.preview.as_mut());
                for open in tabs.chain(previews) {
                    if open.save_target() == Some(&target) {
                        file.share_editor(open);
                    }
                }
                // Another thread that has it open shows what was read now, edits
                // not written yet included.
                let others = self.stage.panels.others_mut(slot);
                for open in others
                    .flat_map(PanelViews::open_files_mut)
                    .filter(|open| open.save_target() == Some(&target))
                {
                    open.take_editor(&file);
                }
                file
            }
            None => file,
        }
    }

    /// The user changed the file at `target` to `text`. It is written back
    /// by the server that read it, even after the window moved to another.
    fn file_edited(&mut self, target: SaveTarget, text: String, cx: &mut Context<Self>) {
        let (servers, runs) = (self.state.servers(), &self.runs);
        let edited = self.file_saves.edited(&target, text, Instant::now(), || {
            // Without the server, removed since, there is nowhere to write.
            let server = servers.get(&ServerKey(target.server.clone()))?;
            Some(Writer::new(runs.of(server)?.backend.clone()))
        });
        if edited {
            self.pump_save(target, cx);
        }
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
        if self.file_saves.flush(target) {
            self.pump_save(target.clone(), cx);
        }
    }

    /// Lets go of the edits of the file at `target`, as the user chose not
    /// to save them.
    pub(super) fn discard_file(&mut self, target: &SaveTarget, cx: &mut Context<Self>) {
        if self.file_saves.discard(target) {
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
        if self.file_saves.overwrite(&target) {
            // Marked after the save lets go of why the last one stopped, or
            // that would show as a failure until the server answers.
            self.save_file(&target, cx);
            self.mark_files(&target);
        }
    }

    /// Shows the file in the tab that shows as it is on disk now, which
    /// changed since: the user chose to let the edits go.
    pub(super) fn reload_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.active_file().and_then(FilePanel::save_target).cloned() else {
            return;
        };
        let Some(newer) = self.file_saves.reload(&target) else {
            return;
        };
        let Newer::Text(newer) = newer else {
            // Read again, it opens cut short and read-only in place of the
            // edits, or says why it cannot be read.
            let path = self
                .active_file()
                .map(|file| file.path().to_string())
                .unwrap_or_default();
            self.mark_files(&target);
            self.pump_save(target.clone(), cx);
            self.read_for_panel(target.cwd, path, None);
            return;
        };
        let save = Some((target.clone(), self.file_saver(cx)));
        for open in self
            .all_open_files_mut()
            .filter(|open| open.save_target() == Some(&target))
        {
            open.show_text(newer.clone(), false, save.clone(), window, cx);
        }
        self.mark_files(&target);
        self.pump_save(target, cx);
    }

    /// Writes what is left of every file without waiting, as the app quits
    /// or leaves a server, with auto save on.
    pub(super) fn flush_files(&mut self, cx: &mut Context<Self>) {
        for target in self.file_saves.targets() {
            self.flush_file(Some(&target), cx);
        }
    }

    /// Whether the edits of the file at `target` go through `backend`.
    #[cfg(test)]
    pub(super) fn saves_through(&mut self, target: &SaveTarget, backend: &Backend) -> bool {
        self.file_saves
            .writer_mut(target)
            .is_some_and(|writer| writer.backend.same_backend(backend))
    }

    /// Whether an edit is on its way to the server, not waiting for the
    /// user to pause.
    #[cfg(test)]
    pub(super) fn writing_files(&mut self) -> bool {
        self.file_saves
            .writers_mut()
            .any(|(_, writer)| writer.timer.is_none())
    }

    /// Sends what is left of every file not being written now, for a quit
    /// that did not wait for [`quit_when_saved`]: the answers come on the
    /// backend's thread, so they can be awaited as the app stops.
    fn last_writes(&mut self) -> Vec<WriteAnswer> {
        self.file_saves
            .last_writes(Instant::now())
            .map(|(target, contents, writer)| {
                let input = write_input(target, contents);
                writer.backend.call(WRITE_FILE, input)
            })
            .collect()
    }

    /// Whether the file at `target` has edits not written yet.
    pub(super) fn file_pending(&self, target: Option<&SaveTarget>) -> bool {
        target.is_some_and(|target| self.file_saves.pending(target))
    }

    /// Sends the edits waiting for the server at `key` through `backend`, its
    /// new connection, as one paired again or added back after removal.
    pub(super) fn rebind_file_saves(&mut self, key: &ServerKey, backend: &Backend) {
        for (target, writer) in self.file_saves.writers_mut() {
            if target.server == key.origin() {
                writer.backend = backend.clone();
            }
        }
    }

    /// Forgets how the file at `target` was on disk, once no tab shows it
    /// and it has no edits on their way.
    pub(super) fn forget_disk(&mut self, target: &SaveTarget) {
        let shown = self
            .all_open_files()
            .any(|open| open.save_target() == Some(target));
        if !shown {
            self.file_saves.forget(target);
        }
    }

    /// Shows on every open panel of the file at `target` why its edits
    /// could not be saved, and whether it changed on disk since.
    pub(super) fn mark_files(&mut self, target: &SaveTarget) {
        let save = self.file_saves.standing(target);
        // Not `all_open_files_mut`: the edits are borrowed too.
        let views = self.stage.panels.all_mut(self.state.panel().slot());
        let open = views
            .flat_map(PanelViews::open_files_mut)
            .filter(|file| file.save_target() == Some(target));
        for file in open {
            file.set_save_failure(save.failure.map(str::to_owned));
            file.set_changed_on_disk(save.changed_on_disk);
        }
    }

    /// Does what the save of the file at `target` asks for now.
    pub(super) fn pump_save(&mut self, target: SaveTarget, cx: &mut Context<Self>) {
        let auto_save = prefs::auto_save(cx);
        match self.file_saves.next(&target, Instant::now(), auto_save) {
            None => return,
            Some(Step::Idle) => {}
            Some(Step::Done) => self.forget_disk(&target),
            Some(Step::Wait(delay)) => {
                let timer = cx.background_executor().timer(delay);
                let waiting = target.clone();
                let task = cx.spawn(async move |this, cx| {
                    timer.await;
                    let _ = this.update(cx, |this, cx| this.pump_save(waiting, cx));
                });
                if let Some(writer) = self.file_saves.writer_mut(&target) {
                    writer.timer = Some(task);
                }
            }
            Some(Step::Write(write)) => self.write_file(target, write, cx),
        }
        cx.notify();
    }

    /// Sends `write` for the file at `target`, once the file on disk is
    /// still as tern last saw it when the write asks for that.
    fn write_file(&mut self, target: SaveTarget, write: Write, cx: &mut Context<Self>) {
        let Some(writer) = self.file_saves.writer_mut(&target) else {
            return;
        };
        writer.timer = None;
        let backend = writer.backend.clone();
        let Write {
            revision,
            contents,
            mark,
            seen,
        } = write;
        let Some(seen) = seen else {
            let answer = backend.call(WRITE_FILE, write_input(&target, contents));
            cx.spawn(async move |this, cx| {
                report_write(this, target, revision, mark, answer, cx).await
            })
            .detach();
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
            report_write(this, target, revision, mark, answer, cx).await
        })
        .detach();
    }

    /// What ends as the write of the file at `target` that is on its way
    /// does, or `None` with none.
    pub(super) fn write_on_its_way(
        &mut self,
        target: &SaveTarget,
    ) -> Option<tokio::sync::oneshot::Receiver<()>> {
        if !self.file_saves.writing(target) {
            return None;
        }
        let (ends, ended) = tokio::sync::oneshot::channel();
        self.file_saves.writer_mut(target)?.waiting.push(ends);
        Some(ended)
    }

    /// Tells who waits for the write of the file at `target` that it ended.
    fn write_ended(&mut self, target: &SaveTarget) {
        if let Some(writer) = self.file_saves.writer_mut(target) {
            writer.waiting.clear();
        }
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
        let why = (conversation_text(cx).changed_on_disk)(target.file_name());
        if self.file_saves.changed(&target, revision, newer, why) {
            self.write_ended(&target);
            self.mark_files(&target);
            self.pump_save(target, cx);
        }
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
        let written = result.is_ok();
        if self.file_saves.written(&target, revision, result) {
            self.write_ended(&target);
            self.mark_files(&target);
            if written {
                // It is there as it shows, so a refresh that could not read
                // it says nothing more.
                self.all_open_files_mut()
                    .filter(|open| open.save_target() == Some(&target))
                    .for_each(FilePanel::forget_refresh_failure);
            }
            self.pump_save(target, cx);
        }
    }

    /// Asks where to save a copy of the file in the tab that shows, in
    /// Downloads first, and writes it there.
    pub(super) fn save_file_copy(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.active_file() else {
            return;
        };
        let (name, text) = (file.name().to_string(), file.text(cx));
        let home = tern_core::dirs::home().unwrap_or_default();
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
                    this.fail(message, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod edit_tests;

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Decorations, Modifiers, TestAppContext, px, size};
    use tern_connections::{local_server, saved};

    use super::{Backend, Instant, Links, SaveTarget, Workspace, Writer};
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
            let writer = Writer::new(backend);
            let now = Instant::now();
            assert!(
                workspace
                    .file_saves
                    .edited(&target, "last edit".into(), now, || Some(writer))
            );
            workspace.pump_save(target.clone(), cx);
            assert!(!workspace.writing_files());
        });
        cx.simulate_click(close, Modifiers::default());
        assert!(cx.windows().contains(&window));
        workspace.update(cx, |workspace, _| {
            assert!(workspace.writing_files());
            let save = workspace.file_saves.standing(&target);
            assert_eq!(save.unconfirmed, Some("last edit"));
            assert!(!workspace.file_saves.all_settled());
        });
    }
}
