//! How tern ends: for good, to open again or to take an update in. What the user edited is
//! saved first, and where nobody saves it by itself, they are asked about it.

use std::time::Duration;

use tern_conversation::file_save::SaveTarget;
use tern_core::Instant;

use super::{Effect, Out, Reply, State};

/// How long tern waits for the last writes before it ends anyway, and how long a save that the
/// user asked for before something closes is waited for.
pub const QUIT_WAIT: Duration = Duration::from_secs(3);

/// What tern ends for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    Quit,
    /// It opens again.
    Restart,
    /// An update is taken in, which leaves tern open where something could not be saved.
    Update,
}

/// What the user enters in the settings as a number is saved by the window, so that says how
/// far this is.
pub enum LeaveChange {
    Asked {
        why: Leave,
        numbers_saved: bool,
    },
    /// The user closes the window, which ends tern. [`Reply::Closes`] says whether it can close
    /// at once. Else tern quits later.
    Closing {
        numbers_saved: bool,
    },
    /// The user answered [`LeaveEffect::AskUnsaved`].
    Answered {
        why: Leave,
        numbers_saved: bool,
    },
    NumbersSaved,
}

#[derive(Debug)]
pub enum LeaveEffect {
    /// Asks the user whether the edits of these files are saved, as nobody does that by itself.
    AskUnsaved(Vec<SaveTarget>, Leave),
    Leave(Leave),
}

/// Each time that tern was asked to end and did not yet. One does not stand for another, which
/// can be for something else.
pub(super) struct Leaving {
    waiting: Vec<(Leave, Instant)>,
    numbers_saved: bool,
}

impl Leaving {
    pub(super) fn none() -> Self {
        Self {
            waiting: Vec::new(),
            numbers_saved: true,
        }
    }

    pub(super) fn until(&self) -> Option<Instant> {
        self.waiting.iter().map(|(_, until)| *until).min()
    }
}

impl State {
    pub(super) fn change_leaving(&mut self, change: LeaveChange, now: Instant) -> Out {
        let mut out = Out::nothing();
        let (why, numbers_saved) = match change {
            LeaveChange::Asked { why, numbers_saved } => (why, numbers_saved),
            LeaveChange::Closing { numbers_saved } => (Leave::Quit, numbers_saved),
            LeaveChange::Answered { why, numbers_saved } => {
                self.wait_to_leave(why, numbers_saved, now);
                return out;
            }
            LeaveChange::NumbersSaved => {
                self.window.leaving_mut().numbers_saved = true;
                return out;
            }
        };
        let closing = matches!(change, LeaveChange::Closing { .. });
        let unsaved = self.unsaved();
        let mut closes = false;
        if unsaved.is_empty() {
            self.save_all_left(now, &mut out);
            closes = closing && numbers_saved && self.file_saves().all_settled();
            if !closes {
                self.wait_to_leave(why, numbers_saved, now);
            }
        } else {
            let ask = LeaveEffect::AskUnsaved(unsaved, why);
            out.effects.push(Effect::Leave(ask));
        }
        out.reply = closing.then_some(Reply::Closes(closes));
        out
    }

    fn wait_to_leave(&mut self, why: Leave, numbers_saved: bool, now: Instant) {
        let leaving = self.window.leaving_mut();
        leaving.waiting.push((why, now + QUIT_WAIT));
        leaving.numbers_saved = numbers_saved;
    }

    /// Ends tern once all is saved or was waited for long enough. A write that failed is over
    /// too.
    pub(super) fn follow_leaving(&mut self, now: Instant, out: &mut Out) {
        if self.window.leaving().waiting.is_empty() {
            return;
        }
        let is_saved = self.window.leaving().numbers_saved && self.file_saves().all_settled();
        let waiting = &mut self.window.leaving_mut().waiting;
        let over = waiting.extract_if(.., |(_, until)| is_saved || *until <= now);
        for (why, _) in over.collect::<Vec<_>>() {
            // Edits that could not be saved, as those of a file that changed on disk, are not
            // let go of without asking again.
            let unsaved = self.unsaved();
            out.effects.push(Effect::Leave(match unsaved.is_empty() {
                true => LeaveEffect::Leave(why),
                false => LeaveEffect::AskUnsaved(unsaved, why),
            }));
        }
    }
}
