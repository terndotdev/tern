//! The edits of files on their way to the servers that read them. What becomes of each
//! edit is [`FileSaves`]'s to say. Here it is asked when that can change: as the user
//! types, saves or leaves a file, as a write ends and as the pause in typing is over.
//!
//! An edit names its file, so it goes to the server that read that, wherever the window is
//! by then. It is kept until it is written or the user lets it go, also while no tab shows
//! the file and while its server is not there.

use std::time::{Duration, Instant};

use tern_connections::servers::ServerKey;
use tern_conversation::file_save::SaveTarget;
use tern_conversation::file_saves::{self, FileSaves, Newer, Refreshed, Step};
use tern_core::{Answer, Asked, Ticket};
use tern_protocol::project::ReadFileResult;

use super::{Effect, Out, Reply, Request, ServerId, State};

/// What writes one file.
pub struct Writer {
    /// Where its next write goes: the last connection there was to its server.
    server: ServerId,
    /// When the user will have paused for long enough.
    due: Option<Instant>,
    write: Option<Write>,
}

impl Writer {
    pub(super) fn due(&self) -> Option<Instant> {
        self.due
    }

    /// Whether a write is under way that needs the connection to `server`: over it, or over
    /// the one before it, as what was typed behind that write goes over this one.
    fn needs(&self, server: ServerId) -> bool {
        let write = self.write.as_ref();
        write.is_some_and(|write| write.server == server || self.server == server)
    }
}

/// How long the connection of a server that was removed waits for the writes under way.
pub(super) const FINISH_WAIT: Duration = Duration::from_secs(10);

/// The connection of a server that was removed while a file was being written, which stays
/// until its writes ended.
pub(super) struct Finishing {
    server: ServerId,
    /// When it goes though a write has not ended.
    until: Instant,
    /// Whether that is over. What is still under way then ends with the connection.
    is_late: bool,
    /// The files whose write over it did not go through.
    not_written: Vec<SaveTarget>,
}

/// A write that is under way.
struct Write {
    /// The connection it went by.
    server: ServerId,
    asked: Asked<Wrote>,
    revision: u64,
    mark: u64,
}

/// What came of a write that did not fail.
pub enum Wrote {
    Written,
    /// The file changed on disk since tern last saw it, so nothing was written. `why` says
    /// so to the user.
    Changed {
        newer: Newer,
        why: String,
    },
}

/// A write that a server is asked for.
pub struct WriteRequest {
    pub server: ServerId,
    pub target: SaveTarget,
    pub contents: String,
    /// The mark of the file as tern last saw it, if it is to be read first and only
    /// written while it is still that ([`file_saves::changed_since`]).
    pub seen: Option<u64>,
    pub ticket: Ticket<Wrote>,
}

/// What becomes of the edits of files.
pub enum SaveChange {
    /// The preferences say whether edits are written by themselves. As that comes on, those
    /// that wait are, but for what failed or what the user has to choose about.
    AutoSave(bool),
    /// The user changed the file to this text.
    Edited(SaveTarget, String),
    /// A server read the file with this text to show it.
    Read(SaveTarget, String),
    /// It read the file again, as it was asked to at [`FileSaves::asked`]. [`Reply::Refreshed`]
    /// says what to do with that.
    Refreshed {
        target: SaveTarget,
        asked: file_saves::Asked,
        read: Box<ReadFileResult>,
    },
    /// The user saves the file, with auto save on or off.
    Save(SaveTarget),
    /// The user chose not to save the edits.
    Discard(SaveTarget),
    /// The user chose to write the edits over the file, which changed on disk.
    Overwrite(SaveTarget),
    /// The user chose the file on disk, which changed, over the edits. [`Reply::Reloaded`]
    /// is what to show.
    Reload(SaveTarget),
    /// The server answered [`Request::WriteFile`], or can no longer.
    Answered(SaveTarget, Answer<Wrote>),
    /// tern is about to end, so with auto save on no edit waits any longer.
    Ending,
}

/// What the window does as a file is saved or not.
#[derive(Debug)]
pub enum SaveEffect {
    /// Why its edits could not be saved, or whether it changed on disk, is another now for
    /// the panels that show it.
    Marked(SaveTarget),
    /// The same, as its write ended.
    Ended { target: SaveTarget, written: bool },
    /// The server of these files was removed, and its connection ended without their last
    /// edits. They are kept until tern ends, for when the server is there again.
    NotSaved(Vec<SaveTarget>),
}

impl State {
    /// How the edits of files stand.
    pub fn file_saves(&self) -> &FileSaves<Writer> {
        self.window.file_saves()
    }

    /// Whether edits are written by themselves once the user pauses.
    pub fn auto_save(&self) -> bool {
        self.window.auto_save()
    }

