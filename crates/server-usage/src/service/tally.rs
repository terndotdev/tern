//! What one folder adds to a summary, summed file by file, and the source it is reported as.

use tern_protocol::usage::{
    SOURCE_MISSING, SOURCE_OK, SOURCE_PARTIAL, UsageSource, UsageSourceFingerprint,
};

use super::*;
use crate::record::Record;

pub(super) struct Tally<'a> {
    dir: &'a Path,
    source_path: String,
    scanned_files: u64,
    skipped_files: u64,
    malformed: u64,
    /// The sessions of the records that counted.
    sessions: HashSet<String>,
    counted: bool,
}

impl<'a> Tally<'a> {
    pub fn new(dir: &'a Path) -> Self {
        Self {
            dir,
            source_path: dir.display().to_string(),
            scanned_files: 0,
            skipped_files: 0,
            malformed: 0,
            sessions: HashSet::new(),
            counted: false,
        }
    }

    /// Whether a record of the folder counted.
    pub fn counted(&self) -> bool {
        self.counted
    }

    /// Adds one file: its records, when each of its malformed ones was written, and the
    /// sessions it can share with another file.
    pub fn add<'r>(
        &mut self,
        records: impl Iterator<Item = &'r Record>,
        malformed: &[i64],
        shared: &HashSet<String>,
        aggregator: &mut Aggregator<'_>,
    ) {
        let mut any = false;
        let mut occurrences: HashMap<String, u64> = HashMap::new();
        for record in records {
            // A keyed copy outside the window still claims its key, so a later copy is not
            // counted.
            if record.dedupe_key.is_none() && !aggregator.in_window(record.timestamp_ms) {
                continue;
            }
            any = true;
            // A moved rollout leaves a copy of its session in each place: count the copy once,
            // but keep equal events that repeat within one file.
            let copy = shared.contains(&record.session_id).then(|| {
                let key = serde_json::json!([
                    record.provider,
                    record.session_id,
                    record.timestamp_ms,
                    record.model,
                    [
                        record.totals.uncached_input_tokens,
                        record.totals.cached_input_tokens,
                        record.totals.cache_creation_tokens,
                        record.totals.output_tokens,
                        record.totals.reasoning_tokens
                    ]
                ])
                .to_string();
                let occurrence = occurrences.entry(key.clone()).or_default();
                *occurrence += 1;
                format!("{key}:{occurrence}")
            });
            let key = copy.as_deref().or(record.dedupe_key.as_deref());
            if aggregator.add(record, key, &self.source_path) {
                self.counted = true;
                if !record.session_id.is_empty() && !self.sessions.contains(&record.session_id) {
                    self.sessions.insert(record.session_id.clone());
                }
            }
        }
        let malformed = malformed
            .iter()
            .filter(|at| aggregator.in_window(**at))
            .count() as u64;
        self.malformed += malformed;
        if any {
            self.scanned_files += 1;
        } else if malformed > 0 {
            self.skipped_files += 1;
        }
    }

    /// The folder as the summary reports it; `missing` when it is not there, and `unread` when
    /// something in it could not be read.
    pub fn source(
        &self,
        host_id: &str,
        provider: &str,
        missing: bool,
        unread: Option<String>,
    ) -> UsageSource {
        let mut messages = Vec::new();
        if missing {
            messages.push("No transcript directory on this environment.".to_owned());
        }
        let partial = unread.is_some() || self.malformed > 0;
        messages.extend(unread);
        if self.malformed > 0 {
            messages.push(format!(
                "{} malformed or inconsistent usage record(s) were skipped; usage may be incomplete.",
                self.malformed
            ));
        }
        let status = if missing {
            SOURCE_MISSING
        } else if partial {
            SOURCE_PARTIAL
        } else {
            SOURCE_OK
        };
        UsageSource {
            fingerprint: UsageSourceFingerprint {
                host_id: host_id.to_owned(),
                provider: provider.to_owned(),
                resolved_home_path: self.source_path.clone(),
                volume_id: volume_id(self.dir),
                physical_source_id: None,
            },
            status: status.into(),
            scanned_files: self.scanned_files,
            skipped_files: self.skipped_files,
            malformed_records: self.malformed,
            distinct_sessions: self.sessions.len() as u64,
            message: (!messages.is_empty()).then(|| messages.join(" ")),
            refreshing: None,
        }
    }
}
