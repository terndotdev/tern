//! What tern decided about switching Claude accounts on its own, so a
//! switch that did not happen can be traced later: each switch, each wait
//! and why, giving up a wait, and what held a switch back. It lives in
//! `claude-switch.log` in tern's folder. Past [`MAX_BYTES`] it moves to
//! `claude-switch.log.1`, replacing the one before, so it stays small.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::PathBuf;

use jiff::Timestamp;
use tern_core::dirs;

/// How long the log grows before it starts over, keeping one older file.
const MAX_BYTES: u64 = 256 * 1024;

fn path() -> Option<PathBuf> {
    Some(dirs::data()?.join("claude-switch.log"))
}

/// Writes the decision `line`, stamped with the time.
pub fn write(line: &str) {
    let Some(path) = path() else {
        return;
    };
    if let Some(folder) = path.parent() {
        let _ = fs::create_dir_all(folder);
    }
    if fs::metadata(&path).is_ok_and(|meta| meta.len() >= MAX_BYTES) {
        let _ = fs::rename(&path, path.with_extension("log.1"));
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{} {line}", Timestamp::now());
    }
}
