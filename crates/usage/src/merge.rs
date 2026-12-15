//! Several servers' answers summed into one, as upstream's `mergeUsage`: a
//! transcript folder two servers read is counted once, from the reading
//! that wins (a whole scan over a partial one over a failed one, then the
//! newest), and an answer in a usage format this client does not sum is
//! left out and named. The merged answer is an ordinary [`UsageSummary`]
//! of the buckets and folders that count, which [`crate::summary`] sums as
//! it sums one server's.

use std::collections::{BTreeSet, HashMap, HashSet};

use jiff::Timestamp;
use tern_protocol::usage::{
    CONTRACT_VERSION, SOURCE_FAILED, SOURCE_MISSING, SOURCE_OK, SOURCE_PARTIAL, UsageBucket,
    UsageSource, UsageSourceFingerprint, UsageSummary,
};

use crate::summary::compatible;

/// One server's answer, as the merge takes it.
#[derive(Debug, Clone, Copy)]
pub struct Environment<'a> {
    /// The server's key, which names it in [`Merged`].
    pub id: &'a str,
    /// What the page calls the server, for the folders counted once.
    pub label: &'a str,
    pub summary: &'a UsageSummary,
}

/// Which side of an answer left out is behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behind {
    /// The server answers in an older format: update the server.
    Server,
    /// The server answers in a newer format: update tern.
    Client,
}

/// An answer left out for its usage format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub id: String,
    pub behind: Behind,
    pub version: u32,
}

/// What the merge gives the page.
#[derive(Debug, Clone, PartialEq)]
pub struct Merged {
    /// The buckets and folders that count, with each folder's sessions.
    /// It carries the newest answer's time, prices and filter; the server's
    /// access requests stay with the server that asked.
    pub summary: UsageSummary,
    pub coverage: Coverage,
}

/// What the sum counted once or left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coverage {
    /// The folders another server's reading won, as "server: folder".
    pub duplicates: Vec<String>,
    /// The servers with a bucket that counts, in the order given.
    pub contributing: Vec<String>,
    /// The answers left out for their format, in the order given.
    pub mismatches: Vec<Mismatch>,
}

/// A folder's key across servers: its host, provider, path and volume.
fn fingerprint_key(fingerprint: &UsageSourceFingerprint) -> String {
    [
        fingerprint.host_id.as_str(),
        fingerprint.provider.as_str(),
        fingerprint.resolved_home_path.as_str(),
        fingerprint.volume_id.as_str(),
    ]
    .join(" ")
}

/// Joins the folders that are one directory, as upstream's
/// `sourceIdentity`: their key matches, or their `physical_source_id` does
/// (a directory read natively by Windows and through a WSL mount).
struct Identity {
    parent: HashMap<String, String>,
}

impl Identity {
    fn new<'a>(fingerprints: impl Iterator<Item = &'a UsageSourceFingerprint>) -> Self {
        let mut identity = Self {
            parent: HashMap::new(),
        };
        for fingerprint in fingerprints {
            let Some(physical) = &fingerprint.physical_source_id else {
                continue;
            };
            let legacy = identity.find(&fingerprint_key(fingerprint));
            let physical = identity.find(&format!("\u{0}{}\u{0}{physical}", fingerprint.provider));
            if legacy != physical {
                identity.parent.insert(legacy, physical);
            }
        }
        identity
    }

    fn find(&mut self, key: &str) -> String {
        let mut root = key.to_owned();
        while let Some(next) = self.parent.get(&root).filter(|next| **next != root) {
            root = next.clone();
        }
        // Points what it walked through straight at the root.
        let mut at = key.to_owned();
        while at != root {
            let next = self.parent.insert(at, root.clone()).unwrap_or_default();
            at = next;
        }
        root
    }

    fn key(&mut self, fingerprint: &UsageSourceFingerprint) -> String {
        self.find(&fingerprint_key(fingerprint))
    }
}

/// A folder's place: the answer's index and the folder's index in it.
type Place = (usize, usize);

/// A bucket's cell: its day, hour, provider and model.
type Cell<'a> = (&'a str, Option<&'a str>, &'a str, &'a str);

fn cell(bucket: &UsageBucket) -> Cell<'_> {
    (
        &bucket.day,
        bucket.hour_start.as_deref(),
        &bucket.provider,
        &bucket.model,
    )
}

/// The buckets of `summary` read from `source`, as upstream's
/// `bucketsForSource`: a bucket without a folder belongs to its provider's
/// only folder.
fn buckets_of<'a>(
    summary: &'a UsageSummary,
    source: &'a UsageSource,
) -> impl Iterator<Item = (usize, &'a UsageBucket)> {
    let provider = &source.fingerprint.provider;
    let alone = summary
        .sources
        .iter()
        .filter(|entry| &entry.fingerprint.provider == provider)
        .count()
        == 1;
    summary
        .buckets
        .iter()
        .enumerate()
        .filter(move |(_, bucket)| {
            &bucket.provider == provider
                && match &bucket.source_path {
                    Some(path) => path == &source.fingerprint.resolved_home_path,
                    None => alone,
                }
        })
}

fn read_at(summary: &UsageSummary) -> i64 {
    summary
        .read_at
        .parse::<Timestamp>()
        .map_or(0, |at| at.as_millisecond())
}

