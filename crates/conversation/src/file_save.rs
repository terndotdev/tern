//! Saving a file the user edits in the file panel, as upstream's
//! `FileSaveCoordinator` and `fileSaveSessions`
//! (`upstream/apps/web/src/components/files`) save it: each edit waits for
//! the user to pause, one write runs at a time per file, and a write that
//! finds newer edits behind it is followed by one more. Closing the file
//! writes what is left at once.
//!
//! With auto save off, which upstream does not have, an edit waits for the
//! user to save it: nothing is written until [`SaveQueue::flush`] asks, and
//! [`SaveQueue::discard`] lets the edits go.
//!
//! This is the plan only: the app keeps one [`SaveQueue`] per file, runs
//! the timer it asks for and the write it hands out, and reports back.

use std::time::Duration;

use tern_core::Instant;
use tern_core::paths;

/// How long the user must pause before an edit is written.
pub const DEBOUNCE: Duration = Duration::from_millis(500);

/// The file a queue saves: a path inside a folder the server knows. Two
/// servers can share a folder's path, so the server is part of it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SaveTarget {
    /// The origin of the server that read the file, which writes it back.
    pub server: String,
    pub cwd: String,
    pub relative_path: String,
}

impl SaveTarget {
    /// The file `relative_path` the server at `server` read in `cwd`, when
    /// it can be written back: the server sent all of it, did not mark it
    /// read-only, and the path is inside the folder.
    pub fn of_read(
        server: &str,
        cwd: &str,
        relative_path: &str,
        truncated: bool,
        read_only: bool,
    ) -> Option<Self> {
        let inside = !relative_path.is_empty()
            && !paths::is_absolute(relative_path)
            && !relative_path.starts_with("~/")
            && !relative_path.split('/').any(|part| part == "..");
        (inside && !truncated && !read_only).then(|| Self {
            server: server.to_owned(),
            cwd: cwd.to_owned(),
            relative_path: relative_path.to_owned(),
        })
    }

    /// The file's name, without the folders above it.
    pub fn file_name(&self) -> &str {
        self.relative_path
            .rsplit('/')
            .next()
            .unwrap_or(&self.relative_path)
    }
}

/// What the queue asks for next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Nothing until another edit or a write's end.
    Idle,
    /// Ask again after this long: the user may still be typing.
    Wait(Duration),
    /// Write these contents, then call [`SaveQueue::finished`] with the
    /// revision.
    Write { revision: u64, contents: String },
}

/// One file's edits on their way to the server.
#[derive(Debug, Default)]
pub struct SaveQueue {
    latest: String,
    latest_revision: u64,
    confirmed_revision: u64,
    /// The revision a write is under way for.
    writing: Option<u64>,
    last_change: Option<Instant>,
    /// Write without waiting for the pause, through this revision: the file
    /// closed or the user saved it.
    flushing: Option<u64>,
    /// The revision whose write failed, and why. It is not tried again
    /// until the user edits again or the file closes.
    failed: Option<(u64, String)>,
}

impl SaveQueue {
    /// The user changed the file to `contents` at `now`. Panels that share
    /// one editor each report its change, and the same text again is no
    /// new edit.
    pub fn change(&mut self, contents: String, now: Instant) {
        if self.last_change.is_some() && contents == self.latest {
            return;
        }
        self.latest = contents;
        self.latest_revision += 1;
        self.last_change = Some(now);
    }

    /// Writes what is left without waiting for the pause, as when the file
    /// closes or the user saves it. A write that failed is tried once more.
    pub fn flush(&mut self) {
        self.flushing = Some(self.latest_revision);
        if let Some((revision, _)) = &self.failed
            && *revision == self.latest_revision
        {
            self.failed = None;
        }
    }

    /// Lets go of the edits not written yet, as the user chose not to save
    /// them. A write already under way is not waited for: its edits are
    /// let go too, and should it fail, that is not shown.
    pub fn discard(&mut self) {
        // Taken as the file's text from here on, so nothing is pending.
        self.confirmed_revision = self.latest_revision;
        self.failed = None;
        self.flushing = None;
        // The text the edits left is no longer the file's, so the same
        // text typed again is a new edit.
        self.last_change = None;
    }

    /// Forgets a save that failed, once what stopped it is gone. The edits
    /// wait for the user to save them again.
    pub fn forget_failure(&mut self) {
        self.failed = None;
        self.flushing = None;
    }

    /// Whether a write is on its way to the server.
    pub fn writing(&self) -> bool {
        self.writing.is_some()
    }

    /// Whether edits are not written yet: the tab shows it.
    pub fn pending(&self) -> bool {
        self.latest_revision > self.confirmed_revision
    }

