//! Where the edits of files go and when, whatever the window and its servers do meanwhile.

use tern_conversation::file_save::{DEBOUNCE, SaveTarget};
use tern_protocol::ids::ThreadId;

use super::super::super::{SaveChange, SaveEffect, WriteRequest, Wrote};
use super::*;

fn file(origin: &str, path: &str) -> SaveTarget {
    SaveTarget {
        server: origin.into(),
        cwd: "/project".into(),
        relative_path: path.into(),
    }
}

/// The writes that `out` asks for.
fn writes(out: Out) -> Vec<WriteRequest> {
    let requests = out.requests.into_iter();
    let writes = requests.filter_map(|request| {
        let Request::WriteFile(write) = request else {
            return None;
        };
        Some(write)
    });
    writes.collect()
}

/// The one write that `out` asks for.
#[track_caller]
fn write(out: Out) -> WriteRequest {
    let mut writes = writes(out);
    assert_eq!(writes.len(), 1);
    writes.remove(0)
}

/// A window on `HOME`, which it follows as the second one says.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(home, Link::Connected);
    (window, home)
}

impl Window {
    fn save(&mut self, change: SaveChange) -> Out {
        self.take(Input::Saves(change))
    }

    fn edit(&mut self, target: &SaveTarget, text: &str) -> Out {
        self.save(SaveChange::Edited(target.clone(), text.into()))
    }

    /// Lets `time` pass and has the window wake.
    fn wake_after(&mut self, time: Duration) -> Out {
        self.now += time;
        self.take(Input::Woke(Timestamp::UNIX_EPOCH))
    }

    fn end_write(&mut self, write: WriteRequest, result: Result<Wrote, String>) -> Out {
        let answer = write.ticket.answer(result);
        self.save(SaveChange::Answered(write.target, answer))
    }

    fn waiting(&self, target: &SaveTarget) -> Option<&str> {
        self.state.file_saves().standing(target).unconfirmed
    }
}

#[test]
fn an_edit_is_written_as_the_window_wakes_after_the_pause() {
    let (mut window, home) = window();
    let one = file(HOME, "one.rs");
    let half = DEBOUNCE / 2;
    assert!(writes(window.edit(&one, "a")).is_empty());
    assert_eq!(window.state.wakes().earliest(), window.now + DEBOUNCE);
    window.now += half;
    assert!(writes(window.edit(&one, "ab")).is_empty());
    // Typing on puts it off.
    assert!(writes(window.wake_after(half)).is_empty());
    assert_eq!(window.state.wakes().earliest(), window.now + half);

    let first = write(window.wake_after(half));
    assert_eq!((first.server, &first.target), (home, &one));
    assert_eq!((first.contents.as_str(), first.seen), ("ab", None));
    assert!(window.state.wakes().earliest() > window.now);
    // One write at a time, and nothing wakes for what waits behind it.
    window.edit(&one, "abc");
    assert!(writes(window.wake_after(DEBOUNCE)).is_empty());
    let next = write(window.end_write(first, Ok(Wrote::Written)));
    assert_eq!(next.contents, "abc");
    let ended = window.end_write(next, Ok(Wrote::Written));
    let [
        Effect::Save(SaveEffect::Ended { written: true, .. }),
        Effect::Save(SaveEffect::Done(done)),
    ] = &ended.effects[..]
    else {
        panic!("{:?}", ended.effects);
    };
    assert_eq!(done, &one);
    assert!(window.state.file_saves().targets().is_empty());
}

#[test]
fn every_edit_is_sent_before_the_server_it_is_for_goes() {
    let (mut window, home) = window();
    window.follow(AWAY, "away");
    let files = [file(HOME, "one.rs"), file(HOME, "two.rs")];
    for file in &files {
        window.edit(file, "typed");
    }
    // Removing the server on screen first has the window leave it.
    let mut sent = writes(window.take(Input::ServerLeft));
    sent.sort_by(|a, b| a.target.relative_path.cmp(&b.target.relative_path));
    let to: Vec<_> = sent
        .iter()
        .map(|write| (write.server, &write.target))
        .collect();
    assert_eq!(to, [(home, &files[0]), (home, &files[1])]);
    let late = window.take(Input::ServerDropped(key(HOME)));
    assert!(writes(late).is_empty());

    // The answers still count, and one that failed is kept for when the server is back.
    let failed = sent.pop().unwrap();
    window.end_write(sent.pop().unwrap(), Ok(Wrote::Written));
    window.end_write(failed, Err("Interrupted".into()));
    assert_eq!(window.waiting(&files[0]), None);
    assert_eq!(window.waiting(&files[1]), Some("typed"));
    let again = window.follow(HOME, "again");
    let save = SaveChange::Save(files[1].clone());
    assert_eq!(write(window.save(save)).server, again);
}

