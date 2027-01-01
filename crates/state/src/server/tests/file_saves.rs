//! Where the edits of files go and when, whatever the window and its servers do meanwhile.

use tern_conversation::file_save::{DEBOUNCE, SaveTarget};
use tern_conversation::file_saves::Newer;
use tern_protocol::ids::ThreadId;

use super::super::super::file_saves::FINISH_WAIT;
use super::super::super::{LeftUnsavedChange, SaveChange, SaveEffect, WriteRequest, Wrote};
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
        Effect::Save(SaveEffect::Ended {
            target,
            written: true,
        }),
    ] = &ended.effects[..]
    else {
        panic!("{:?}", ended.effects);
    };
    assert_eq!(target, &one);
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

impl Window {
    /// The user removes the server at `origin`, whether or not it is on screen. Gives what
    /// both steps ask for.
    fn remove(&mut self, origin: &str) -> Vec<WriteRequest> {
        let mut sent = Vec::new();
        if self.state.servers().is_active(&key(origin)) {
            sent = writes(self.take(Input::ServerLeft));
        }
        let before = told(self).len();
        sent.extend(writes(self.take(Input::ServerDropped(key(origin)))));
        // What is on its way may be written yet.
        assert_eq!(told(self).len(), before);
        sent
    }
}

/// The files that the user is told a server went without, by their paths.
fn told(window: &Window) -> Vec<&str> {
    let left = window.state.left_unsaved().into_iter();
    let files = left.flat_map(|left| left.files());
    files.map(|file| file.relative_path.as_str()).collect()
}

fn interrupted() -> Result<Wrote, String> {
    Err("Interrupted".into())
}

#[test]
fn a_removed_server_keeps_its_connection_until_its_files_are_written() {
    let (mut window, home) = window();
    let one = file(HOME, "one.rs");
    window.edit(&one, "a");
    let first = write(window.wake_after(DEBOUNCE));
    window.edit(&one, "b");
    assert!(window.remove(HOME).is_empty());
    let open = window.state.open();
    assert!(open.connected.is_empty() && !window.state.servers().contains(&key(HOME)));
    assert_eq!(open.finishing, [home]);

    // What was typed behind the write follows over the same connection.
    let behind = write(window.end_write(first, Ok(Wrote::Written)));
    assert_eq!((behind.server, behind.contents.as_str()), (home, "b"));
    assert_eq!(window.state.open().finishing, [home]);
    window.end_write(behind, Ok(Wrote::Written));
    assert!(window.state.open().finishing.is_empty());
    assert!(window.state.left_unsaved().is_none());
    assert!(window.state.file_saves().targets().is_empty());

    // With nothing to write it goes at once.
    window.follow(AWAY, "token");
    assert!(window.remove(AWAY).is_empty());
    assert!(window.state.open().finishing.is_empty());
}

#[test]
fn a_server_removed_off_screen_gets_what_waited_for_the_pause() {
    let (mut window, _) = window();
    let away = window.follow(AWAY, "away");
    window.edit(&file(AWAY, "one.rs"), "a");
    window.edit(&file(HOME, "one.rs"), "b");
    let sent = window.remove(AWAY);
    let [sent] = &sent[..] else {
        panic!("only the file of the server that goes is written");
    };
    assert_eq!((sent.server, sent.contents.as_str()), (away, "a"));
    assert_eq!(window.state.open().finishing, [away]);
}

#[test]
fn a_removed_server_that_does_not_answer_is_waited_for_no_longer_than_that() {
    let (mut window, home) = window();
    let [one, two] = [file(HOME, "one.rs"), file(HOME, "two.rs")];
    window.edit(&one, "a");
    let first = write(window.wake_after(DEBOUNCE));
    window.edit(&one, "b");
    window.edit(&two, "c");
    let second = window.remove(HOME).pop().unwrap();
    let removed = window.now;
    assert_eq!(second.target, two);

    window.wake_after(FINISH_WAIT / 2);
    assert_eq!(window.state.wakes().earliest(), removed + FINISH_WAIT);
    assert_eq!(window.state.open().finishing, [home]);
    window.now = removed + FINISH_WAIT;
    window.wake_after(Duration::ZERO);
    assert!(window.state.open().finishing.is_empty());
    assert!(window.state.wakes().earliest() > window.now);

    // The writes end with the connection, and so does the last of what waited behind one.
    window.end_write(second, interrupted());
    assert!(told(&window).is_empty());
    let behind = write(window.end_write(first, interrupted()));
    window.end_write(behind, interrupted());
    assert_eq!(told(&window), ["one.rs", "two.rs"]);
    // They are there for when the server is.
    assert_eq!(window.waiting(&one), Some("b"));
    let again = window.follow(HOME, "again");
    let save = write(window.save(SaveChange::Save(one)));
    assert_eq!((save.server, save.contents.as_str()), (again, "b"));
}