    /// The edits not written yet, as upstream's `unconfirmedContents`: a
    /// file opened again shows them rather than what the server still has.
    pub fn unconfirmed(&self) -> Option<&str> {
        self.pending().then_some(self.latest.as_str())
    }

    /// Why the last write failed, while its edits are still not written.
    pub fn failure(&self) -> Option<&str> {
        self.failed
            .as_ref()
            .filter(|_| self.pending())
            .map(|(_, why)| why.as_str())
    }

    /// Whether the queue has nothing left to do, so it can be let go.
    pub fn settled(&self) -> bool {
        !self.writing() && (!self.pending() || self.failed.is_some())
    }

    /// What to do at `now`: with `auto_save` on, write once the user
    /// pauses; with it off, only what [`SaveQueue::flush`] asked for.
    pub fn next(&mut self, now: Instant, auto_save: bool) -> Next {
        if self.writing() || !self.pending() {
            return Next::Idle;
        }
        if self
            .failed
            .as_ref()
            .is_some_and(|(revision, _)| *revision == self.latest_revision)
        {
            return Next::Idle;
        }
        let asked = self
            .flushing
            .is_some_and(|through| through > self.confirmed_revision);
        if !auto_save && !asked {
            return Next::Idle;
        }
        if auto_save
            && self.flushing.is_none()
            && let Some(last) = self.last_change
        {
            let waited = now.saturating_duration_since(last);
            if waited < DEBOUNCE {
                return Next::Wait(DEBOUNCE - waited);
            }
        }
        self.writing = Some(self.latest_revision);
        Next::Write {
            revision: self.latest_revision,
            contents: self.latest.clone(),
        }
    }