#[test]
fn files_of_the_same_path_on_two_servers_are_two_files() {
    let (mut window, home) = window();
    let away = window.follow(AWAY, "away");
    let (here, there) = (file(HOME, "one.rs"), file(AWAY, "one.rs"));
    window.edit(&here, "here");
    window.edit(&there, "there");
    let mut sent = writes(window.wake_after(DEBOUNCE));
    sent.sort_by_key(|write| write.server != home);
    let [first, second] = &sent[..] else {
        panic!("each has a write");
    };
    assert_eq!((first.server, first.contents.as_str()), (home, "here"));
    assert_eq!((second.server, second.contents.as_str()), (away, "there"));
    let second = sent.pop().unwrap();
    window.end_write(second, Ok(Wrote::Written));
    assert_eq!(window.waiting(&there), None);
    assert_eq!(window.waiting(&here), Some("here"));
    // An answer to a write of another file says nothing of this one.
    let first = sent.pop().unwrap();
    let mixed = SaveChange::Answered(there.clone(), first.ticket.answer(Ok(Wrote::Written)));
    assert!(window.save(mixed).effects.is_empty());
    assert_eq!(window.waiting(&here), Some("here"));
}

#[test]
fn edits_behind_a_write_go_by_the_last_connection_there_is() {
    let (mut window, _) = window();
    let one = file(HOME, "one.rs");
    window.edit(&one, "a");
    let first = write(window.wake_after(DEBOUNCE));
    window.edit(&one, "b");
    window.take(Input::ServerLeft);
    window.follow(HOME, "second");
    window.take(Input::ServerLeft);
    let third = window.follow(HOME, "third");
    assert_eq!(window.waiting(&one), Some("b"));
    // The first connection ended with the write.
    let next = write(window.end_write(first, Err("Interrupted".into())));
    assert_eq!((next.server, next.contents.as_str()), (third, "b"));
    window.end_write(next, Ok(Wrote::Written));
    assert_eq!(window.waiting(&one), None);
}

#[test]
fn an_edit_that_was_refused_waits_for_the_user_also_on_another_connection() {
    let (mut window, _) = window();
    let one = file(HOME, "one.rs");
    window.edit(&one, "a");
    let refused = write(window.wake_after(DEBOUNCE));
    window.end_write(refused, Err("The disk is full.".into()));
    let again = window.follow(HOME, "again");
    window.link(again, Link::Connected);
    assert!(writes(window.wake_after(DEBOUNCE)).is_empty());
    let standing = window.state.file_saves().standing(&one);
    assert_eq!(standing.failure, Some("The disk is full."));
    let sent = write(window.save(SaveChange::Save(one.clone())));
    assert_eq!((sent.server, sent.contents.as_str()), (again, "a"));
}

#[test]
fn with_auto_save_off_only_the_user_writes_an_edit() {
    let (mut window, home) = window();
    window.shell(home, rows("idle"));
    let one = file(HOME, "one.rs");
    window.edit(&one, "a");
    window.save(SaveChange::AutoSave(false));
    assert!(writes(window.wake_after(DEBOUNCE)).is_empty());
    let leaves = [
        Input::Saves(SaveChange::TabLeft(one.clone())),
        Input::Select(Some(ThreadId("a".into()))),
        Input::Saves(SaveChange::Ending),
        Input::ServerLeft,
    ];
    for leave in leaves {
        assert!(writes(window.take(leave)).is_empty());
        assert_eq!(window.waiting(&one), Some("a"));
    }
    // It goes as auto save comes on, and not again as the preferences say so once more.
    let sent = writes(window.save(SaveChange::AutoSave(true)));
    assert_eq!(sent.len(), 1);
    assert!(writes(window.save(SaveChange::AutoSave(true))).is_empty());
}

#[test]
fn an_end_that_nobody_was_asked_about_takes_every_edit() {
    let (mut window, home) = window();
    let away = window.follow(AWAY, "away");
    window.save(SaveChange::AutoSave(false));
    let files = [file(HOME, "one.rs"), file(AWAY, "two.rs")];
    for file in &files {
        window.edit(file, "typed");
    }
    let mut last = window.state.last_writes(window.now);
    last.sort_by(|a, b| a.1.relative_path.cmp(&b.1.relative_path));
    let [one, two] = files;
    let expected = [(home, one, "typed".into()), (away, two, "typed".into())];
    assert_eq!(last, expected);
}
