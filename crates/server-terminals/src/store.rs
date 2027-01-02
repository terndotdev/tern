//! Terminal history files and migration from upstream's earlier names.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::buffer::{History, PersistenceCursor, PersistenceUpdate};
use crate::history::{sequence_end, state_after};
use crate::paths::{history_paths, matches_thread_history_file};

pub struct HistoryStore {
    logs: PathBuf,
    max_bytes: usize,
}

impl HistoryStore {
    pub fn new(logs: impl Into<PathBuf>, max_bytes: usize) -> io::Result<Self> {
        let logs = logs.into();
        fs::create_dir_all(&logs)?;
        Ok(Self { logs, max_bytes })
    }

    /// What is kept of the terminal's output, the last `max_lines` of it.
    pub fn load(&self, thread: &str, terminal: &str, max_lines: usize) -> io::Result<History> {
        let paths = history_paths(&self.logs, thread, terminal);
        for path in &paths {
            if !exists(path)? {
                continue;
            }
            let (raw, truncated) = self.read_tail(path)?;
            let mut history = History::new(max_lines, self.max_bytes);
            history.append(&raw);
            let value = history.value();
            let migrating = path != &paths[0];
            if migrating || truncated || value != raw {
                if let Err(error) = self.replace(&paths[0], &value) {
                    if migrating {
                        return Err(error);
                    }
                    tracing::warn!(%error, "could not compact terminal history");
                } else if migrating && let Err(error) = fs::remove_file(path) {
                    tracing::warn!(%error, "could not remove migrated terminal history");
                }
            }
            return Ok(history);
        }
        Ok(History::new(max_lines, self.max_bytes))
    }

    /// On failure the caller must discard the cursor because an append can partially succeed.
    pub fn persist(
        &self,
        thread: &str,
        terminal: &str,
        history: &History,
        previous: Option<PersistenceCursor>,
    ) -> io::Result<PersistenceCursor> {
        self.write_update(thread, terminal, history.persistence_update(previous))
    }

    /// Writes a precomputed persistence update to disk.
    pub fn write_update(
        &self,
        thread: &str,
        terminal: &str,
        update: PersistenceUpdate,
    ) -> io::Result<PersistenceCursor> {
        if !update.append || !update.data.is_empty() {
            let path = &history_paths(&self.logs, thread, terminal)[0];
            let mut file = OpenOptions::new()
                .create(true)
                .write(true)
                .append(update.append)
                .truncate(!update.append)
                .open(path)?;
            file.write_all(update.data.as_bytes())?;
        }
        Ok(update.cursor)
    }

