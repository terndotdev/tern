//! Saving the files the user edits in the file panel. Which edits wait, go
//! or ask the user first, the state knows, which keeps them so a tab that
//! closes still finishes its last write, as upstream's `fileSaveSessions`
//! keeps a session open until its flush settles. This sends the reads and
//! writes it asks for, tells the open panels and has tern end once the
//! edits are written.

use std::rc::Rc;
use std::time::{Duration, Instant};

use tern_backend::Backend;
use tern_conversation::file_save::SaveTarget;
use tern_conversation::file_saves::{Asked, Newer, Refreshed, changed_since};
use tern_conversation_view::file_panel::{Saver, save_refusal};
use tern_core::RpcError;
use tern_protocol::project::{
    READ_FILE, ReadFileInput, ReadFileResult, WRITE_FILE, WriteFileInput, WriteFileResult,
};
use tern_ui::number_setting;

use super::*;
use crate::state::{
    Leave, LeaveChange, LeaveEffect, OpenFile, QUIT_WAIT, Reply, SaveChange, SaveEffect, Slot,
    WriteRequest, Wrote,
};

/// How long a quit sent by macOS, which did not wait, still waits for them.
const LAST_WRITES_WAIT: Duration = Duration::from_secs(1);

/// How often the window looks whether the numbers entered in the settings are saved, as tern
/// is to end.
const LOOK_AGAIN: Duration = Duration::from_millis(50);

fn write_input(target: &SaveTarget, contents: String) -> WriteFileInput {
    WriteFileInput {
        cwd: target.cwd.clone(),
        relative_path: target.relative_path.clone(),
        contents,
    }
}

/// Ends tern for `why`. `saved` says whether everything is, which an update asks for: it
/// leaves the app open so the person can recover the edits.
fn end(why: Leave, saved: bool, cx: &mut App) {
    match why {
        Leave::Quit => cx.quit(),
        Leave::Restart => cx.restart(),
        Leave::Update => tern_updater_view::updater::after_save(saved, cx),
    }
}

/// The same where there is no window, and so no file that the user edits.
pub fn leave_without_window(why: Leave, cx: &mut App) {
    end(why, false, cx);
}

/// For a quit that did not ask first, such as logging out: sends the last
/// writes and waits a moment for them, before tern's server stops. With
/// auto save off too, since there is no one to ask and an edit let go
/// without a word is worse than one written.
pub fn finish_file_saves(workspace: Option<Entity<Workspace>>, cx: &mut App) {
    number_setting::save_all(cx);
    let Some(workspace) = workspace else {
        return;
    };
    let answers = workspace.update(cx, |workspace, cx| workspace.last_writes(cx));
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

impl Workspace {
    /// Has tern end once every file the user edited is written, or after [`QUIT_WAIT`] when the
    /// server does not answer, so a quit right after typing keeps the edit. With auto save
    /// off, it asks first about the edits not saved.
    pub(super) fn leave(&mut self, why: Leave, cx: &mut Context<Self>) {
        let numbers_saved = self.save_numbers(cx);
        self.change_leaving(LeaveChange::Asked { why, numbers_saved }, cx);
    }

    /// Whether the main window may close now. Closing it quits the app, so
    /// with edits still on their way it waits for them, then quits. With auto
    /// save off, it asks first about the edits not saved.
    pub fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        let numbers_saved = self.save_numbers(cx);
        let reply = self.change_leaving(LeaveChange::Closing { numbers_saved }, cx);
        matches!(reply, Some(Reply::Closes(true)))
    }

    /// Saves what was entered in the settings, unless the user is asked about a file first, and
    /// says whether it is saved.
    fn save_numbers(&self, cx: &mut Context<Self>) -> bool {
        match self.state.unsaved().is_empty() {
            true => number_setting::save_all(cx),
            false => number_setting::all_saved(cx),
        }
    }

    fn change_leaving(&mut self, change: LeaveChange, cx: &mut Context<Self>) -> Option<Reply> {
        let reply = self.take_for_reply(Input::Leave(change), cx);
        if !number_setting::all_saved(cx) {
            let until = Instant::now() + QUIT_WAIT;
            cx.spawn(async move |this, cx| {
                while !cx.update(|cx| number_setting::all_saved(cx)) {
                    if Instant::now() >= until {
                        return; // tern waits no longer for them either.
                    }
                    cx.background_executor().timer(LOOK_AGAIN).await;
                }
                let _ = this.update(cx, |this, cx| {
                    this.take(Input::Leave(LeaveChange::NumbersSaved), cx);
                });
            })
            .detach();
        }
        reply
    }

    pub(super) fn follow_leaving(&mut self, effect: LeaveEffect, cx: &mut Context<Self>) {
        match effect {
            LeaveEffect::AskUnsaved(targets, why) => {
                let goes_on = move |this: &mut Self, cx: &mut Context<Self>| {
                    let numbers_saved = number_setting::all_saved(cx);
                    this.change_leaving(LeaveChange::Answered { why, numbers_saved }, cx);
                };
                self.ask_unsaved(targets, goes_on, cx);
            }
            LeaveEffect::Leave(why) => {
                let saves = self.state.file_saves();
                let saved = saves.all_settled() && saves.unsaved().is_empty();
                // The app says that it ends before it does, which the window hears.
                cx.defer(move |cx| end(why, saved, cx));
            }
        }
    }
}

