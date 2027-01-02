//! Refreshing the file in the tab that shows, as a browser tab's refresh
//! loads its page again: the file is read again where it was read first, and
//! what shows stays until the answer comes. Every panel that shows the file,
//! a thread's put away too, shows what was read.
//!
//! Edits not saved come first. With auto save on they are written before the
//! read, and with it off they stay, as do edits made while the read is out.
//! What a read may replace is [`tern_conversation::file_saves`]'s to say.

use std::path::PathBuf;
use std::time::Duration;

use tern_conversation::file_open::{self, ReadError, Refused};
use tern_conversation::file_save::SaveTarget;
use tern_conversation::file_saves::{Asked, Refreshed};
use tern_conversation_view::file_panel::{FileSource, Origin};
use tern_conversation_view::images;
use tern_core::{RpcError, Unique, paths};
use tern_protocol::project::{READ_FILE, ReadFileError, ReadFileInput, ReadFileResult};

use super::*;
use crate::state::{FileId, PanelChange, SaveChange};

#[cfg(test)]
mod tests;

/// How long a refresh waits for each answer of the server before it says that
/// there is none.
const ANSWER_WAIT: Duration = Duration::from_secs(20);

/// What a refresh reads.
struct Reading {
    origin: Origin,
    /// The file's whole path there.
    path: String,
    /// Where its edits are saved, when the user may edit it.
    target: Option<SaveTarget>,
}

/// The edits a refresh must not lose: where they are saved, and when the file
/// was asked for.
type Edits = (SaveTarget, Asked);

/// What a refresh came to.
enum Outcome {
    /// The file as it was read, with its edits if the user may edit it.
    Read(ReadFileResult, Option<Edits>),
    /// The edits not saved could not be written, which their own line says.
    NotSaved,
    /// It could not be read, for this reason.
    Unread(String),
}