    pub(super) fn change_saves(&mut self, change: SaveChange, now: Instant) -> Out {
        let mut out = Out::nothing();
        let auto_save = self.window.auto_save();
        let saves = self.window.file_saves_mut();
        match change {
            SaveChange::AutoSave(on) => {
                if on == auto_save {
                    return out;
                }
                self.window.set_auto_save(on);
                for target in self.file_saves().targets() {
                    self.pump_save(target, now, &mut out);
                }
            }
            SaveChange::Edited(target, text) => {
                let servers = &self.servers;
                // Without the server, removed since, there is nowhere to write.
                let writer = || {
                    let server = servers.get(&ServerKey(target.server.clone()))?;
                    Some(Writer {
                        server: server.id(),
                        due: None,
                        write: None,
                    })
                };
                if self
                    .window
                    .file_saves_mut()
                    .edited(&target, text, now, writer)
                {
                    self.pump_save(target, now, &mut out);
                }
            }
            SaveChange::Read(target, contents) => {
                if saves.read(&target, &contents, auto_save) {
                    out.mark(target);
                }
            }
            SaveChange::Refreshed {
                target,
                asked,
                read,
            } => {
                let refreshed = saves.refreshed(&target, asked, &read, auto_save);
                out.reply = Some(Reply::Refreshed(refreshed));
                if refreshed == Refreshed::KeepEdits {
                    out.mark(target.clone());
                    self.pump_save(target, now, &mut out);
                }
            }
            SaveChange::Save(target) => self.save_file(target, now, &mut out),
            SaveChange::Discard(target) => {
                if saves.discard(&target) {
                    out.mark(target.clone());
                    self.pump_save(target, now, &mut out);
                }
            }
            SaveChange::Overwrite(target) => {
                if saves.overwrite(&target) {
                    // Marked after the save lets go of why the last one stopped, or
                    // that would show as a failure until the server answers.
                    self.save_file(target.clone(), now, &mut out);
                    out.mark(target);
                }
            }
            SaveChange::Reload(target) => {
                out.reply = saves.reload(&target).map(Reply::Reloaded);
                if out.reply.is_some() {
                    out.mark(target.clone());
                    self.pump_save(target, now, &mut out);
                }
            }
            SaveChange::Answered(target, answer) => {
                self.end_write(target, answer, now, &mut out);
            }
            SaveChange::Ending => self.save_all_left(now, &mut out),
        }
        out
    }

    /// Writes what is left of every file without waiting for the pause, with auto save on,
    /// as the files leave the screen.
    pub(super) fn save_all_left(&mut self, now: Instant, out: &mut Out) {
        if self.auto_save() {
            for target in self.file_saves().targets() {
                self.save_file(target, now, out);
            }
        }
    }

    /// The user removed `server`. Its connection stays for the files that are being written
    /// ([`FINISH_WAIT`]), with what was typed behind a write. Call it while the server is
    /// still there.
    pub(super) fn finish_writes(&mut self, server: ServerId, now: Instant, out: &mut Out) {
        if self.auto_save() {
            // Those that wait for the pause in typing do not any longer.
            for target in self.files_through(server) {
                self.save_file(target, now, out);
            }
        }
        if self.file_saves().writers().any(|it| it.needs(server)) {
            self.window.finishing_mut().push(Finishing {
                server,
                until: now + FINISH_WAIT,
                is_late: false,
                not_written: Vec::new(),
            });
        }
    }

    /// The files whose next write goes to `server`.
    fn files_through(&mut self, server: ServerId) -> Vec<SaveTarget> {
        let writers = self.window.file_saves_mut().writers_mut();
        let through = writers.filter(|(_, writer)| writer.server == server);
        through.map(|(target, _)| target.clone()).collect()
    }

    /// The connections that stay for a write though their server was removed.
    pub(super) fn finishing(&self) -> impl Iterator<Item = ServerId> {
        let finishing = self.window.finishing().iter();
        finishing.filter(|it| !it.is_late).map(|it| it.server)
    }

    /// When the first of them goes though its writes have not ended.
    pub(super) fn finishing_until(&self) -> Option<Instant> {
        let finishing = self.window.finishing().iter();
        finishing.filter(|it| !it.is_late).map(|it| it.until).min()
    }

    /// Lets go of the connections that waited until `now`. The answers to their writes come
    /// at once then, as those of any connection that ends.
    pub(super) fn end_late_writes(&mut self, now: Instant) {
        for finishing in self.window.finishing_mut() {
            finishing.is_late |= finishing.until <= now;
        }
    }

    /// Lets go of the connections whose writes all ended, and tells of the files that they
    /// leave unsaved.
    pub(super) fn follow_finishing(&mut self, out: &mut Out) {
        if self.window.finishing().is_empty() {
            return;
        }
        let finishing = std::mem::take(self.window.finishing_mut());
        let saves = self.window.file_saves();
        let (under_way, over): (Vec<_>, Vec<_>) = finishing
            .into_iter()
            .partition(|it| saves.writers().any(|writer| writer.needs(it.server)));
        let mut left = Vec::new();
        for (target, writer) in self.window.file_saves_mut().writers_mut() {
            let next = writer.server;
            // The server can be there again: what was typed since is on its way to that.
            let goes_on = writer.write.is_some() || under_way.iter().any(|it| it.server == next);
            let mut over = over.iter();
            if !goes_on && over.any(|it| it.server == next || it.not_written.contains(target)) {
                left.push(target.clone());
            }
        }
        *self.window.finishing_mut() = under_way;
        left.retain(|target| self.window.file_saves().pending(target));
        if !left.is_empty() {
            left.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
            let left = SaveEffect::NotSaved(left);
            out.effects.push(Effect::Save(left));
        }
    }

