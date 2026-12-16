//! The servers the page reads at once, as upstream's environment filter
//! and `useUsage`: the servers the app has, which of them the page sums
//! (all by default), each one's reads and how it stands, and the answers
//! of the servers picked summed into one ([`crate::merge`]). One server's
//! failure leaves the others' answers in place.

use std::collections::{BTreeMap, BTreeSet};

use tern_protocol::usage::UsageAccessRequest;

use crate::merge::{self, Coverage, Environment};
use crate::read::{Answer, Body, Problem, Reads};

/// How the app reaches a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Connected,
    /// Not connected yet, or the connection dropped and is coming back.
    Connecting,
    /// The server turned the app away, so it will not connect on its own.
    Refused,
}

/// A server the page can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// The app's key for the server.
    pub key: String,
    /// What the app calls it.
    pub label: String,
    pub link: Link,
}

/// Which servers the page sums: all of them, which stays so as servers come
/// and go, or the ones picked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection(Option<BTreeSet<String>>);

/// What the picker's button says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionLabel {
    All,
    One(String),
    /// Several, or none, by how many.
    Some(usize),
}

impl Selection {
    pub fn all(&self) -> bool {
        self.0.is_none()
    }

    pub fn includes(&self, key: &str) -> bool {
        self.0.as_ref().is_none_or(|keys| keys.contains(key))
    }

    /// Picks every server, or none.
    pub fn set_all(&mut self, on: bool) {
        self.0 = if on { None } else { Some(BTreeSet::new()) };
    }

    /// Picks `key` or lets it go, among the servers `listed`. Picking the
    /// last one left out picks them all, as upstream's filter does.
    pub fn toggle(&mut self, key: &str, listed: &[Listed]) {
        let mut keys: BTreeSet<String> = listed
            .iter()
            .filter(|server| self.includes(&server.key))
            .map(|server| server.key.clone())
            .collect();
        if !keys.remove(key) {
            keys.insert(key.to_owned());
        }
        self.0 = if listed.iter().all(|server| keys.contains(&server.key)) {
            None
        } else {
            Some(keys)
        };
    }

    pub fn label(&self, listed: &[Listed]) -> SelectionLabel {
        if self.all() {
            return SelectionLabel::All;
        }
        let picked: Vec<&Listed> = listed
            .iter()
            .filter(|server| self.includes(&server.key))
            .collect();
        match picked.as_slice() {
            [one] => SelectionLabel::One(one.label.clone()),
            _ => SelectionLabel::Some(picked.len()),
        }
    }
}

/// How a server's usage stands, as upstream's environment statuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Its answer is in the totals.
    Ready,
    /// Its first read is out.
    Scanning,
    /// A read is out and its last answer shows meanwhile.
    Refreshing,
    /// Its answer came from the last scan while these providers' folders
    /// are read again.
    Updating(Vec<String>),
    Connecting,
    /// It could not report usage; the page names why.
    Unavailable,
    /// It answers in a usage format this client does not sum.
    UpdateRequired,
}

/// Every server's reads and the answer of those picked, summed.
#[derive(Debug, Clone, Default)]
pub struct Fleet {
    /// Whether the app's servers were taken yet: until then the page is
    /// loading, not without servers.
    known: bool,
    listed: Vec<Listed>,
    selection: Selection,
    reads: BTreeMap<String, Reads>,
    /// When each mergeable answer landed, the last one highest: it gives the
    /// window the summed answer is drawn over.
    landed: BTreeMap<String, u64>,
    landings: u64,
    merged: Option<(Answer, Coverage)>,
}

impl Fleet {
    pub fn new(selection: Selection) -> Self {
        Self {
            selection,
            ..Self::default()
        }
    }

    /// Takes the servers the app has now, forgetting the reads of those it
    /// no longer has.
    pub fn set_listed(&mut self, listed: Vec<Listed>) {
        self.known = true;
        if listed == self.listed {
            return;
        }
        self.reads
            .retain(|key, _| listed.iter().any(|server| &server.key == key));
        self.landed
            .retain(|key, _| listed.iter().any(|server| &server.key == key));
        self.listed = listed;
        self.merge();
    }

