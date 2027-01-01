//! The files with edits on their way to the server, one [`SaveQueue`] each,
//! and how each file was on disk when tern last read or wrote it.
//!
//! With auto save off, a save first reads the file again: one that changed
//! on disk since tern last saw it is not overwritten until the user chooses
//! ([`FileSaves::overwrite`], [`FileSaves::reload`]).
//!
//! A refresh reads a file again while it shows. [`FileSaves::refreshed`]
//! says whether what was read may take the place of what shows, so that no
//! edit goes without a word.
//!
//! This decides only: the app sends the reads and the writes, with a writer
//! `W` it keeps per file, runs the timers and reports back.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::time::{Duration, Instant};

use tern_core::{RpcError, Unique};
use tern_protocol::project::ReadFileResult;

use crate::file_save::{Next, SaveQueue, SaveTarget};

/// A file on disk that changed after the edits not saved yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Newer {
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
pub fn changed_since(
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

/// A short mark of a file's text, which tells whether the file changed on
/// disk since tern last read or wrote it.
fn fingerprint(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// One file's edits, with what writes them.
#[derive(Debug)]
struct FileSave<W> {
    queue: SaveQueue,
    writer: W,
    /// The file as it is on disk now, when it changed after the edits not
    /// saved yet: kept until the user overwrites it or reloads it.
    newer: Option<Newer>,
    /// The next write goes without reading the file first: the user chose
    /// to overwrite one tern could not compare.
    overwrite: bool,
}

/// A file a tab shows, as it was on disk when tern last read or wrote it.
#[derive(Debug)]
struct Seen {
    mark: u64,
    /// Another one each time tern reads or writes the file or lets edits of
    /// it go. A read asked for before that can hold older text than shows.
    since: Unique,
}

/// When a refresh asked for a file: see [`FileSaves::refreshed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asked(Option<Unique>);

/// What a refresh does with the file it read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refreshed {
    /// Shows it: no edits wait to be saved.
    Show,
    /// Leaves the edits, which are not saved yet. [`FileSaves::standing`]
    /// says whether the file changed on disk under them.
    KeepEdits,
    /// Reads it again: tern wrote the file or let edits of it go since it
    /// asked, so what it read may be older than what shows.
    ReadAgain,
}

/// What a file's save does now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Nothing until another edit or a write's end.
    Idle,
    /// Nothing more: every edit is written or let go, and so is the save.
    Done,
    /// Ask again after this long: the user may still be typing.
    Wait(Duration),
    Write(Write),
}

/// A write of a file's edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write {
    /// What [`FileSaves::written`] or [`FileSaves::changed`] is told.
    pub revision: u64,
    pub contents: String,
    /// The mark of `contents`.
    pub mark: u64,
    /// The mark of the file as tern last saw it, when it is read and
    /// compared first ([`changed_since`]).
    pub seen: Option<u64>,
}

/// How a file's edits stand, as its panel shows them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Standing<'a> {
    /// The edits not written yet.
    pub unconfirmed: Option<&'a str>,
    /// Why the last write failed.
    pub failure: Option<&'a str>,
    /// The file changed on disk since, and waits for the user to choose.
    pub changed_on_disk: bool,
}

/// The files with edits on their way to the server.
#[derive(Debug)]
pub struct FileSaves<W> {
    saves: HashMap<SaveTarget, FileSave<W>>,
    /// The files a tab shows, as they were on disk.
    disk: HashMap<SaveTarget, Seen>,
}

impl<W> Default for FileSaves<W> {
    fn default() -> Self {
        Self {
            saves: HashMap::new(),
            disk: HashMap::new(),
        }
    }
}

impl<W> FileSaves<W> {
    /// The file at `target` was read or written, and its text has `mark` now.
    fn saw(&mut self, target: &SaveTarget, mark: u64) {
        let since = Unique::fresh();
        self.disk.insert(target.clone(), Seen { mark, since });
    }

    /// The file at `target` is written, or edits of it go, so a read asked
    /// for before may be older than what shows.
    fn outdate_reads(&mut self, target: &SaveTarget) {
        if let Some(seen) = self.disk.get_mut(target) {
            seen.since = Unique::fresh();
        }
    }

    /// The server read the file at `target` as `contents`, and whether it
    /// changed on disk under the edits. Without edits waiting, that is the
    /// file as tern last saw it. With edits not saved and auto save off, a
    /// file that changed since is kept for the user to choose: neither side
    /// is overwritten without asking.
    pub fn read(&mut self, target: &SaveTarget, contents: &str, auto_save: bool) -> bool {
        let read = fingerprint(contents);
        let Some(save) = self
            .saves
            .get_mut(target)
            .filter(|save| save.queue.pending())
        else {
            self.saw(target, read);
            return false;
        };
        let changed = !auto_save && self.disk.get(target).is_some_and(|seen| seen.mark != read);
        if changed {
            save.newer = Some(Newer::Text(contents.to_owned()));
        }
        changed
    }