/// Has the server write `contents` to the file at `target`, which it goes on with though the
/// user removes it from tern meanwhile.
fn write_now(
    backend: &Backend,
    target: &SaveTarget,
    contents: String,
) -> impl Future<Output = Result<WriteFileResult, RpcError>> + use<> {
    backend.call_to_end(WRITE_FILE, write_input(target, contents))
}

/// Writes `contents` to the file at `target`. Where tern last saw it as `seen`, it is read
/// first, and what it is now comes back instead if it changed since.
///
/// The first request goes out as this is called and not once the future runs: the
/// connection can end with the update that asks, as when its server is removed.
fn write(
    backend: Backend,
    target: SaveTarget,
    contents: String,
    seen: Option<u64>,
) -> impl Future<Output = Result<Option<Newer>, NotWritten>> {
    enum First<R, W> {
        Read {
            seen: u64,
            contents: String,
            answer: R,
        },
        Write(W),
    }
    let first = match seen {
        Some(seen) => First::Read {
            seen,
            contents,
            answer: backend.call_to_end::<_, ReadFileResult>(
                READ_FILE,
                ReadFileInput {
                    cwd: target.cwd.clone(),
                    relative_path: target.relative_path.clone(),
                },
            ),
        },
        None => First::Write(write_now(&backend, &target, contents)),
    };
    async move {
        let answer = match first {
            First::Write(answer) => answer,
            First::Read {
                seen,
                contents,
                answer,
            } => {
                let newer = changed_since(seen, answer.await).map_err(NotWritten::Unread)?;
                if newer.is_some() {
                    return Ok(newer);
                }
                write_now(&backend, &target, contents)
            }
        };
        answer.await.map(|_| None).map_err(NotWritten::Refused)
    }
}

/// Why a file was not written.
enum NotWritten {
    /// The read before the write got no answer.
    Unread(RpcError),
    Refused(RpcError),
}