    pub fn listed(&self) -> &[Listed] {
        &self.listed
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    pub fn set_selection(&mut self, selection: Selection) {
        self.selection = selection;
        self.merge();
    }

    /// The servers picked, in the app's order.
    pub fn selected(&self) -> impl Iterator<Item = &Listed> {
        self.listed
            .iter()
            .filter(|server| self.selection.includes(&server.key))
    }

    /// Starts a read of `key`, which outdates any of its reads still out.
    pub fn start(&mut self, key: &str) -> u64 {
        self.reads.entry(key.to_owned()).or_default().start()
    }

    /// Takes the outcome of `key`'s read `id` if it is that server's newest,
    /// and says whether it was.
    pub fn finish(&mut self, key: &str, id: u64, outcome: Result<Answer, Problem>) -> bool {
        let Some(reads) = self.reads.get_mut(key) else {
            return false;
        };
        if !reads.finish(id, outcome) {
            return false;
        }
        // Reads keeps the previous answer for a server viewed alone. Once
        // its format changes, even a later connection failure must not put
        // that answer back in a combined total.
        if matches!(reads.problem(), Some(Problem::Incompatible { .. })) {
            self.landed.remove(key);
        } else if reads.problem().is_none() {
            self.landings += 1;
            self.landed.insert(key.to_owned(), self.landings);
        }
        self.merge();
        true
    }

    /// Whether `key` has no answer for `asked` and no read out for it, as
    /// when it is picked again after the period changed.
    pub fn needs_read(&self, key: &str, asked: &tern_protocol::usage::UsageSummaryInput) -> bool {
        self.reads.get(key).is_none_or(|reads| {
            !reads.pending() && reads.shown().is_none_or(|answer| &answer.input != asked)
        })
    }

    /// The answers of the servers picked, summed.
    pub fn shown(&self) -> Option<&Answer> {
        self.merged.as_ref().map(|(answer, _)| answer)
    }

    /// What the sum counted once or left out.
    pub fn coverage(&self) -> Option<&Coverage> {
        self.merged.as_ref().map(|(_, coverage)| coverage)
    }

    /// Whether a read of a server picked is out.
    pub fn pending(&self) -> bool {
        self.selected()
            .any(|server| self.reads.get(&server.key).is_some_and(Reads::pending))
    }

    /// Whether the sum is for another window than `asked` while reads are
    /// out, so its figures show faded.
    pub fn showing_other(&self, asked: &tern_protocol::usage::UsageSummaryInput) -> bool {
        self.pending() && self.shown().is_some_and(|shown| &shown.input != asked)
    }

    /// Whether some servers answered while others picked still have not,
    /// so the totals are partial, as upstream's `isPartial`.
    pub fn partial(&self) -> bool {
        self.shown().is_some()
            && self.selected().any(|server| {
                self.reads
                    .get(&server.key)
                    .is_none_or(|reads| reads.shown().is_none() && reads.problem().is_none())
            })
    }

    /// Why the servers picked could not answer, in the app's order.
    pub fn problems(&self) -> Vec<(&Listed, &Problem)> {
        self.selected()
            .filter_map(|server| Some((server, self.reads.get(&server.key)?.problem()?)))
            .collect()
    }

    /// Whether `key`'s last answer still shows despite its problem.
    pub fn kept(&self, key: &str) -> bool {
        self.selected().any(|server| server.key == key)
            && self
                .counted_answer(key, self.selected().nth(1).is_some())
                .is_some()
    }

    fn counted_answer(&self, key: &str, several: bool) -> Option<&Answer> {
        if several && !self.landed.contains_key(key) {
            return None;
        }
        self.reads.get(key)?.shown()
    }

    /// What the page draws, given whether the sum has tokens for the
    /// providers shown.
    pub fn body(&self, has_tokens: bool) -> Body {
        if self.shown().is_some() {
            return if has_tokens {
                Body::Overview
            } else {
                Body::Empty
            };
        }
        if !self.known {
            return Body::Loading;
        }
        if self.listed.is_empty() {
            return Body::Problem;
        }
        if self.selected().next().is_none() {
            return Body::Unselected;
        }
        let waiting = self.selected().any(|server| {
            self.reads
                .get(&server.key)
                .is_none_or(|reads| reads.problem().is_none())
        });
        if waiting {
            Body::Loading
        } else {
            Body::Problem
        }
    }

    /// How `server`'s usage stands, as upstream's order has it: a failure
    /// first, then a format this client does not sum, then the connection,
    /// then the read.
    pub fn status(&self, server: &Listed) -> Status {
        let reads = self.reads.get(&server.key);
        match reads.and_then(Reads::problem) {
            Some(Problem::Incompatible { .. }) => return Status::UpdateRequired,
            Some(Problem::Offline) if server.link != Link::Refused => {
                return Status::Connecting;
            }
            Some(_) => return Status::Unavailable,
            None => {}
        }
        match server.link {
            Link::Connected => {}
            Link::Connecting => return Status::Connecting,
            Link::Refused => return Status::Unavailable,
        }
        let Some(reads) = reads else {
            return Status::Scanning;
        };
        match reads.shown() {
            None => Status::Scanning,
            Some(_) if reads.pending() => Status::Refreshing,
            Some(answer) => {
                let providers: BTreeSet<&str> = answer
                    .summary
                    .sources
                    .iter()
                    .filter(|source| source.refreshing == Some(true))
                    .map(|source| source.fingerprint.provider.as_str())
                    .collect();
                if providers.is_empty() {
                    Status::Ready
                } else {
                    Status::Updating(crate::providers::ordered(providers))
                }
            }
        }
    }

    /// The providers waiting for the user to let a server read their
    /// usage, with the server that asks.
    pub fn access_requests(&self) -> Vec<(String, UsageAccessRequest)> {
        self.selected()
            .filter_map(|server| {
                let answer = self.reads.get(&server.key)?.shown()?;
                Some((server, answer.summary.access_requests.as_ref()?))
            })
            .flat_map(|(server, requests)| {
                requests
                    .iter()
                    .map(|request| (server.key.clone(), request.clone()))
            })
            .collect()
    }

    /// Sums the answers of the servers picked, over the window of the
    /// answer that landed last.
    fn merge(&mut self) {
        let several = self.selected().nth(1).is_some();
        let answers: Vec<(&Listed, &Answer)> = self
            .selected()
            .filter_map(|server| Some((server, self.counted_answer(&server.key, several)?)))
            .collect();
        let latest = answers
            .iter()
            .max_by_key(|(server, _)| self.landed.get(&server.key).copied().unwrap_or(0))
            .map(|(_, answer)| answer.input.clone());
        let environments: Vec<Environment<'_>> = answers
            .iter()
            .map(|(server, answer)| Environment {
                id: &server.key,
                label: &server.label,
                summary: &answer.summary,
            })
            .collect();
        self.merged = latest
            .zip(merge::merge(&environments))
            .map(|(input, merged)| {
                let answer = Answer {
                    input,
                    summary: merged.summary,
                };
                (answer, merged.coverage)
            });
    }
}

#[cfg(test)]
mod tests;