    pub fn delete(&self, thread: &str, terminal: &str) -> io::Result<()> {
        for path in history_paths(&self.logs, thread, terminal) {
            if exists(&path)? {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    pub fn delete_all_for_thread(&self, thread: &str) -> io::Result<()> {
        let entries = match fs::read_dir(&self.logs) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(name) = name.to_str()
                && matches_thread_history_file(thread, name)
                && let Err(error) = fs::remove_file(entry.path())
            {
                tracing::warn!(thread, %error, "failed to delete terminal history for thread");
            }
        }
        Ok(())
    }

    fn replace(&self, path: &Path, text: &str) -> io::Result<()> {
        let mut temporary = tempfile::Builder::new()
            .prefix(".history-")
            .tempfile_in(&self.logs)?;
        temporary.write_all(text.as_bytes())?;
        temporary.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    fn read_tail(&self, path: &Path) -> io::Result<(String, bool)> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len();
        let offset = size.saturating_sub(self.max_bytes as u64);
        let mut decoder = encoding_rs::UTF_8.new_decoder_without_bom_handling();
        let mut state = 0;
        let mut remaining = offset;
        let mut buffer = vec![0; 64 * 1024];
        while remaining != 0 {
            let limit = remaining.min(buffer.len() as u64) as usize;
            let read = file.read(&mut buffer[..limit])?;
            if read == 0 {
                break;
            }
            remaining -= read as u64;
            let mut decoded = String::with_capacity(read * 3 + 4);
            let (result, consumed, _) =
                decoder.decode_to_string(&buffer[..read], &mut decoded, false);
            if result != encoding_rs::CoderResult::InputEmpty || consumed != read {
                return Err(io::Error::other("terminal history decoder output overflow"));
            }
            state = state_after(state, &decoded);
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut tail = Vec::new();
        file.take(self.max_bytes as u64).read_to_end(&mut tail)?;
        let mut start = 0;
        if offset != 0 {
            while start < tail.len() && tail[start] & 0xc0 == 0x80 {
                start += 1;
            }
        }
        let mut prefix = String::with_capacity(start * 3 + 4);
        let (result, consumed, _) = decoder.decode_to_string(&tail[..start], &mut prefix, true);
        if result != encoding_rs::CoderResult::InputEmpty || consumed != start {
            return Err(io::Error::other("terminal history decoder output overflow"));
        }
        state = state_after(state, &prefix);
        let text = String::from_utf8_lossy(&tail[start..]).into_owned();
        Ok((text[sequence_end(state, &text)..].to_owned(), offset != 0))
    }
}

fn exists(path: &Path) -> io::Result<bool> {
    let Some(name) = path.file_name() else {
        return Ok(false);
    };
    if name.len() <= 143 {
        return path.try_exists();
    }
    for entry in fs::read_dir(path.parent().unwrap_or_else(|| Path::new(".")))? {
        if entry?.file_name() == name {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_and_reloads_bounded_history() {
        let dir = tempfile::tempdir().unwrap();
        let store = HistoryStore::new(dir.path(), 64).unwrap();
        let mut history = store.load("thread", "term-1", 2).unwrap();
        history.append("one\ntwo\n");
        let cursor = store.persist("thread", "term-1", &history, None).unwrap();
        history.append("three\n");
        store
            .persist("thread", "term-1", &history, Some(cursor))
            .unwrap();
        assert_eq!(
            store.load("thread", "term-1", 2).unwrap().value(),
            "two\nthree\n"
        );
        store.delete("thread", "term-1").unwrap();
        assert!(
            store
                .load("thread", "term-1", 2)
                .unwrap()
                .value()
                .is_empty()
        );
    }

    #[test]
    fn migrates_legacy_name_and_cuts_a_partial_control_sequence() {
        let dir = tempfile::tempdir().unwrap();
        let store = HistoryStore::new(dir.path(), 6).unwrap();
        fs::write(dir.path().join("thread.log"), "prefix\x1b[31mOK").unwrap();
        assert_eq!(store.load("thread", "term-1", 100).unwrap().value(), "OK");
        assert!(!dir.path().join("thread.log").exists());
        assert_eq!(
            fs::read_to_string(&history_paths(dir.path(), "thread", "term-1")[0]).unwrap(),
            "OK"
        );
    }

    #[test]
    fn reads_a_long_prefix_across_utf8_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let store = HistoryStore::new(dir.path(), 6).unwrap();
        let path = &history_paths(dir.path(), "thread", "term-1")[0];
        fs::write(path, format!("{}😀\x1b[31mOK", "x".repeat(65_535))).unwrap();
        assert_eq!(store.load("thread", "term-1", 100).unwrap().value(), "OK");
    }

    #[test]
    fn deletes_all_history_files_for_a_thread_including_legacy() {
        let dir = tempfile::tempdir().unwrap();
        let store = HistoryStore::new(dir.path(), 1024).unwrap();
        let mut h1 = History::new(100, 1024);
        h1.append("one\n");
        store.persist("thread-a", "term-1", &h1, None).unwrap();
        store.persist("thread-a", "setup", &h1, None).unwrap();
        store.persist("thread-b", "term-1", &h1, None).unwrap();
        fs::write(dir.path().join("thread-a.log"), "legacy\n").unwrap();
        store.delete_all_for_thread("thread-a").unwrap();
        assert!(
            store
                .load("thread-a", "term-1", 100)
                .unwrap()
                .value()
                .is_empty()
        );
        assert!(
            store
                .load("thread-a", "setup", 100)
                .unwrap()
                .value()
                .is_empty()
        );
        assert!(!dir.path().join("thread-a.log").exists());
        assert_eq!(
            store.load("thread-b", "term-1", 100).unwrap().value(),
            "one\n"
        );
    }
}
