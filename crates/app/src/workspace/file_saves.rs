//! Saving the files the user edits in the file panel: one
//! [`SaveQueue`] per file, kept by the workspace so a tab that closes
//! still finishes its last write, as upstream's `fileSaveSessions` keeps a
//! session open until its flush settles. Each write goes to the server
//! that read the file.

use std::rc::Rc;
use std::time::{Duration, Instant};

use tern_backend::Backend;
use tern_conversation::file_save::{Next, SaveQueue, SaveTarget};
use tern_conversation_view::file_panel::Saver;
use tern_core::RpcError;
use tern_core::panel::PanelTab;
use tern_protocol::project::{WRITE_FILE, WriteFileInput, WriteFileResult};

use super::*;

/// One file's queue, with the server its writes go to and the timer that
/// waits for the user to pause.
pub(super) struct FileSave {
    queue: SaveQueue,
    backend: Backend,
    timer: Option<Task<()>>,
}

/// The server's answer to one write.
type WriteAnswer = tokio::sync::oneshot::Receiver<Result<WriteFileResult, RpcError>>;

/// How long quitting waits for the last writes before it goes anyway.
const QUIT_WAIT: Duration = Duration::from_secs(3);

/// How long a quit sent by macOS, which did not wait, still waits for them.
const LAST_WRITES_WAIT: Duration = Duration::from_secs(1);

fn write_input(target: &SaveTarget, contents: String) -> WriteFileInput {
    WriteFileInput {
        cwd: target.cwd.clone(),
        relative_path: target.relative_path.clone(),
        contents,
    }
}

/// Quits once every file the user edited is written, or after
/// [`QUIT_WAIT`] when the server does not answer, so a quit right after
/// typing keeps the edit.
pub fn quit_when_saved(cx: &mut App) {
    if !save_files(cx) {
        wait_then_quit(cx);
    } else {
        cx.quit();
    }
}

/// Whether the main window may close now. Closing it quits the app, so
/// with edits still on their way it waits for them, then quits.
pub fn close_when_saved(cx: &mut App) -> bool {
    if save_files(cx) {
        return true;
    }
    wait_then_quit(cx);
    false
}

/// For a quit that did not ask first, such as logging out: sends the last
/// writes and waits a moment for them, before tern's server stops.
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
        cx.update(|cx| cx.quit());
    })
    .detach();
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
        let save = target
            .as_ref()
            .and_then(|target| self.file_saves.get(target));
        let contents = save
            .and_then(|save| save.queue.unconfirmed())
            .unwrap_or(&read.contents)
            .to_owned();
        let failure = save.and_then(|save| save.queue.failure().map(str::to_owned));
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

    /// The user changed the file at `target` to `text`.
    fn file_edited(&mut self, target: SaveTarget, text: String, cx: &mut Context<Self>) {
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

    /// Writes what is left of every file without waiting, as the app quits
    /// or leaves a server.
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
            if let Next::Write { contents, .. } = save.queue.next(now, true) {
                answers.push(save.backend.call(WRITE_FILE, write_input(target, contents)));
            }
        }
        answers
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
        match save.queue.next(Instant::now(), true) {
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
                let answer: WriteAnswer = save
                    .backend
                    .call(WRITE_FILE, write_input(&target, contents));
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
        let open = std::iter::once(&mut self.panel)
            .chain(self.panels.away_mut())
            .flat_map(own_panel::ThreadPanel::open_files_mut)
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
