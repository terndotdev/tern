//! When tern ends after it was asked to, and what the user is asked first.

use super::super::super::super::{Effect, Leave, LeaveChange, LeaveEffect, QUIT_WAIT, Reply};
use super::*;

const EACH: [Leave; 3] = [Leave::Quit, Leave::Restart, Leave::Update];

/// What tern ends for by `out`.
fn left(out: &Out) -> Vec<Leave> {
    let effects = out.effects.iter();
    let left = effects.filter_map(|effect| {
        let Effect::Leave(LeaveEffect::Leave(why)) = effect else {
            return None;
        };
        Some(*why)
    });
    left.collect()
}

/// The files that the user is asked about by `out` before it does.
fn asked(out: &Out) -> Vec<(Vec<SaveTarget>, Leave)> {
    let effects = out.effects.iter();
    let asked = effects.filter_map(|effect| {
        let Effect::Leave(LeaveEffect::AskUnsaved(files, why)) = effect else {
            return None;
        };
        Some((files.clone(), *why))
    });
    asked.collect()
}

impl Window {
    fn leave(&mut self, why: Leave, numbers_saved: bool) -> Out {
        self.take(Input::Leave(LeaveChange::Asked { why, numbers_saved }))
    }

    fn closing(&mut self, numbers_saved: bool) -> Option<Reply> {
        let closing = LeaveChange::Closing { numbers_saved };
        self.take(Input::Leave(closing)).reply
    }
}

#[test]
fn tern_ends_at_once_where_nothing_waits() {
    let (mut window, _) = window();
    for why in EACH {
        assert_eq!(left(&window.leave(why, true)), [why]);
    }
    assert!(matches!(window.closing(true), Some(Reply::Closes(true))));
    // The window closes, and what ends with that is not to be ended again.
    assert!(left(&window.wake_after(QUIT_WAIT)).is_empty());
}

#[test]
fn tern_waits_for_the_files_and_for_the_numbers() {
    let (mut window, _) = window();
    let one = file(HOME, "one.rs");
    for numbers_first in [true, false] {
        window.edit(&one, "a");
        let out = window.leave(Leave::Quit, false);
        assert!(left(&out).is_empty());
        // Without the pause in typing.
        let sent = write(out);
        let numbers = Input::Leave(LeaveChange::NumbersSaved);
        if numbers_first {
            assert!(left(&window.take(numbers)).is_empty());
            let last = window.end_write(sent, Ok(Wrote::Written));
            assert_eq!(left(&last), [Leave::Quit]);
        } else {
            let first = window.end_write(sent, Ok(Wrote::Written));
            assert!(left(&first).is_empty());
            assert_eq!(left(&window.take(numbers)), [Leave::Quit]);
        }
    }
}

#[test]
fn each_time_that_tern_is_to_end_goes_on() {
    let (mut window, _) = window();
    window.edit(&file(HOME, "one.rs"), "a");
    let sent = write(window.leave(Leave::Update, true));
    assert!(left(&window.leave(Leave::Quit, true)).is_empty());
    assert!(matches!(window.closing(true), Some(Reply::Closes(false))));
    let last = window.end_write(sent, Ok(Wrote::Written));
    assert_eq!(left(&last), [Leave::Update, Leave::Quit, Leave::Quit]);
}

#[test]
fn a_write_that_fails_or_gets_no_answer_does_not_hold_tern_back() {
    let (mut window, _) = window();
    let one = file(HOME, "one.rs");
    window.edit(&one, "a");
    let sent = write(window.leave(Leave::Quit, true));
    let refused = window.end_write(sent, Err("The disk is full.".into()));
    assert_eq!(left(&refused), [Leave::Quit]);

    // It is tried once more.
    let _unanswered = write(window.leave(Leave::Restart, true));
    assert!(left(&window.wake_after(QUIT_WAIT / 2)).is_empty());
    assert_eq!(left(&window.wake_after(QUIT_WAIT / 2)), [Leave::Restart]);
}

#[test]
fn with_auto_save_off_the_user_is_asked_first_and_again_about_what_is_left() {
    let (mut window, _) = window();
    let one = file(HOME, "one.rs");
    window.save(SaveChange::AutoSave(false));
    window.edit(&one, "a");
    let asks = || vec![(vec![one.clone()], Leave::Quit)];
    let out = window.leave(Leave::Quit, true);
    assert_eq!((asked(&out), left(&out)), (asks(), vec![]));
    assert!(writes(out).is_empty());
    assert!(matches!(window.closing(true), Some(Reply::Closes(false))));

    let answered = || LeaveChange::Answered {
        why: Leave::Quit,
        numbers_saved: true,
    };
    // The save that the user chose came to nothing.
    let out = window.take(Input::Leave(answered()));
    assert!(left(&out).is_empty());
    let late = window.wake_after(QUIT_WAIT);
    assert_eq!((asked(&late), left(&late)), (asks(), vec![]));

    window.save(SaveChange::Discard(one.clone()));
    let out = window.take(Input::Leave(answered()));
    assert_eq!((asked(&out), left(&out)), (vec![], vec![Leave::Quit]));
}