/// Sums `environments` as upstream's `mergeUsage`. With none it is `None`;
/// with only answers left out it is an empty answer that names them.
pub fn merge(environments: &[Environment<'_>]) -> Option<Merged> {
    let any = environments
        .iter()
        .max_by_key(|environment| read_at(environment.summary))?;
    let mut mismatches = Vec::new();
    let current: Vec<&Environment<'_>> = environments
        .iter()
        .filter(|environment| {
            let version = environment.summary.contract_version;
            if compatible(version) {
                return true;
            }
            mismatches.push(Mismatch {
                id: environment.id.to_owned(),
                behind: if version < CONTRACT_VERSION {
                    Behind::Server
                } else {
                    Behind::Client
                },
                version,
            });
            false
        })
        .collect();

    let mut identity = Identity::new(
        current
            .iter()
            .flat_map(|environment| &environment.summary.sources)
            .map(|source| &source.fingerprint),
    );
    let keys: Vec<Vec<String>> = current
        .iter()
        .map(|environment| {
            environment
                .summary
                .sources
                .iter()
                .map(|source| identity.key(&source.fingerprint))
                .collect()
        })
        .collect();

    // The newest answer first; a tie by the server's key.
    let mut ordered: Vec<usize> = (0..current.len()).collect();
    ordered.sort_by(|&a, &b| {
        read_at(current[b].summary)
            .cmp(&read_at(current[a].summary))
            .then_with(|| current[a].id.cmp(current[b].id))
    });

    // Each folder's reading that counts: a whole scan over a partial one
    // over a failed one, then the newest.
    let mut owner: HashMap<&str, Place> = HashMap::new();
    let mut sessions: HashMap<&str, u64> = HashMap::new();
    let mut duplicates = Vec::new();
    for status in [SOURCE_OK, SOURCE_PARTIAL, SOURCE_FAILED] {
        for &at in &ordered {
            for (index, source) in current[at].summary.sources.iter().enumerate() {
                if source.status != status {
                    continue;
                }
                let key = keys[at][index].as_str();
                if owner.contains_key(key) {
                    duplicates.push(format!(
                        "{}: {}",
                        current[at].label, source.fingerprint.resolved_home_path
                    ));
                    continue;
                }
                owner.insert(key, (at, index));
                sessions.insert(key, source.distinct_sessions);
            }
        }
    }

    // A newer partial scan of a folder another answer read whole adds the
    // cells that answer lacks: the totals cannot tell overlapping records
    // apart, so only whole cells count.
    let mut supplemental: HashSet<(usize, usize)> = HashSet::new();
    let mut seen: HashMap<&str, HashSet<Cell<'_>>> = HashMap::new();
    for &at in &ordered {
        let summary = current[at].summary;
        for (index, source) in summary.sources.iter().enumerate() {
            if source.status != SOURCE_PARTIAL {
                continue;
            }
            let key = keys[at][index].as_str();
            let Some(&(owner_at, owner_index)) = owner.get(key) else {
                continue;
            };
            let owner_summary = current[owner_at].summary;
            let owner_source = &owner_summary.sources[owner_index];
            // A scan under another model filter counts other records, so
            // its cells are not missing ones.
            if owner_source.status != SOURCE_OK
                || read_at(summary) <= read_at(owner_summary)
                || summary.model_filter != owner_summary.model_filter
            {
                continue;
            }
            let cells = seen.entry(key).or_insert_with(|| {
                buckets_of(owner_summary, owner_source)
                    .map(|(_, bucket)| cell(bucket))
                    .collect()
            });
            let mut added = false;
            for (bucket_index, bucket) in buckets_of(summary, source) {
                if cells.insert(cell(bucket)) {
                    supplemental.insert((at, bucket_index));
                    added = true;
                }
            }
            if added {
                let count = sessions.entry(key).or_default();
                *count = (*count).max(source.distinct_sessions);
            }
        }
    }

    // The newest answer that counts gives the time, prices and filter.
    let newest = ordered
        .first()
        .map_or(any.summary, |&at| current[at].summary);
    let mut merged = UsageSummary {
        buckets: Vec::new(),
        sources: Vec::new(),
        access_requests: None,
        ..newest.clone()
    };
    let mut contributing = Vec::new();
    for (at, environment) in current.iter().enumerate() {
        let summary = environment.summary;
        let mut owned_providers: BTreeSet<&str> = BTreeSet::new();
        let mut owned_paths: BTreeSet<(&str, &str)> = BTreeSet::new();
        for (index, source) in summary.sources.iter().enumerate() {
            let key = keys[at][index].as_str();
            // By folder, not server: one server can reach a folder through
            // two mounts, and only the winning reading counts.
            if source.status == SOURCE_MISSING || owner.get(key) != Some(&(at, index)) {
                continue;
            }
            let provider = source.fingerprint.provider.as_str();
            owned_providers.insert(provider);
            owned_paths.insert((provider, &source.fingerprint.resolved_home_path));
            merged.sources.push(UsageSource {
                distinct_sessions: sessions
                    .get(key)
                    .copied()
                    .unwrap_or(source.distinct_sessions),
                ..source.clone()
            });
        }
        let before = merged.buckets.len();
        merged.buckets.extend(
            summary
                .buckets
                .iter()
                .enumerate()
                .filter(|(index, bucket)| {
                    supplemental.contains(&(at, *index))
                        || match &bucket.source_path {
                            Some(path) => owned_paths.contains(&(&bucket.provider, path)),
                            None => owned_providers.contains(bucket.provider.as_str()),
                        }
                })
                .map(|(_, bucket)| bucket.clone()),
        );
        if merged.buckets.len() > before {
            contributing.push(environment.id.to_owned());
        }
    }

    Some(Merged {
        summary: merged,
        coverage: Coverage {
            duplicates,
            contributing,
            mismatches,
        },
    })
}

#[cfg(test)]
mod tests;
