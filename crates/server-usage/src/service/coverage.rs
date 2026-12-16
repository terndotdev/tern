//! A saved parse alone cannot tell us which files were skipped for an earlier window.
//! Keep the walk order and the versions that made up each complete scan. Only look up
//! those entries for a folder in the current grant, never open paths from this index.

use serde::{Deserialize, Serialize};

use super::*;
use crate::transcript::TranscriptFile;

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Coverage(Vec<Directory>);

#[derive(Deserialize, Serialize, PartialEq)]
struct Directory {
    folder: Folder,
    volume: String,
    since: i64,
    files: Vec<TranscriptFile>,
}

impl Coverage {
    pub(super) fn load(store: &Store) -> Self {
        std::fs::read(store.coverage_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub(super) fn listings(
        &self,
        folders: &[Folder],
        since: i64,
        cache: &HashMap<Key, Cached>,
    ) -> Option<Vec<Listed>> {
        let mut seen = HashSet::new();
        folders
            .iter()
            .map(|folder| {
                if !seen.insert(&folder.dir) {
                    return None;
                }
                let saved = self.0.iter().find(|saved| saved.folder == *folder)?;
                if saved.since > since || saved.volume != volume_id(&folder.dir) {
                    return None;
                }
                for file in &saved.files {
                    let entry = cache.get(&(file.path.clone(), folder.format))?;
                    if !file.path.starts_with(&folder.dir) || !entry.matches(file) {
                        return None;
                    }
                }
                Some(Listed {
                    folder: folder.clone(),
                    listing: Some(Listing {
                        files: saved.files.clone(),
                        failed: 0,
                    }),
                })
            })
            .collect()
    }

    pub(super) fn update(
        &mut self,
        listed: &[Listed],
        since: i64,
        failed: &HashSet<Key>,
        store: Option<&Store>,
    ) {
        let mut changed = false;
        for Listed { folder, listing } in listed {
            let previous = self
                .0
                .iter()
                .position(|saved| saved.folder == *folder)
                .map(|i| self.0.swap_remove(i));
            let Some(listing) = listing else {
                changed |= previous.is_some();
                continue;
            };
            let volume = volume_id(&folder.dir);
            let since = previous
                .as_ref()
                .filter(|old| old.volume == volume)
                .map_or(since, |old| old.since.min(since));
            let files: Vec<_> = listing
                .files
                .iter()
                .filter(|file| file.mtime_ms >= since)
                .cloned()
                .collect();
            if listing.failed == 0
                && !files
                    .iter()
                    .any(|file| failed.contains(&(file.path.clone(), folder.format)))
            {
                let current = Directory {
                    folder: folder.clone(),
                    volume,
                    since,
                    files,
                };
                changed |= previous.as_ref() != Some(&current);
                self.0.push(current);
            } else {
                changed |= previous.is_some();
            }
        }
        if changed && let Some(store) = store {
            let path = store.coverage_path();
            if let Err(error) = self.save(&path) {
                let _ = std::fs::remove_file(&path);
                tracing::debug!(%error, "could not save usage scan coverage");
            }
        }
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        let dir = path.parent().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "missing coverage directory",
            )
        })?;
        std::fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        std::io::Write::write_all(&mut temp, &serde_json::to_vec(self)?)?;
        temp.persist(path).map_err(|error| error.error)?;
        Ok(())
    }
}

#[test]
fn coverage_needs_a_parent_directory() {
    let error = Coverage::default().save(Path::new("")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
}
