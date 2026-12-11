//! A database copied from T3 Code keeps its threads' worktrees, which live in T3 Code's base
//! dir (`~/.t3/worktrees/<repository>/<folder>`). When own mode opens, each live thread that
//! works in one gets a copy at the same `<repository>/<folder>` in this server's worktrees
//! folder (`tern_server_vcs::worktrees::legacy`), and the thread points at the copy
//! (`thread.metadata.update`, keeping `updatedAt`). Nothing under the legacy folder is moved,
//! deleted or written, so T3 Code keeps its worktrees as they were. A deleted thread is left as
//! it is, since nothing runs in it again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::Transaction;
use tern_server_vcs::worktrees::legacy::{self, Copied};

use super::Threads;

/// A thread `copy_legacy_worktrees` pointed at a copy of its worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    pub thread_id: String,
    pub from: String,
    pub to: String,
    pub copied: Copied,
}

/// Live threads with a folder of their own: `(thread id, folder)`.
fn thread_folders(transaction: &Transaction<'_>) -> rusqlite::Result<Vec<(String, String)>> {
    transaction
        .prepare(
            "SELECT thread_id, json_extract(payload_json, '$.worktreePath') \
             FROM orchestration_v2_projection_threads \
             WHERE deleted_at IS NULL AND json_valid(payload_json) \
               AND json_extract(payload_json, '$.worktreePath') IS NOT NULL \
             ORDER BY created_at ASC, thread_id ASC",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

impl Threads {
    /// Copies the worktrees under `legacy_root` that live threads work in into the folder the
    /// `worktreesDirectory` setting names (this server's own when the setting is empty, not
    /// absolute, or itself under `legacy_root`), and points the threads at the copies (the
    /// module's docs). Run once as own mode opens; a copy a crash cut short is finished at the
    /// next start, and a second start finds nothing to copy.
    pub fn copy_legacy_worktrees(&self, legacy_root: &Path, worktrees_setting: &str) -> Vec<Moved> {
        let legacy_root = legacy::normalize(legacy_root);
        let under_legacy = |folder: &Path| legacy::is_within(folder, &legacy_root);
        let root = match self.worktrees.folder(worktrees_setting).map(PathBuf::from) {
            Some(root) if !under_legacy(&root) => root,
            _ => PathBuf::from(self.worktrees.default_folder()),
        };
        if under_legacy(&root) {
            tracing::warn!(
                legacy = %legacy_root.display(),
                "legacy worktrees stay where they are, since this server's worktrees folder is among them"
            );
            return Vec::new();
        }
        let folders = match self.db.read(thread_folders) {
            Ok(folders) => folders,
            Err(error) => {
                tracing::warn!(%error, "legacy worktrees were not copied: the threads could not be read");
                return Vec::new();
            }
        };

        let mut moved = Vec::new();
        // Each old folder is copied once, however many threads work in it.
        let mut copies: HashMap<PathBuf, Result<(PathBuf, Copied), String>> = HashMap::new();
        // The copies every thread of which now works there, whose notes can go.
        let mut settled: HashMap<PathBuf, bool> = HashMap::new();
        for (thread_id, folder) in folders {
            let source = legacy::normalize(Path::new(&folder));
            let Ok(inside) = source.strip_prefix(&legacy_root) else {
                continue;
            };
            if inside.as_os_str().is_empty() {
                continue;
            }
            let first = !copies.contains_key(&source);
            let copy = copies
                .entry(source.clone())
                .or_insert_with(|| {
                    legacy::copy(&source, &root.join(inside), &legacy_root)
                        .map_err(|error| error.to_string())
                })
                .clone();
            let (destination, copied) = match copy {
                Ok(copy) => copy,
                Err(error) => {
                    if first {
                        tracing::warn!(
                            from = folder,
                            %error,
                            "a legacy worktree was not copied; its threads still work there"
                        );
                    }
                    continue;
                }
            };
            let to = destination.to_string_lossy().into_owned();
            let repointed = self.repoint_folder("legacy-worktree", &thread_id, &folder, &to);
            let all_moved = settled.entry(destination).or_insert(true);
            if let Err(error) = repointed {
                *all_moved = false;
                tracing::warn!(thread = thread_id, %error, "a thread was not moved to its worktree's copy");
                continue;
            }
            moved.push(Moved {
                thread_id,
                from: folder,
                to,
                copied: if first { copied } else { Copied::Kept },
            });
        }
        for (destination, all_moved) in settled {
            if all_moved {
                legacy::forget_source(&destination);
            }
        }
        for entry in &moved {
            tracing::info!(
                thread = entry.thread_id,
                from = entry.from,
                to = entry.to,
                copied = ?entry.copied,
                "moved to a copy of its legacy worktree"
            );
        }
        moved
    }
}

#[cfg(all(test, unix))]
mod tests;