impl Workspace {
    /// Reads the file in the tab that shows again. Asked for again while it
    /// is read, it is read once more after that, so a change made meanwhile
    /// shows.
    pub(super) fn refresh_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.active_file() else {
            return;
        };
        if let Some(id) = file.refreshing() {
            self.refreshed_files(id).for_each(FilePanel::refresh_again);
            return;
        }
        // A file a message carries never changes.
        let Some(place) = file.place() else {
            return;
        };
        let id = Unique::fresh();
        for open in self.all_open_files_mut() {
            if open.place().as_ref() == Some(&place) {
                open.start_refresh(id);
            }
        }
        cx.spawn_in(
            window,
            async move |this, cx| {
                while refresh_once(&this, id, cx).await {}
            },
        )
        .detach();
        cx.notify();
    }

    /// The panels the refresh `id` is for, while their tabs are open.
    fn refreshed_files(&mut self, id: Unique) -> impl Iterator<Item = &mut FilePanel> {
        self.all_open_files_mut()
            .filter(move |open| open.refreshing() == Some(id))
    }

    /// What the refresh `id` reads, unless no tab shows the file any more.
    fn reading(&self, id: Unique) -> Option<Reading> {
        let mut open = self
            .all_open_files()
            .filter(|open| open.refreshing() == Some(id))
            .peekable();
        let (origin, path) = open.peek()?.place()?;
        Some(Reading {
            origin,
            path,
            target: open.find_map(|open| open.save_target().cloned()),
        })
    }

    /// Has the edits of the file at `target` written before it is read, with
    /// auto save on. Edits the user has to choose about wait for that.
    fn save_before_refresh(&mut self, target: &SaveTarget, cx: &mut Context<Self>) {
        let choosing = self.state.file_saves().standing(target).changed_on_disk;
        if self.state.auto_save() && !choosing {
            self.change_saves(SaveChange::Save(target.clone()), cx);
        }
    }

    /// Whether auto save tried to write the edits of the file at `target` and
    /// could not.
    fn could_not_save(&self, target: &SaveTarget) -> bool {
        let standing = self.state.file_saves().standing(target);
        self.state.auto_save() && standing.failure.is_some() && !standing.changed_on_disk
    }

    /// The server that read a file, while tern is connected to it.
    fn connected_to(&self, source: &FileSource) -> Option<Backend> {
        self.connected_backend(&ServerKey(source.server.clone()))
            .cloned()
    }

    /// Shows what the refresh `id` came to, and says whether the file has to
    /// be read once more.
    fn end_refresh(
        &mut self,
        id: Unique,
        outcome: Outcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut again = false;
        for open in self.refreshed_files(id) {
            again |= open.take_refresh_again();
        }
        if again {
            return true;
        }
        let failure = match outcome {
            Outcome::Read(read, edits) => {
                if !self.show_refreshed(id, &read, edits, window, cx) {
                    return true;
                }
                None
            }
            Outcome::NotSaved => None,
            Outcome::Unread(why) => Some(why),
        };
        for open in self.refreshed_files(id) {
            open.end_refresh(failure.clone());
        }
        cx.notify();
        false
    }

    /// Shows `read`, the file the refresh `id` asked for, unless `edits` of
    /// it wait, and says whether that is all: a file written or opened since
    /// it was asked for has to be read once more.
    fn show_refreshed(
        &mut self,
        id: Unique,
        read: &ReadFileResult,
        edits: Option<Edits>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Reading { origin, path, .. }) = self.reading(id) else {
            return true;
        };
        if let Some((target, asked)) = &edits {
            let composing = self
                .all_open_files()
                .filter(|open| open.save_target() == Some(target))
                .any(|open| open.is_composing(window, cx));
            if composing {
                // An edit once the character is whole, and kept as one.
                return true;
            }
            match self.refreshed(target, *asked, read, cx) {
                Refreshed::Show => {}
                Refreshed::KeepEdits => return true,
                Refreshed::ReadAgain => return false,
            }
        }
        let was_editable = edits.map(|(target, _)| target);
        let editable = match &origin {
            Origin::Server(source) => save_target(source, &path, read),
            Origin::ThisComputer => None,
        };
        let editable = editable.map(|target| was_editable.clone().unwrap_or(target));
        let (text, done) = match (&was_editable, &editable) {
            (None, Some(target)) => self.newly_editable_text(target, &read.contents, cx),
            _ => (read.contents.clone(), true),
        };
        // What the user may edit is one text in all its panels, those opened
        // since the file was asked for included. None may stay editable over
        // a file cut short, which would be written over the whole one.
        let target = was_editable.as_ref().or(editable.as_ref());
        let edits_it = |open: &FilePanel| target.is_some() && open.save_target() == target;
        let save = editable.clone().map(|target| (target, self.file_saver(cx)));
        let shown = self.all_views().flat_map(|views| &views.files);
        let shown = shown.filter(|(_, open)| open.refreshing() == Some(id) || edits_it(open));
        let files: Vec<FileId> = shown.map(|(file, _)| *file).collect();
        let mut open: Vec<&mut FilePanel> = self
            .all_open_files_mut()
            .filter(|open| open.refreshing() == Some(id) || edits_it(open))
            .collect();
        // Those with the editor of the edits first, for the others to share.
        open.sort_by_key(|open| !edits_it(open));
        for open in &mut open {
            open.show_text(text.clone(), read.truncated, save.clone(), window, cx);
        }
        if save.is_some()
            && let Some((first, others)) = open.split_first_mut()
        {
            for open in others {
                open.share_refreshed(first);
            }
        }
        // Also when that is as it was: one of them may have been read while the file was
        // still too large to edit.
        self.change_panels(PanelChange::Editable(files, editable.clone()), cx);
        if let Some(target) = &editable {
            self.mark_files(target);
        }
        done
    }

    /// What the file at `target`, just read as `contents`, shows once the
    /// user may edit it, and whether that is all.
    fn newly_editable_text(
        &mut self,
        target: &SaveTarget,
        contents: &str,
        cx: &mut Context<Self>,
    ) -> (String, bool) {
        // Another tab edits it already, since the file was asked for. Its
        // text stands until the file is read once more with its edits in view.
        let mut open = self.all_open_files();
        if let Some(other) = open.find(|open| open.save_target() == Some(target)) {
            return (other.text(cx), false);
        }
        drop(open);
        // As it does when it opens, on edits still waiting to be written.
        let read = SaveChange::Read(target.clone(), contents.to_owned());
        self.change_saves(read, cx);
        let edits = self.state.file_saves().standing(target).unconfirmed;
        (edits.unwrap_or(contents).to_owned(), true)
    }
}

/// Where the edits of `read`, the file at `path` that `source` read, are
/// saved, when the user may edit it.
pub(super) fn save_target(
    source: &FileSource,
    path: &str,
    read: &ReadFileResult,
) -> Option<SaveTarget> {
    // The Files tab, links and a refresh name a file by its absolute path.
    let relative = paths::relative(path, &source.cwd);
    let relative = relative.as_deref().unwrap_or(&read.relative_path);
    SaveTarget::of_read(
        &source.server,
        &source.cwd,
        relative,
        read.truncated,
        read.read_only,
    )
}