    /// When a refresh asks for the file at `target`, to tell
    /// [`Self::refreshed`]. Ask while no write is on its way
    /// ([`Self::writing`]), which the read could overtake.
    pub fn asked(&self, target: &SaveTarget) -> Asked {
        Asked(self.disk.get(target).map(|seen| seen.since))
    }

    /// Whether a write of the file at `target` is on its way to the server.
    pub fn writing(&self, target: &SaveTarget) -> bool {
        self.saves
            .get(target)
            .is_some_and(|save| save.queue.writing())
    }

    /// The server read the file at `target` as `read` for a refresh that
    /// asked for it at `asked`, and what the refresh does with it. With auto
    /// save on, edits made meanwhile are written over it, as any edit is,
    /// unless the user still has to choose between them and the file. With
    /// it off, a file that changed on disk under them is kept for the user
    /// to choose.
    pub fn refreshed(
        &mut self,
        target: &SaveTarget,
        asked: Asked,
        read: &ReadFileResult,
        auto_save: bool,
    ) -> Refreshed {
        let standing = self.standing(target);
        let (edited, choosing) = (standing.unconfirmed.is_some(), standing.changed_on_disk);
        if edited && auto_save && !choosing {
            return Refreshed::KeepEdits;
        }
        if self.asked(target) != asked {
            return Refreshed::ReadAgain;
        }
        let mark = fingerprint(&read.contents);
        let Some(save) = self.saves.get_mut(target).filter(|_| edited) else {
            self.saw(target, mark);
            return Refreshed::Show;
        };
        save.newer = if read.truncated {
            Some(Newer::Unknown)
        } else {
            let seen = self.disk.get(target);
            seen.is_some_and(|seen| seen.mark != mark)
                .then(|| Newer::Text(read.contents.clone()))
        };
        if choosing && save.newer.is_none() {
            // It is back as tern last saw it, so there is nothing to choose,
            // and the save this stopped waits to be asked for again.
            save.queue.forget_failure();
        }
        Refreshed::KeepEdits
    }

    /// The user changed the file at `target` to `text` at `now`, and whether
    /// there is an edit to save. A file with none yet is written by what
    /// `writer` gives, or not at all without one.
    pub fn edited(
        &mut self,
        target: &SaveTarget,
        text: String,
        now: Instant,
        writer: impl FnOnce() -> Option<W>,
    ) -> bool {
        let save = match self.saves.entry(target.clone()) {
            Entry::Occupied(save) => save.into_mut(),
            Entry::Vacant(new) => {
                // A file shown again as it is on disk, as after a reload,
                // has no edit to save.
                let seen = self.disk.get(target);
                if seen.is_some_and(|seen| seen.mark == fingerprint(&text)) {
                    return false;
                }
                let Some(writer) = writer() else {
                    return false;
                };
                new.insert(FileSave {
                    queue: SaveQueue::default(),
                    writer,
                    newer: None,
                    overwrite: false,
                })
            }
        };
        save.queue.change(text, now);
        true
    }

    /// Has the edits of the file at `target` written without waiting, and
    /// whether it has any.
    pub fn flush(&mut self, target: &SaveTarget) -> bool {
        self.saves
            .get_mut(target)
            .map(|save| save.queue.flush())
            .is_some()
    }

    /// Lets go of the edits of the file at `target`, as the user chose not
    /// to save them, and whether it had any.
    pub fn discard(&mut self, target: &SaveTarget) -> bool {
        let Some(save) = self.saves.get_mut(target) else {
            return false;
        };
        save.queue.discard();
        save.newer = None;
        self.outdate_reads(target);
        true
    }

    /// The user chose to keep the edits of the file at `target`, which
    /// changed on disk since, and whether it did: the next save writes over
    /// it.
    pub fn overwrite(&mut self, target: &SaveTarget) -> bool {
        let Some(save) = self.saves.get_mut(target) else {
            return false;
        };
        match save.newer.take() {
            None => return false,
            // Saved over what the user saw, should it change once more.
            Some(Newer::Text(newer)) => self.saw(target, fingerprint(&newer)),
            // Nothing to compare with: this one write goes as the user
            // chose, and any later one is checked again.
            Some(Newer::Unknown) => save.overwrite = true,
        }
        true
    }

    /// The user chose to let the edits of the file at `target` go for the
    /// file on disk, which changed since: what to show in their place. One
    /// tern could not compare is read again. What tern last saw of it stays,
    /// so a save from another tab of the file, which still has its editor,
    /// is checked again and asks rather than writing over it.
    pub fn reload(&mut self, target: &SaveTarget) -> Option<Newer> {
        let save = self.saves.get_mut(target)?;
        let newer = save.newer.take()?;
        save.queue.discard();
        match &newer {
            Newer::Text(newer) => self.saw(target, fingerprint(newer)),
            Newer::Unknown => self.outdate_reads(target),
        }
        Some(newer)
    }