#[test]
fn a_removed_server_that_refuses_an_edit_goes_with_a_word() {
    let (mut window, _) = window();
    window.edit(&file(HOME, "one.rs"), "a");
    window.edit(&file(HOME, "two.rs"), "b");
    let mut sent = window.remove(HOME);
    let refused = sent.pop().unwrap();
    let name = refused.target.file_name().to_owned();
    window.end_write(refused, Err("The disk is full.".into()));
    assert!(told(&window).is_empty());
    window.end_write(sent.pop().unwrap(), Ok(Wrote::Written));
    assert_eq!(told(&window), [name.as_str()]);
    assert!(window.state.open().finishing.is_empty());
}

#[test]
fn a_server_paired_again_does_not_take_the_write_of_the_connection_before() {
    for (is_written, behind) in [(true, true), (false, true), (true, false), (false, false)] {
        let (mut window, home) = window();
        let one = file(HOME, "one.rs");
        window.edit(&one, "a");
        let first = write(window.wake_after(DEBOUNCE));
        window.remove(HOME);
        let again = window.follow(HOME, "again");
        window.take(Input::ServerShown(key(HOME)));
        window.link(again, Link::Connected);
        let open = window.state.open();
        assert_eq!((open.connected, open.finishing), (vec![again], vec![home]));
        if behind {
            window.edit(&one, "b");
            assert!(writes(window.wake_after(DEBOUNCE)).is_empty());
        }

        let result = match is_written {
            true => Ok(Wrote::Written),
            false => interrupted(),
        };
        let ended = window.end_write(first, result);
        let open = window.state.open();
        assert_eq!((open.connected, open.finishing), (vec![again], vec![]));
        // What was typed since goes to the server that is there now, which holds all of it.
        let is_told = !is_written && !behind;
        assert_eq!(told(&window), if is_told { vec!["one.rs"] } else { vec![] });
        let sent: Vec<_> = writes(ended).iter().map(|write| write.server).collect();
        assert_eq!(sent, if behind { vec![again] } else { vec![] });
    }
}

#[test]
fn a_server_removed_again_stays_for_an_edit_behind_a_write_of_the_connection_before() {
    for is_written in [true, false] {
        let (mut window, home) = window();
        let one = file(HOME, "one.rs");
        window.edit(&one, "a");
        let first = window.remove(HOME).pop().unwrap();
        let again = window.follow(HOME, "again");
        window.edit(&one, "b");
        assert!(window.remove(HOME).is_empty());
        assert_eq!(window.state.open().finishing, [home, again]);

        let behind = write(window.end_write(first, Ok(Wrote::Written)));
        assert_eq!((behind.server, behind.contents.as_str()), (again, "b"));
        assert_eq!(window.state.open().finishing, [again]);
        let (result, left) = match is_written {
            true => (Ok(Wrote::Written), vec![]),
            false => (interrupted(), vec!["one.rs"]),
        };
        window.end_write(behind, result);
        assert_eq!(told(&window), left);
        assert!(window.state.open().finishing.is_empty());
    }
}

#[test]
fn a_file_that_two_removed_connections_leave_is_told_of_once() {
    let (mut window, _) = window();
    let one = file(HOME, "one.rs");
    window.edit(&one, "a");
    let first = window.remove(HOME).pop().unwrap();
    window.follow(HOME, "again");
    window.remove(HOME);
    window.end_write(first, interrupted());
    assert_eq!(told(&window), ["one.rs"]);
}

#[test]
fn servers_removed_one_after_another_are_each_waited_for() {
    let (mut window, home) = window();
    let away = window.follow(AWAY, "away");
    window.edit(&file(HOME, "one.rs"), "a");
    let first = window.remove(HOME).pop().unwrap();
    window.now += FINISH_WAIT / 2;
    window.edit(&file(AWAY, "two.rs"), "b");
    let second = window.remove(AWAY).pop().unwrap();
    assert_eq!(window.state.open().finishing, [home, away]);
    window.wake_after(FINISH_WAIT / 2);
    assert_eq!(window.state.open().finishing, [away]);
    window.end_write(first, interrupted());
    assert_eq!(told(&window), ["one.rs"]);
    window.end_write(second, Ok(Wrote::Written));
    assert_eq!(told(&window), ["one.rs"]);
    assert!(window.state.open().finishing.is_empty());
}

#[test]
fn edits_that_the_user_let_go_are_not_told_of_as_their_server_goes() {
    let (mut window, home) = window();
    window.save(SaveChange::AutoSave(false));
    let one = file(HOME, "one.rs");
    window.edit(&one, "a");
    let first = write(window.save(SaveChange::Save(one.clone())));
    window.edit(&one, "b");
    window.save(SaveChange::Discard(one));
    assert!(window.remove(HOME).is_empty());
    assert_eq!(window.state.open().finishing, [home]);
    window.end_write(first, interrupted());
    assert!(window.state.left_unsaved().is_none());
    assert!(window.state.open().finishing.is_empty());
}

/// Has the server at `origin` go without a question, as when it rejects the session, with
/// nothing on its way there.
fn drop_server(window: &mut Window, origin: &str) {
    if window.state.servers().is_active(&key(origin)) {
        window.take(Input::ServerLeft);
    }
    let dropped = window.take(Input::ServerDropped(key(origin)));
    assert!(writes(dropped).is_empty());
    // Nothing is waited for.
    assert!(window.state.open().finishing.is_empty());
}