/// Reads the file the refresh `id` is for and shows it, and says whether it
/// has to be read once more.
async fn refresh_once(
    this: &WeakEntity<Workspace>,
    id: Unique,
    cx: &mut AsyncWindowContext,
) -> bool {
    let reading = this.update(cx, |this, cx| {
        images::refresh_previews(cx);
        this.reading(id)
    });
    let Ok(Some(reading)) = reading else {
        return false;
    };
    let outcome = match &reading.origin {
        Origin::Server(source) => ask_server(this, source, &reading, cx).await,
        Origin::ThisComputer => read_here(this, reading.path, None, cx).await,
    };
    outcome.is_some_and(|outcome| {
        this.update_in(cx, |this, window, cx| {
            this.end_refresh(id, outcome, window, cx)
        })
        .unwrap_or(false)
    })
}

/// Has the server that read the file read it again, once the edits not saved
/// are written. `None` when the window is gone.
async fn ask_server(
    this: &WeakEntity<Workspace>,
    source: &FileSource,
    reading: &Reading,
    cx: &mut AsyncWindowContext,
) -> Option<Outcome> {
    let away = |cx: &mut AsyncWindowContext| {
        this.update(cx, |_, cx| {
            Outcome::Unread(conversation_text(cx).refresh_server_away.to_owned())
        })
        .ok()
    };
    // Asked while it is away, the server would answer whenever it is back.
    let connected = this.update(cx, |this, _| this.connected_to(source).is_some());
    if !connected.ok()? {
        return away(cx);
    }
    let executor = cx.background_executor().clone();
    let mut edits = None;
    if let Some(target) = &reading.target {
        let saving = this.update(cx, |this, cx| this.save_before_refresh(target, cx));
        saving.ok()?;
        loop {
            let write = this.update(cx, |this, _| this.write_on_its_way(target));
            let Some(ended) = write.ok()? else {
                break;
            };
            if ended.with_timeout(ANSWER_WAIT, &executor).await.is_err() {
                return away(cx);
            }
        }
        let (not_saved, asked) = this
            .update(cx, |this, _| {
                (
                    this.could_not_save(target),
                    this.state.file_saves().asked(target),
                )
            })
            .ok()?;
        if not_saved {
            return Some(Outcome::NotSaved);
        }
        edits = Some((target.clone(), asked));
    }
    let backend = this.update(cx, |this, _| this.connected_to(source));
    let Some(backend) = backend.ok()? else {
        return away(cx);
    };
    let input = ReadFileInput {
        cwd: source.cwd.clone(),
        relative_path: reading.path.clone(),
    };
    let answer = backend.call::<_, ReadFileResult>(READ_FILE, input);
    let error = match answer.with_timeout(ANSWER_WAIT, &executor).await {
        Ok(Ok(Ok(read))) => return Some(Outcome::Read(read, edits)),
        Err(_) | Ok(Err(_)) | Ok(Ok(Err(RpcError::Interrupted | RpcError::Closed(_)))) => {
            return away(cx);
        }
        Ok(Ok(Err(error))) => error,
    };
    let message = error.to_string();
    let RpcError::Failed(value) = error else {
        return Some(Outcome::Unread(message));
    };
    let error = ReadFileError::from_server(&value, message);
    let refused = this
        .update(cx, |this, _| {
            file_open::refused(error.failure, &reading.path, this.on_this_mac())
        })
        .ok()?;
    match refused {
        // It leads out of the folder now, through a link.
        Refused::ReadHere => read_here(this, reading.path.clone(), edits, cx).await,
        Refused::Notice(why) => this
            .update(cx, |_, cx| {
                Outcome::Unread(open_files::unread_reason(why, error.message, cx))
            })
            .ok(),
    }
}

/// Reads the file at `path`, with its `edits` if the user could edit it so
/// far, on this computer, off the UI thread. `None` when the window is gone.
async fn read_here(
    this: &WeakEntity<Workspace>,
    path: String,
    edits: Option<Edits>,
    cx: &mut AsyncWindowContext,
) -> Option<Outcome> {
    let at = PathBuf::from(&path);
    let read = cx
        .background_spawn(async move { file_open::read_here(&at) })
        .await;
    let error = match read {
        Ok(read) => {
            let read = ReadFileResult {
                relative_path: path,
                contents: read.contents,
                truncated: read.truncated,
                read_only: true,
            };
            return Some(Outcome::Read(read, edits));
        }
        Err(error) => error,
    };
    this.update(cx, |_, cx| {
        let t = conversation_text(cx);
        Outcome::Unread(match error {
            ReadError::Binary => t.not_text.to_owned(),
            ReadError::Io(_) => t.unreadable.to_owned(),
        })
    })
    .ok()
}