    /// What the save of the file at `target` does at `now`, with auto save
    /// on or off, or `None` without one. With it off, the file is read
    /// before it is written, so one that changed on disk since is not
    /// overwritten without asking.
    pub fn next(&mut self, target: &SaveTarget, now: Instant, auto_save: bool) -> Option<Step> {
        let save = self.saves.get_mut(target)?;
        Some(match save.queue.next(now, auto_save) {
            Next::Idle if save.queue.settled() && !save.queue.pending() => {
                self.saves.remove(target);
                Step::Done
            }
            Next::Idle => Step::Idle,
            Next::Wait(delay) => Step::Wait(delay),
            Next::Write { revision, contents } => {
                let overwrite = std::mem::take(&mut save.overwrite);
                self.outdate_reads(target);
                let seen = self.disk.get(target).map(|seen| seen.mark);
                Step::Write(Write {
                    revision,
                    mark: fingerprint(&contents),
                    contents,
                    seen: seen.filter(|_| !auto_save && !overwrite),
                })
            }
        })
    }

    /// The save of `revision` of the file at `target` found it changed on
    /// disk to `newer` since tern last saw it, which `why` says: the edits
    /// wait for the user to overwrite it or reload it. Whether the file
    /// still has a save.
    pub fn changed(
        &mut self,
        target: &SaveTarget,
        revision: u64,
        newer: Newer,
        why: String,
    ) -> bool {
        let Some(save) = self.saves.get_mut(target) else {
            return false;
        };
        save.queue.finished(revision, Err(why));
        save.newer = Some(newer);
        true
    }

    /// The write of `revision` of the file at `target` ended with `result`,
    /// the mark of the text written when it was. Whether the file still has
    /// a save.
    pub fn written(
        &mut self,
        target: &SaveTarget,
        revision: u64,
        result: Result<u64, String>,
    ) -> bool {
        let Some(save) = self.saves.get_mut(target) else {
            return false;
        };
        let written = result.as_ref().ok().copied();
        save.queue.finished(revision, result.map(drop));
        if let Some(mark) = written {
            // What is on disk now is what the user saved, whatever it was
            // before, as when auto save was turned on over a change.
            save.newer = None;
            self.saw(target, mark);
        }
        true
    }

    /// Takes the last edits of every file not being written now, to write
    /// them at once, with auto save on or off.
    pub fn last_writes(&mut self, now: Instant) -> impl Iterator<Item = (&SaveTarget, String, &W)> {
        self.saves.iter_mut().filter_map(move |(target, save)| {
            save.queue.flush();
            // Asked for by the flush, with auto save on or off.
            match save.queue.next(now, true) {
                Next::Write { contents, .. } => Some((target, contents, &save.writer)),
                Next::Idle | Next::Wait(_) => None,
            }
        })
    }

    /// How the edits of the file at `target` stand.
    pub fn standing(&self, target: &SaveTarget) -> Standing<'_> {
        self.saves
            .get(target)
            .map_or_else(Standing::default, |save| Standing {
                unconfirmed: save.queue.unconfirmed(),
                failure: save.queue.failure(),
                changed_on_disk: save.newer.is_some(),
            })
    }

    /// The files with a save, whether or not their edits are written.
    pub fn targets(&self) -> Vec<SaveTarget> {
        self.saves.keys().cloned().collect()
    }

    /// The files with edits not written yet, by their paths.
    pub fn unsaved(&self) -> Vec<SaveTarget> {
        let mut unsaved: Vec<SaveTarget> = self
            .saves
            .iter()
            .filter(|(_, save)| save.queue.pending())
            .map(|(target, _)| target.clone())
            .collect();
        unsaved.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        unsaved
    }

    /// Whether the file at `target` has edits not written yet.
    pub fn pending(&self, target: &SaveTarget) -> bool {
        self.saves
            .get(target)
            .is_some_and(|save| save.queue.pending())
    }

    /// Whether the save of the file at `target` has ended, written or not.
    pub fn settled(&self, target: &SaveTarget) -> bool {
        self.saves
            .get(target)
            .is_none_or(|save| save.queue.settled())
    }

    /// Whether every write has ended, written or failed, so the app can quit
    /// without losing an edit it could still save.
    pub fn all_settled(&self) -> bool {
        self.saves.values().all(|save| save.queue.settled())
    }

    /// What writes the file at `target`.
    pub fn writer_mut(&mut self, target: &SaveTarget) -> Option<&mut W> {
        self.saves.get_mut(target).map(|save| &mut save.writer)
    }

    /// What writes each file.
    pub fn writers(&self) -> impl Iterator<Item = &W> {
        self.saves.values().map(|save| &save.writer)
    }

    /// Each file with what writes it.
    pub fn writers_mut(&mut self) -> impl Iterator<Item = (&SaveTarget, &mut W)> {
        self.saves
            .iter_mut()
            .map(|(target, save)| (target, &mut save.writer))
    }

    /// Forgets how the file at `target`, which no tab shows, was on disk,
    /// unless it has edits on their way.
    pub fn forget(&mut self, target: &SaveTarget) {
        if !self.saves.contains_key(target) {
            self.disk.remove(target);
        }
    }

    /// As [`Self::forget`], once no tab shows any file.
    pub fn forget_all(&mut self) {
        self.disk
            .retain(|target, _| self.saves.contains_key(target));
    }
}

#[cfg(test)]
mod tests;
