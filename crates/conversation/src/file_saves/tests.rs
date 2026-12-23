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
