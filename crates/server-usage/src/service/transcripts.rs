//! The transcripts read so far. What each held stays on disk ([`Store`]) and only an index of
//! them in memory: a quarter of heavy use is hundreds of thousands of records, which the server
//! would otherwise hold for as long as it runs. A scan goes over the records a batch at a time.

use super::*;
use crate::cache::{Cached, Indexed, Version};
use crate::history::{self, Selection};
use crate::record::{Record, merge_copies};
use crate::transcript::{Format, TranscriptFile};

/// How many records a scan has in memory at once, unless one transcript alone holds more.
const BATCH_RECORDS: usize = 16 * 1024;

#[derive(Default)]
pub(super) struct Transcripts {
    index: HashMap<Key, Indexed>,
    /// Where the records are kept, once a scan named the state folder.
    store: Option<Store>,
}

/// What a scan reads of the transcripts, and what came of it.
#[derive(Default)]
pub(super) struct Reads {
    /// Whether the scan goes by what the last one kept and reads no transcript itself.
    pub provisional: bool,
    /// Transcripts that could not be read: they keep what they held at the last read.
    pub failed: HashSet<Key>,
    /// How many transcripts were read again.
    pub count: usize,
    /// What the server's own history says of the Codex turns whose speed is still open.
    selections: HashMap<String, Selection>,
}

impl Transcripts {
    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// Indexes what `store` holds, leaving what this process read since alone, and says whether
    /// every entry was intact.
    pub fn open(&mut self, store: Store, workers: usize) -> bool {
        let entries = store.index(workers);
        let intact = entries.iter().all(Option::is_some);
        for (key, indexed) in entries.into_iter().flatten() {
            self.index.entry(key).or_insert(indexed);
        }
        self.store = Some(store);
        intact
    }

    /// Whether the last read of `file` still stands.
    pub fn is_current(&self, file: &TranscriptFile, format: Format) -> bool {
        self.index
            .get(&(file.path.clone(), format))
            .is_some_and(|indexed| indexed.version == Version::of(file))
    }

    /// Reads the listed transcripts in the window that are new or changed since they were last
    /// read, on up to `workers` threads, keeps what they hold, and asks history about them all.
    pub fn refresh(&mut self, listed: &[Listed], span: &Span, workers: usize) -> Reads {
        let mut seen = HashSet::new();
        let mut jobs: Vec<(Key, &TranscriptFile)> = Vec::new();
        for entry in listed {
            let format = entry.folder.format;
            for file in entry.files(span) {
                if !self.is_current(file, format) && seen.insert((&file.path, format)) {
                    jobs.push(((file.path.clone(), format), file));
                }
            }
        }
        // The largest first, so one long file does not keep a thread busy after the others finish.
        jobs.sort_by_key(|(_, file)| std::cmp::Reverse(file.size));
        let read = parallel::map(workers, &jobs, |(key, file)| {
            // Only the index is kept: the records of every transcript at once are what a first
            // read cannot afford to hold.
            self.read(key, file).map(|(_, indexed)| indexed)
        });

        let mut reads = Reads::default();
        for ((key, _), read) in jobs.into_iter().zip(read) {
            match read {
                Ok(indexed) => {
                    self.index.insert(key, indexed);
                    reads.count += 1;
                }
                Err(error) => reads.fail(key, &error),
            }
        }
        reads.selections = self.selections(self.codex(listed, span));
        reads
    }