#[test]
fn edits_that_a_server_goes_without_are_told_of_though_nothing_is_written_there() {
    for origin in [HOME, AWAY] {
        let (mut window, _) = window();
        window.follow(AWAY, "away");
        window.save(SaveChange::AutoSave(false));
        let one = file(origin, "one.rs");
        window.edit(&one, "a");
        window.edit(&file(origin, "two.rs"), "b");
        // One of another server is not about this.
        let other = if origin == HOME { AWAY } else { HOME };
        window.edit(&file(other, "three.rs"), "c");
        drop_server(&mut window, origin);
        assert_eq!(told(&window), ["one.rs", "two.rs"]);
        assert_eq!(window.waiting(&one), Some("a"));
    }
}

#[test]
fn an_edit_of_a_file_that_changed_on_disk_is_told_of_and_not_written_as_its_server_goes() {
    for auto_save in [false, true] {
        let (mut window, _) = window();
        window.follow(AWAY, "away");
        window.save(SaveChange::AutoSave(false));
        let one = file(AWAY, "one.rs");
        window.save(SaveChange::Read(one.clone(), "before".into()));
        window.edit(&one, "a");
        let save = write(window.save(SaveChange::Save(one.clone())));
        let changed = Wrote::Changed {
            newer: Newer::Text("theirs".into()),
            why: "It changed on disk.".into(),
        };
        window.end_write(save, Ok(changed));
        // The user still has to choose, also with auto save on.
        window.save(SaveChange::AutoSave(auto_save));
        drop_server(&mut window, AWAY);
        assert_eq!(told(&window), ["one.rs"], "auto save: {auto_save}");
    }
}

#[test]
fn a_server_goes_without_a_word_where_nothing_is_left_to_save() {
    let (mut window, _) = window();
    window.save(SaveChange::AutoSave(false));
    let [one, two] = [file(HOME, "one.rs"), file(HOME, "two.rs")];
    window.edit(&one, "a");
    let save = write(window.save(SaveChange::Save(one)));
    window.end_write(save, Ok(Wrote::Written));
    // The user chose not to save it.
    window.edit(&two, "b");
    window.save(SaveChange::Discard(two));
    drop_server(&mut window, HOME);
    assert!(window.state.left_unsaved().is_none());
}

#[test]
fn edits_that_nobody_saves_are_told_of_with_the_last_write_of_their_server() {
    let (mut window, home) = window();
    window.save(SaveChange::AutoSave(false));
    let one = file(HOME, "one.rs");
    window.edit(&one, "a");
    window.edit(&file(HOME, "two.rs"), "b");
    let save = write(window.save(SaveChange::Save(one)));
    assert!(window.remove(HOME).is_empty());
    assert_eq!(window.state.open().finishing, [home]);
    window.end_write(save, Ok(Wrote::Written));
    assert_eq!(told(&window), ["two.rs"]);
}

#[test]
fn edits_stay_without_a_word_as_their_server_is_paired_again() {
    let (mut window, _) = window();
    window.save(SaveChange::AutoSave(false));
    window.edit(&file(HOME, "one.rs"), "a");
    window.take(Input::ServerLeft);
    window.follow(HOME, "again");
    assert!(window.state.left_unsaved().is_none());
}

/// A window whose two servers each have an edit that nothing saves.
fn with_edits_on_both() -> Window {
    let (mut window, _) = window();
    window.follow(AWAY, "away");
    window.save(SaveChange::AutoSave(false));
    window.edit(&file(HOME, "one.rs"), "a");
    window.edit(&file(AWAY, "two.rs"), "b");
    window
}

#[test]
fn files_of_servers_that_go_one_after_the_other_are_told_of_together_and_folded() {
    let mut window = with_edits_on_both();
    drop_server(&mut window, AWAY);
    let is_open = |window: &Window| window.state.left_unsaved().unwrap().is_open();
    assert!(!is_open(&window));
    window.take(Input::LeftUnsaved(LeftUnsavedChange::Open(true)));
    assert!(is_open(&window));
    drop_server(&mut window, HOME);
    assert_eq!(told(&window), ["two.rs", "one.rs"]);
    assert!(!is_open(&window));

    window.take(Input::LeftUnsaved(LeftUnsavedChange::Open(true)));
    window.take(Input::LeftUnsaved(LeftUnsavedChange::PutAway));
    assert!(window.state.left_unsaved().is_none());
}

#[test]
fn a_file_is_told_of_until_its_edits_are_saved_or_let_go() {
    let mut window = with_edits_on_both();
    drop_server(&mut window, AWAY);
    drop_server(&mut window, HOME);
    window.follow(HOME, "again");
    let save = write(window.save(SaveChange::Save(file(HOME, "one.rs"))));
    assert_eq!(told(&window), ["two.rs", "one.rs"]);
    window.end_write(save, Ok(Wrote::Written));
    assert_eq!(told(&window), ["two.rs"]);
    window.save(SaveChange::Discard(file(AWAY, "two.rs")));
    assert!(window.state.left_unsaved().is_none());
}
