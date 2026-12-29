use super::*;

fn target() -> SaveTarget {
    SaveTarget::of_read("ws://a", "/r", "a.rs", false, false).unwrap()
}

/// The file read as "as left", then edited to "edited", with auto save off.
fn edited() -> FileSaves<()> {
    let mut saves = FileSaves::default();
    assert!(!saves.read(&target(), "as left", false));
    assert!(saves.edited(&target(), "edited".into(), Instant::now(), || Some(())));
    saves
}

/// The write a save asked for now, with auto save off.
fn save(saves: &mut FileSaves<()>) -> Write {
    assert!(saves.flush(&target()));
    match saves.next(&target(), Instant::now(), false) {
        Some(Step::Write(write)) => write,
        other => panic!("expected a write, got {other:?}"),
    }
}

fn read(contents: &str, truncated: bool) -> Result<ReadFileResult, RpcError> {
    Ok(ReadFileResult {
        relative_path: "a.rs".into(),
        contents: contents.into(),
        truncated,
        read_only: false,
    })
}

/// A refresh that asked for the file at `asked` and read `contents`.
fn refresh(saves: &mut FileSaves<()>, asked: Asked, contents: &str, auto_save: bool) -> Refreshed {
    let read = read(contents, false).unwrap();
    saves.refreshed(&target(), asked, &read, auto_save)
}

#[test]
fn a_save_asks_unless_the_file_on_disk_is_as_tern_left_it() {
    let seen = fingerprint("as left");
    let on_disk = |read| changed_since(seen, read).map_err(|error| error.to_string());
    assert_eq!(on_disk(read("as left", false)), Ok(None));
    assert_eq!(
        on_disk(read("changed", false)),
        Ok(Some(Newer::Text("changed".into())))
    );
    // Grown past what the server reads whole, or turned binary, gone
    // or locked: it cannot be compared, so it is not replaced without
    // asking.
    assert_eq!(on_disk(read("as left", true)), Ok(Some(Newer::Unknown)));
    let refused = RpcError::Failed(serde_json::json!({ "failure": "binary_file" }));
    assert_eq!(on_disk(Err(refused)), Ok(Some(Newer::Unknown)));
    // No answer: the save fails and says why, rather than writing.
    assert_eq!(
        on_disk(Err(RpcError::Interrupted)),
        Err(RpcError::Interrupted.to_string())
    );
}

#[test]
fn a_file_tern_cannot_compare_stays_checked_after_reload_or_overwrite() {
    let seen = Some(fingerprint("as left"));
    let mut saves = edited();
    let write = save(&mut saves);
    assert_eq!(write.seen, seen);
    assert!(saves.changed(&target(), write.revision, Newer::Unknown, "changed".into()));

    // Reload lets the edits go but keeps what tern last saw, so a save from
    // another tab of the file asks again.
    assert_eq!(saves.reload(&target()), Some(Newer::Unknown));
    assert!(!saves.pending(&target()));
    assert!(saves.edited(&target(), "edited again".into(), Instant::now(), || None));
    let write = save(&mut saves);
    assert_eq!(write.seen, seen);
    assert!(saves.changed(&target(), write.revision, Newer::Unknown, "changed".into()));

    // Overwrite skips the check for its one write only.
    assert!(saves.overwrite(&target()));
    let write = save(&mut saves);
    assert_eq!(write.seen, None);
    assert!(saves.written(&target(), write.revision, Err("disk full".into())));
    assert_eq!(save(&mut saves).seen, seen);
}

#[test]
fn a_file_overwritten_is_checked_against_what_the_user_saw() {
    let mut saves = edited();
    let write = save(&mut saves);
    let newer = Newer::Text("changed".into());
    assert!(saves.changed(&target(), write.revision, newer, "changed".into()));
    assert!(saves.standing(&target()).changed_on_disk);
    assert!(saves.overwrite(&target()));
    assert_eq!(save(&mut saves).seen, Some(fingerprint("changed")));
}

#[test]
fn a_file_shown_as_it_is_on_disk_has_nothing_to_save() {
    let mut saves = edited();
    let write = save(&mut saves);
    let newer = Newer::Text("changed".into());
    assert!(saves.changed(&target(), write.revision, newer.clone(), "changed".into()));
    assert_eq!(saves.reload(&target()), Some(newer));
    assert_eq!(
        saves.next(&target(), Instant::now(), false),
        Some(Step::Done)
    );
    // The editor reports the text it was given.
    assert!(!saves.edited(&target(), "changed".into(), Instant::now(), || Some(())));
    assert!(saves.targets().is_empty());
}