impl Workspace {
    /// What the file panel calls with each edit of a file it can save.
    pub(super) fn file_saver(&self, cx: &mut Context<Self>) -> Saver {
        #[expect(
            clippy::disallowed_methods,
            reason = "the user types outside the update of the window"
        )]
        let this = cx.weak_entity();
        Rc::new(move |target: &SaveTarget, text: String, cx: &mut App| {
            let edited = SaveChange::Edited(target.clone(), text);
            let _ = this.update(cx, |this, cx| this.change_saves(edited, cx));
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
        if let Some(target) = &target {
            let read = SaveChange::Read(target.clone(), read.contents.clone());
            self.change_saves(read, cx);
        }
        let save = target
            .as_ref()
            .map(|target| self.state.file_saves().standing(target))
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
                let panel = self.state.panel_at(slot);
                let replaced = panel.and_then(|panel| {
                    let into = panel.tab_for_file(&path);
                    panel.file(&into).map(OpenFile::id)
                });
                let views = self.stage.panels.views_mut(slot);
                for (id, open) in &mut views.files {
                    if Some(*id) != replaced && open.save_target() == Some(&target) {
                        file.share_editor(open);
                    }
                }
                // Another thread that has it open shows what was read now, edits
                // not written yet included.
                let others = self.stage.panels.others_mut(slot);
                for open in others
                    .flat_map(|views| views.files.values_mut())
                    .filter(|open| open.save_target() == Some(&target))
                {
                    open.take_editor(&file);
                }
                file
            }
            None => file,
        }
    }

    pub(super) fn change_saves(&mut self, change: SaveChange, cx: &mut Context<Self>) {
        self.take(Input::Saves(change), cx);
    }

    /// What a refresh that asked for the file at `target` at `asked` does with `read`.
    pub(super) fn refreshed(
        &mut self,
        target: &SaveTarget,
        asked: Asked,
        read: &ReadFileResult,
        cx: &mut Context<Self>,
    ) -> Refreshed {
        let refreshed = SaveChange::Refreshed {
            target: target.clone(),
            asked,
            read: Box::new(read.clone()),
        };
        match self.take_for_reply(Input::Saves(refreshed), cx) {
            Some(Reply::Refreshed(refreshed)) => refreshed,
            // The state always says. What shows would stay as it is without.
            _ => Refreshed::KeepEdits,
        }
    }

    /// Saves the file in the tab that shows, as Cmd-S does.
    pub(super) fn save_active_file(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = self.active_file().and_then(FilePanel::save_target).cloned() {
            self.change_saves(SaveChange::Save(target), cx);
        }
    }

    /// Writes the edits over the file in the tab that shows, which changed
    /// on disk since: the user chose to keep the edits.
    pub(super) fn overwrite_file(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = self.active_file().and_then(FilePanel::save_target).cloned() {
            self.change_saves(SaveChange::Overwrite(target), cx);
        }
    }

    /// Shows the file in the tab that shows as it is on disk now, which
    /// changed since: the user chose to let the edits go.
    pub(super) fn reload_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.active_file().and_then(FilePanel::save_target).cloned() else {
            return;
        };
        let reload = SaveChange::Reload(target.clone());
        let Some(Reply::Reloaded(newer)) = self.take_for_reply(Input::Saves(reload), cx) else {
            return;
        };
        let Newer::Text(newer) = newer else {
            // Read again, it opens cut short and read-only in place of the
            // edits, or says why it cannot be read.
            let path = self
                .active_file()
                .map(|file| file.path().to_string())
                .unwrap_or_default();
            self.read_for_panel(target.cwd, path, None, cx);
            return;
        };
        let save = Some((target.clone(), self.file_saver(cx)));
        for open in self
            .all_open_files_mut()
            .filter(|open| open.save_target() == Some(&target))
        {
            open.show_text(newer.clone(), false, save.clone(), window, cx);
        }
    }

    /// Sends what is left of every file not being written now, for a quit
    /// that did not wait for [`quit_when_saved`]: the answers come on the
    /// backend's thread, so they can be awaited as the app stops.
    fn last_writes(
        &mut self,
        cx: &App,
    ) -> Vec<impl Future<Output = Result<WriteFileResult, RpcError>> + use<>> {
        let writes = self.state.last_writes(cx.background_executor().now());
        let answers = writes.into_iter().filter_map(|(server, target, contents)| {
            let backend = self.runs.writes_by(server)?;
            Some(write_now(backend, &target, contents))
        });
        answers.collect()
    }

    /// Shows on every open panel of the file at `target` why its edits
    /// could not be saved, and whether it changed on disk since.
    pub(super) fn mark_files(&mut self, target: &SaveTarget) {
        let save = self.state.file_saves().standing(target);
        // Not `all_open_files_mut`: the edits are borrowed too.
        let views = self.stage.panels.all_mut(self.state.panel().slot());
        let open = views
            .flat_map(|views| views.files.values_mut())
            .filter(|file| file.save_target() == Some(target));
        for file in open {
            file.set_save_failure(save.failure.map(str::to_owned));
            file.set_changed_on_disk(save.changed_on_disk);
        }
    }

    /// Writes a file as the state asks, and tells it how that went.
    pub(super) fn write_file(&self, request: WriteRequest, cx: &mut Context<Self>) {
        let WriteRequest {
            server,
            target,
            contents,
            seen,
            ticket,
        } = request;
        let backend = self.runs.writes_by(server).cloned();
        let written = backend.map(|backend| write(backend, target.clone(), contents, seen));
        let door = self.door.clone();
        cx.spawn(async move |this, cx| {
            let result = match written {
                Some(written) => written.await,
                // Its server is gone.
                None => Err(NotWritten::Refused(RpcError::Interrupted)),
            };
            door.enter(&this, cx, |this, cx| {
                let answer = match result {
                    Ok(None) => Ok(Wrote::Written),
                    Ok(Some(newer)) => Ok(Wrote::Changed {
                        newer,
                        why: (conversation_text(cx).changed_on_disk)(target.file_name()),
                    }),
                    Err(NotWritten::Unread(error)) => Err(error.to_string()),
                    Err(NotWritten::Refused(error)) => Err(save_refusal(&error, cx)),
                };
                let answered = SaveChange::Answered(target, ticket.answer(answer));
                this.change_saves(answered, cx);
            })
            .await;
        })
        .detach();
    }

    /// Has the panels and who waits for a file follow as it is saved or not.
    pub(super) fn follow_save(&mut self, effect: SaveEffect) {
        match effect {
            SaveEffect::Marked(target) => self.mark_files(&target),
            SaveEffect::Ended { target, written } => {
                self.stage.panels.write_ended(&target);
                self.mark_files(&target);
                if written {
                    // It is there as it shows, so a refresh that could not read
                    // it says nothing more.
                    self.all_open_files_mut()
                        .filter(|open| open.save_target() == Some(&target))
                        .for_each(FilePanel::forget_refresh_failure);
                }
            }
        }
    }

    /// What ends as the write of the file at `target` that is on its way
    /// does, or `None` with none.
    pub(super) fn write_on_its_way(
        &mut self,
        target: &SaveTarget,
    ) -> Option<tokio::sync::oneshot::Receiver<()>> {
        let is_writing = self.state.file_saves().writing(target);
        is_writing.then(|| self.stage.panels.await_write(target))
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

// Not on macOS, Windows: only Linux's close button is tern's own, and `edit_tests` covers the rest.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Decorations, Modifiers, TestAppContext, px, size};
    use tern_connections::{local_server, saved};

    use super::{Backend, SaveChange, SaveTarget, ServerKey, Workspace};
    use crate::prefs;
    use crate::workspace::test_support::SERVER;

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
        let target = SaveTarget::of_read(SERVER, "/project", "file.txt", false, false).unwrap();
        workspace.update(cx, |workspace, cx| {
            workspace.add_server(&ServerKey(SERVER.into()), backend, Default::default(), cx);
            let edited = SaveChange::Edited(target.clone(), "last edit".into());
            workspace.change_saves(edited, cx);
            assert!(!workspace.state.file_saves().writing(&target));
        });
        cx.simulate_click(close, Modifiers::default());
        assert!(cx.windows().contains(&window));
        workspace.update(cx, |workspace, _| {
            let saves = workspace.state.file_saves();
            assert!(saves.writing(&target));
            assert_eq!(saves.standing(&target).unconfirmed, Some("last edit"));
            assert!(!saves.all_settled());
        });
    }
}