    /// Has the edits of the files of the server at `key` go to `server` from now on: the
    /// window follows it over another connection, or again after it was removed. One
    /// that is under way already ends on the connection it went by.
    pub(super) fn rebind_saves(&mut self, key: &ServerKey, server: ServerId) {
        for (target, writer) in self.window.file_saves_mut().writers_mut() {
            if target.server == key.origin() {
                writer.server = server;
            }
        }
    }

    /// Writes the edits that waited for the user to pause until `now`.
    pub(super) fn save_paused(&mut self, now: Instant, out: &mut Out) {
        let saves = self.window.file_saves_mut().writers_mut();
        let due = saves.filter(|(_, writer)| writer.due.is_some_and(|due| due <= now));
        let due: Vec<SaveTarget> = due.map(|(target, _)| target.clone()).collect();
        for target in due {
            self.pump_save(target, now, out);
        }
    }

    /// Takes the last edits of every file that is not being written now, with the server
    /// each goes to, for an end of tern that nobody was asked about. With auto save off
    /// too: an edit let go without a word is worse than one written. The answers come once
    /// the window no longer takes any in, so this is no [`Input`](super::Input).
    pub fn last_writes(&mut self, now: Instant) -> Vec<(ServerId, SaveTarget, String)> {
        let writes = self.window.file_saves_mut().last_writes(now);
        writes
            .map(|(target, contents, writer)| (writer.server, target.clone(), contents))
            .collect()
    }

    /// A tab lets go of the file at `target`, which no longer counts as shown there. With auto
    /// save off the edits stay for the user, who was asked before the last tab of the file
    /// closed, and show again when it opens.
    pub(super) fn leave_file(&mut self, target: SaveTarget, now: Instant, out: &mut Out) {
        if self.auto_save() {
            self.save_file(target.clone(), now, out);
        }
        self.forget_unshown(&target);
    }

    fn save_file(&mut self, target: SaveTarget, now: Instant, out: &mut Out) {
        if self.window.file_saves_mut().flush(&target) {
            self.pump_save(target, now, out);
        }
    }

    /// Does what the save of the file at `target` asks for now.
    fn pump_save(&mut self, target: SaveTarget, now: Instant, out: &mut Out) {
        let auto_save = self.window.auto_save();
        let saves = self.window.file_saves_mut();
        let Some(step) = saves.next(&target, now, auto_save) else {
            return;
        };
        let Some(writer) = saves.writer_mut(&target) else {
            // The save went with its last edit.
            self.forget_unshown(&target);
            return;
        };
        writer.due = None;
        match step {
            Step::Idle | Step::Done => {}
            Step::Wait(pause) => writer.due = Some(now + pause),
            Step::Write(file_saves::Write {
                revision,
                contents,
                mark,
                seen,
            }) => {
                let (asked, ticket) = Asked::new();
                writer.write = Some(Write {
                    server: writer.server,
                    asked,
                    revision,
                    mark,
                });
                out.requests.push(Request::WriteFile(WriteRequest {
                    server: writer.server,
                    target,
                    contents,
                    seen,
                    ticket,
                }));
            }
        }
    }

    fn end_write(
        &mut self,
        target: SaveTarget,
        answer: Answer<Wrote>,
        now: Instant,
        out: &mut Out,
    ) {
        let saves = self.window.file_saves_mut();
        let Some(writer) = saves.writer_mut(&target) else {
            return;
        };
        let write = writer.write.as_ref();
        let Some(result) = write.and_then(|write| write.asked.open(answer)) else {
            return;
        };
        let Some(Write {
            server,
            revision,
            mark,
            ..
        }) = writer.write.take()
        else {
            return;
        };
        let written = match result {
            Ok(Wrote::Written) => saves.written(&target, revision, Ok(mark)),
            Ok(Wrote::Changed { newer, why }) => {
                saves.changed(&target, revision, newer, why);
                false
            }
            Err(why) => {
                saves.written(&target, revision, Err(why));
                false
            }
        };
        let mut finishing = self.window.finishing_mut().iter_mut();
        if !written && let Some(finishing) = finishing.find(|it| it.server == server) {
            finishing.not_written.push(target.clone());
        }
        out.effects.push(Effect::Save(SaveEffect::Ended {
            target: target.clone(),
            written,
        }));
        self.pump_save(target, now, out);
    }
}

impl Out {
    fn mark(&mut self, target: SaveTarget) {
        self.effects.push(Effect::Save(SaveEffect::Marked(target)));
    }
}