#[test]
fn a_refresh_shows_the_file_when_no_edits_wait() {
    let mut saves = FileSaves::<()>::default();
    saves.read(&target(), "as left", false);
    let asked = saves.asked(&target());
    assert_eq!(
        refresh(&mut saves, asked, "changed", false),
        Refreshed::Show
    );
    // What it showed is no edit, and a save compares with it from now on.
    assert!(!saves.edited(&target(), "changed".into(), Instant::now(), || Some(())));
    assert!(saves.edited(&target(), "edited".into(), Instant::now(), || Some(())));
    assert_eq!(save(&mut saves).seen, Some(fingerprint("changed")));
}

#[test]
fn a_refresh_keeps_edits_not_saved_and_asks_once_the_file_changed() {
    let mut saves = edited();
    let asked = saves.asked(&target());
    assert_eq!(
        refresh(&mut saves, asked, "as left", false),
        Refreshed::KeepEdits
    );
    let standing = saves.standing(&target());
    assert_eq!(standing.unconfirmed, Some("edited"));
    assert!(!standing.changed_on_disk);

    assert_eq!(
        refresh(&mut saves, asked, "changed", false),
        Refreshed::KeepEdits
    );
    let standing = saves.standing(&target());
    assert_eq!(standing.unconfirmed, Some("edited"));
    assert!(standing.changed_on_disk);

    // Changed once more, what the user can reload is the newest.
    refresh(&mut saves, asked, "changed twice", false);
    assert_eq!(
        saves.reload(&target()),
        Some(Newer::Text("changed twice".into()))
    );
}

#[test]
fn a_refresh_cannot_compare_edits_with_a_file_cut_short() {
    let mut saves = edited();
    let asked = saves.asked(&target());
    let cut = read("as left", true).unwrap();
    assert_eq!(
        saves.refreshed(&target(), asked, &cut, false),
        Refreshed::KeepEdits
    );
    assert_eq!(saves.reload(&target()), Some(Newer::Unknown));
}

#[test]
fn a_refresh_takes_the_choice_back_once_the_file_is_as_tern_left_it() {
    let mut saves = edited();
    let write = save(&mut saves);
    let newer = Newer::Text("changed".into());
    assert!(saves.changed(&target(), write.revision, newer, "changed".into()));
    let asked = saves.asked(&target());
    refresh(&mut saves, asked, "as left", false);
    let standing = saves.standing(&target());
    assert_eq!(standing.unconfirmed, Some("edited"));
    assert!(!standing.changed_on_disk);
    assert_eq!(standing.failure, None);
    // The save the change stopped is not sent unasked.
    assert_eq!(
        saves.next(&target(), Instant::now(), false),
        Some(Step::Idle)
    );
}

#[test]
fn a_refresh_reads_again_when_a_write_or_a_reload_overtook_it() {
    // Typed and written while the read was out: the read may hold the text
    // from before, which must not replace what the user typed.
    let mut saves = FileSaves::<()>::default();
    saves.read(&target(), "as left", true);
    let asked = saves.asked(&target());
    assert!(saves.edited(&target(), "typed".into(), Instant::now(), || Some(())));
    let write = save(&mut saves);
    assert!(saves.writing(&target()));
    assert!(saves.written(&target(), write.revision, Ok(write.mark)));
    assert!(!saves.writing(&target()));
    assert_eq!(
        refresh(&mut saves, asked, "as left", true),
        Refreshed::ReadAgain
    );
    let asked = saves.asked(&target());
    assert_eq!(refresh(&mut saves, asked, "typed", true), Refreshed::Show);

    // The user let the edits go while the read was out.
    let mut saves = edited();
    let asked = saves.asked(&target());
    assert!(saves.discard(&target()));
    assert_eq!(
        refresh(&mut saves, asked, "as left", false),
        Refreshed::ReadAgain
    );
}

#[test]
fn with_auto_save_on_edits_typed_during_a_refresh_stay_and_are_written() {
    let mut saves = FileSaves::<()>::default();
    saves.read(&target(), "as left", true);
    let asked = saves.asked(&target());
    assert!(saves.edited(&target(), "typed".into(), Instant::now(), || Some(())));
    assert_eq!(
        refresh(&mut saves, asked, "changed", true),
        Refreshed::KeepEdits
    );
    let standing = saves.standing(&target());
    assert_eq!(standing.unconfirmed, Some("typed"));
    assert!(!standing.changed_on_disk);
}

#[test]
fn a_refresh_leaves_a_choice_open_after_auto_save_is_turned_on() {
    let mut saves = edited();
    let write = save(&mut saves);
    let newer = Newer::Text("changed".into());
    assert!(saves.changed(&target(), write.revision, newer, "changed".into()));
    let asked = saves.asked(&target());
    assert_eq!(
        refresh(&mut saves, asked, "changed twice", true),
        Refreshed::KeepEdits
    );
    assert!(saves.standing(&target()).changed_on_disk);
    assert_eq!(
        saves.next(&target(), Instant::now(), true),
        Some(Step::Idle)
    );
}