    /// Reads a transcript, from where the last read stopped when it only grew, and keeps what it
    /// holds on disk.
    fn read(&self, key: &Key, file: &TranscriptFile) -> std::io::Result<(Arc<Cached>, Indexed)> {
        let previous = self.index.get(key);
        let grew = previous.is_some_and(|indexed| indexed.version.grew_into(file));
        // A Codex read takes over the speeds history told, however the file changed.
        let previous = previous
            .filter(|_| grew || key.1 == Format::Codex)
            .and_then(|indexed| self.load(key, indexed));
        let resume = previous
            .as_ref()
            .filter(|_| grew)
            .map(|previous| &previous.position);
        let mut parsed = transcript::read(file, key.1, resume)?;
        if key.1 == Format::Codex
            && let Some(previous) = &previous
        {
            history::restore(previous, &mut parsed);
        }
        let records = match previous {
            Some(previous) if parsed.resumed => {
                let mut records = Arc::unwrap_or_clone(previous).records;
                records.extend(parsed.records);
                records
            }
            _ => parsed.records,
        };
        let cached = Arc::new(Cached {
            records: dedupe_within_file(records),
            tail_records: parsed.tail_records,
            // The state a read goes on with already holds the earlier malformed records.
            malformed: parsed.malformed,
            position: parsed.position,
        });
        let indexed = self.keep(key, Version::of(file), &cached);
        Ok((cached, indexed))
    }

    /// What `key`'s transcript held when `indexed` was read.
    fn load(&self, key: &Key, indexed: &Indexed) -> Option<Arc<Cached>> {
        indexed.held.clone().or_else(|| {
            let cached = self.store.as_ref()?.load(key, indexed.version)?;
            Some(Arc::new(cached))
        })
    }

    /// Writes what a transcript held to disk, and returns what to index it by. Without a disk
    /// that takes it, it stays in memory.
    fn keep(&self, key: &Key, version: Version, cached: &Arc<Cached>) -> Indexed {
        let mut indexed = Indexed::new(version, key.1, cached);
        let saved = self.store.as_ref().is_some_and(|store| {
            store
                .save(key, &indexed, cached)
                .inspect_err(|error| {
                    tracing::debug!(path = %key.0.display(), %error, "could not keep a transcript in the usage cache");
                })
                .is_ok()
        });
        if !saved {
            indexed.held = Some(cached.clone());
        }
        indexed
    }