    /// The write of `revision` ended with `result`.
    pub fn finished(&mut self, revision: u64, result: Result<(), String>) {
        if self.writing == Some(revision) {
            self.writing = None;
        }
        match result {
            Ok(()) => {
                self.confirmed_revision = self.confirmed_revision.max(revision);
                self.failed = None;
            }
            // A write whose edits were let go since fails unseen.
            Err(why) if revision > self.confirmed_revision => {
                self.failed = Some((revision, why));
            }
            Err(_) => {}
        }
        if !self.pending() {
            self.flushing = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(next: Next) -> (u64, String) {
        match next {
            Next::Write { revision, contents } => (revision, contents),
            other => panic!("expected a write, got {other:?}"),
        }
    }

    #[test]
    fn an_edit_waits_for_the_pause_then_writes_the_newest_text() {
        let start = Instant::now();
        let mut queue = SaveQueue::default();
        assert_eq!(queue.next(start, true), Next::Idle);
        queue.change("a".into(), start);
        queue.change("ab".into(), start + Duration::from_millis(200));
        // A second panel of the file reports the same edit.
        queue.change("ab".into(), start + Duration::from_millis(250));
        assert!(queue.pending());
        assert_eq!(
            queue.next(start + Duration::from_millis(300), true),
            Next::Wait(Duration::from_millis(400))
        );
        let (revision, contents) = write(queue.next(start + Duration::from_millis(700), true));
        assert_eq!(contents, "ab");
        // One write at a time.
        assert_eq!(queue.next(start + Duration::from_secs(2), true), Next::Idle);
        queue.finished(revision, Ok(()));
        assert!(!queue.pending());
        assert!(queue.settled());
    }

    #[test]
    fn edits_made_during_a_write_are_written_after_it() {
        let start = Instant::now();
        let mut queue = SaveQueue::default();
        queue.change("one".into(), start);
        let (first, _) = write(queue.next(start + DEBOUNCE, true));
        queue.change("two".into(), start + DEBOUNCE);
        queue.finished(first, Ok(()));
        assert!(queue.pending());
        let (_, contents) = write(queue.next(start + DEBOUNCE * 2, true));
        assert_eq!(contents, "two");
    }

    #[test]
    fn closing_writes_at_once_and_a_failure_waits_for_the_next_edit() {
        let start = Instant::now();
        let mut queue = SaveQueue::default();
        queue.change("draft".into(), start);
        queue.flush();
        let (revision, _) = write(queue.next(start, true));
        queue.finished(revision, Err("disk full".into()));
        assert_eq!(queue.failure(), Some("disk full"));
        assert!(queue.settled());
        // A file opened again shows the draft, not the server's copy.
        assert_eq!(queue.unconfirmed(), Some("draft"));
        // Not retried on its own, so a refused write does not loop.
        assert_eq!(queue.next(start + DEBOUNCE * 4, true), Next::Idle);
        // Closing tries once more.
        queue.flush();
        let (revision, _) = write(queue.next(start + DEBOUNCE * 4, true));
        queue.finished(revision, Err("disk full".into()));
        // A new edit tries again after the pause.
        queue.change("draft!".into(), start + DEBOUNCE * 5);
        assert_eq!(queue.failure(), Some("disk full"));
        let (revision, contents) = write(queue.next(start + DEBOUNCE * 6, true));
        assert_eq!(contents, "draft!");
        queue.finished(revision, Ok(()));
        assert_eq!(queue.failure(), None);
        assert_eq!(queue.unconfirmed(), None);
    }

    #[test]
    fn with_auto_save_off_an_edit_waits_for_the_user_to_save_it() {
        let start = Instant::now();
        let mut queue = SaveQueue::default();
        queue.change("one".into(), start);
        assert_eq!(queue.next(start + DEBOUNCE * 10, false), Next::Idle);
        assert!(queue.pending());
        // Not settled: nothing will write it on its own.
        assert!(!queue.settled());
        // Saving writes at once, without the pause.
        queue.flush();
        let (revision, contents) = write(queue.next(start, false));
        assert_eq!(contents, "one");
        // An edit made while it is written waits for the next save.
        queue.change("two".into(), start + DEBOUNCE);
        queue.finished(revision, Ok(()));
        assert_eq!(queue.unconfirmed(), Some("two"));
        assert_eq!(queue.next(start + DEBOUNCE * 10, false), Next::Idle);
        queue.flush();
        let (revision, contents) = write(queue.next(start + DEBOUNCE * 10, false));
        assert_eq!(contents, "two");
        queue.finished(revision, Ok(()));
        assert!(!queue.pending() && queue.settled());
    }

    #[test]
    fn turning_auto_save_on_writes_the_edits_waiting() {
        let start = Instant::now();
        let mut queue = SaveQueue::default();
        queue.change("waiting".into(), start);
        assert_eq!(queue.next(start + DEBOUNCE * 4, false), Next::Idle);
        let (_, contents) = write(queue.next(start + DEBOUNCE * 4, true));
        assert_eq!(contents, "waiting");
    }

    #[test]
    fn discarded_edits_are_not_written_and_the_same_text_counts_again() {
        let start = Instant::now();
        let mut queue = SaveQueue::default();
        queue.change("draft".into(), start);
        queue.discard();
        assert!(!queue.pending() && queue.settled());
        assert_eq!(queue.unconfirmed(), None);
        assert_eq!(queue.next(start + DEBOUNCE * 4, true), Next::Idle);
        queue.change("draft".into(), start + DEBOUNCE);
        assert_eq!(queue.unconfirmed(), Some("draft"));

        // A save under way is not waited for, as when the server is gone,
        // and its end changes nothing.
        queue.flush();
        let (revision, _) = write(queue.next(start + DEBOUNCE, false));
        queue.change("draft and more".into(), start + DEBOUNCE * 2);
        queue.discard();
        assert!(!queue.pending());
        queue.finished(revision, Err("offline".into()));
        assert!(!queue.pending() && queue.settled());
        assert_eq!(queue.failure(), None);
        assert_eq!(queue.next(start + DEBOUNCE * 4, true), Next::Idle);
        // An edit after it is new, whatever that write did.
        queue.change("again".into(), start + DEBOUNCE * 5);
        queue.flush();
        let (revision, contents) = write(queue.next(start + DEBOUNCE * 5, false));
        assert_eq!(contents, "again");
        queue.finished(revision, Ok(()));
        assert!(!queue.pending());
    }

    #[test]
    fn a_forgotten_failure_is_not_tried_again_until_the_user_saves() {
        let start = Instant::now();
        let mut queue = SaveQueue::default();
        queue.change("draft".into(), start);
        queue.flush();
        let (revision, _) = write(queue.next(start, false));
        queue.finished(revision, Err("changed on disk".into()));
        queue.forget_failure();
        assert_eq!(queue.failure(), None);
        assert_eq!(queue.next(start + DEBOUNCE * 4, false), Next::Idle);
        assert_eq!(queue.unconfirmed(), Some("draft"));
        queue.flush();
        assert_eq!(write(queue.next(start + DEBOUNCE * 4, false)).1, "draft");
    }

    #[test]
    fn only_a_whole_file_inside_the_folder_can_be_saved() {
        assert!(SaveTarget::of_read("ws://a", "/r", "src/a.rs", false, false).is_some());
        assert!(SaveTarget::of_read("ws://a", "/r", "src/a.rs", true, false).is_none());
        assert!(SaveTarget::of_read("ws://a", "/r", "src/a.rs", false, true).is_none());
        assert!(SaveTarget::of_read("ws://a", "/r", "/etc/hosts", false, false).is_none());
        assert!(SaveTarget::of_read("ws://a", "/r", "../x", false, false).is_none());
        assert!(SaveTarget::of_read("ws://a", "/r", "~/x", false, false).is_none());
    }
}
