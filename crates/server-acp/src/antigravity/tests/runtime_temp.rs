//! Ported from upstream's `AntigravitySessionFiles.test.ts`: the runtime temp folder's sweep.

use std::fs;
use std::io;

use crate::antigravity::native::paths::read_dir_names;
use crate::antigravity::native::runtime_temp::{retire_runtime_temp_dirs, retire_with};

#[test]
fn moves_leftovers_aside_at_once_and_deletes_them_plus_older_retirees_later() {
    let parent = tempfile::tempdir().unwrap();
    let runtime_temp = parent.path().join("abc123");
    let orphan = runtime_temp.join("run-orphan").join("_MEI123");
    fs::create_dir_all(&orphan).unwrap();
    fs::write(orphan.join("payload.bin"), "stale").unwrap();
    fs::create_dir_all(parent.path().join("abc123.old-unfinished").join("runtime")).unwrap();
    fs::create_dir(parent.path().join("other-instance")).unwrap();

    let retired = retire_runtime_temp_dirs(&runtime_temp);
    assert!(!runtime_temp.exists());
    let retirees: Vec<String> = read_dir_names(parent.path())
        .unwrap()
        .into_iter()
        .filter(|entry| entry.starts_with("abc123.old-"))
        .collect();
    assert_eq!(retirees.len(), 2);

    retired.remove();
    assert_eq!(read_dir_names(parent.path()).unwrap(), ["other-instance"]);
}

#[test]
fn deletes_leftovers_inline_when_they_cannot_be_moved_aside() {
    let parent = tempfile::tempdir().unwrap();
    let runtime_temp = parent.path().join("abc123");
    fs::create_dir_all(runtime_temp.join("run-orphan")).unwrap();
    // As on a full disk.
    let retired = retire_with(&runtime_temp, |_, _| Err(io::Error::other("ENOSPC")));
    assert!(!runtime_temp.exists());
    retired.remove();
    assert!(read_dir_names(parent.path()).unwrap().is_empty());
}