    /// What the server's own history says of the turns still open in `indexed`.
    fn selections<'a>(
        &self,
        indexed: impl Iterator<Item = &'a Indexed>,
    ) -> HashMap<String, Selection> {
        let Some(store) = &self.store else {
            return HashMap::new();
        };
        let ids = indexed
            .flat_map(|indexed| &indexed.unresolved_turns)
            .map(String::as_str)
            .collect();
        history::selections(store.state_dir(), &ids)
    }

    /// `sharedSessions`: the sessions that more than one file names, of a provider that moves
    /// files.
    pub fn shared_sessions(&self, listed: &[Listed], span: &Span) -> HashSet<String> {
        let mut seen = HashSet::new();
        self.codex(listed, span)
            .flat_map(|indexed| &indexed.sessions)
            .filter(|session| !seen.insert(session.as_str()))
            .cloned()
            .collect()
    }

    /// The listed Codex rollouts in the window; one that two folders list comes twice.
    fn codex<'a>(
        &'a self,
        listed: &'a [Listed],
        span: &'a Span,
    ) -> impl Iterator<Item = &'a Indexed> {
        listed
            .iter()
            .filter(|entry| entry.folder.format == Format::Codex)
            .flat_map(|entry| entry.files(span))
            .filter_map(|file| self.index.get(&(file.path.clone(), Format::Codex)))
    }

    /// Hands `each` what every listed transcript in the window holds, in listing order, loading
    /// up to [`BATCH_RECORDS`] at a time on up to `workers` threads. `each` may fill in what it
    /// is handed from what history says, and tells whether it did, so that is kept too.
    ///
    /// A transcript whose entry went away or was damaged is read again. A provisional scan stops
    /// with `None` instead.
    pub fn for_each(
        &mut self,
        listed: &Listed,
        span: &Span,
        workers: usize,
        reads: &mut Reads,
        mut each: impl FnMut(&mut Arc<Cached>, &HashMap<String, Selection>) -> bool,
    ) -> Option<()> {
        let files: Vec<(Key, &TranscriptFile, usize)> = listed
            .files(span)
            .filter_map(|file| {
                let key = (file.path.clone(), listed.folder.format);
                let records = self.index.get(&key)?.records;
                Some((key, file, records))
            })
            .collect();
        let mut rest = files.as_slice();
        while !rest.is_empty() {
            let mut records = 0;
            let length = rest
                .iter()
                .take_while(|(_, _, held)| {
                    records += held;
                    records <= BATCH_RECORDS
                })
                .count()
                .max(1);
            let (batch, later) = rest.split_at(length);
            rest = later;
            let loaded = parallel::map(workers, batch, |(key, file, _)| {
                self.load_or_read(key, file, reads.provisional)
            });
            for ((key, ..), loaded) in batch.iter().zip(loaded) {
                let (mut cached, indexed) = match loaded? {
                    Ok(loaded) => loaded,
                    Err(error) => {
                        self.index.remove(key);
                        reads.fail(key.clone(), &error);
                        continue;
                    }
                };
                if let Some(indexed) = indexed {
                    if !reads.provisional {
                        // Read again just now, it can have turns no one asked history about.
                        let selections = self.selections(std::iter::once(&indexed));
                        reads.selections.extend(selections);
                    }
                    self.index.insert(key.clone(), indexed);
                }
                if each(&mut cached, &reads.selections)
                    && let Some(indexed) = self.index.get(key)
                {
                    let indexed = self.keep(key, indexed.version, &cached);
                    self.index.insert(key.clone(), indexed);
                }
            }
        }
        Some(())
    }

    /// What `key`'s transcript holds, with what to index it by from now on when that changed.
    /// `None` when only the transcript can tell and the scan is a provisional one.
    fn load_or_read(
        &self,
        key: &Key,
        file: &TranscriptFile,
        provisional: bool,
    ) -> Option<std::io::Result<(Arc<Cached>, Option<Indexed>)>> {
        if let Some(indexed) = self.index.get(key)
            && let Some(cached) = self.load(key, indexed)
        {
            // The disk did not take it at the last read, but may now.
            let again = (indexed.held.is_some() && self.store.is_some())
                .then(|| self.keep(key, indexed.version, &cached));
            return Some(Ok((cached, again)));
        }
        if provisional {
            return None;
        }
        let read = self.read(key, file);
        Some(read.map(|(cached, indexed)| (cached, Some(indexed))))
    }

    /// Forgets the transcripts a folder no longer lists, and every one of a folder that went
    /// away.
    pub fn prune(&mut self, listed: &[Listed]) {
        for Listed { folder, listing } in listed {
            let present: Option<HashSet<&Path>> = listing.as_ref().map(|listing| {
                listing
                    .files
                    .iter()
                    .map(|file| file.path.as_path())
                    .collect()
            });
            self.index.retain(|key, _| {
                let keep = key.1 != folder.format
                    || !key.0.starts_with(&folder.dir)
                    || present
                        .as_ref()
                        .is_some_and(|present| present.contains(key.0.as_path()));
                if !keep && let Some(store) = &self.store {
                    store.remove(key);
                }
                keep
            });
        }
    }
}

impl Reads {
    pub fn provisional() -> Self {
        Self {
            provisional: true,
            ..Self::default()
        }
    }

    fn fail(&mut self, key: Key, error: &std::io::Error) {
        tracing::debug!(path = %key.0.display(), %error, "could not read a transcript");
        self.failed.insert(key);
    }
}

/// `dedupeWithinFile`: copies of a keyed record in one file merge into the first.
fn dedupe_within_file(records: Vec<Record>) -> Vec<Record> {
    let mut kept: Vec<Record> = Vec::new();
    let mut first: HashMap<String, usize> = HashMap::new();
    for record in records {
        if let Some(key) = &record.dedupe_key {
            if let Some(index) = first.get(key) {
                merge_copies(&mut kept[*index], &record);
                continue;
            }
            first.insert(key.clone(), kept.len());
        }
        kept.push(record);
    }
    kept
}
