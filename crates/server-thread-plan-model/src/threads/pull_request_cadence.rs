//! When the pull request watches ask the host again, decided from what their last reads found
//! (`Cadence`).
//!
//! A sweep goes over every watch twice a minute, and what it asks for a group of them follows
//! from what the group waits for:
//!
//! - **Checks and mergeability** only a fingerprint tells of, and each one costs the account's
//!   hourly quota, which the person's agents and their other computers share. A group with checks
//!   running reads one every sweep while few groups do, and less often the more there are and the
//!   less of the quota is left.
//! - **A merge, a close, a push or a comment** changes the pull request itself, and asking whether
//!   it changed (`watchChanges`) costs no quota while it did not. So a group with nothing running
//!   asks that every sweep, and reads a fingerprint when the answer is yes and every
//!   `SLOW_SWEEPS` whatever the answer is.
//!
//! The cheap question only brings a fingerprint forward. With an answer that is late, wrong or
//! missing, a watch still hears of everything from the slow sweeps.
//!
//! What asks the host is `tern-server-threads`' `pull_request_watch`, and what a group reads once
//! its fingerprint is in is `pull_request_watch::plan_read` here.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::Value;

use super::pull_request_watch::{LastRead, ReadWatch, checks_due};

/// How long after a sweep ends the next one starts.
pub const SWEEP: Duration = Duration::from_secs(30);
const SWEEP_MS: f64 = SWEEP.as_millis() as f64;
/// The sweeps, two minutes of them, between two reads that have no reason to come sooner: the
/// fingerprint of a group with nothing running, a detail that no fingerprint covers, comments
/// right after comments, and a read that failed.
pub const SLOW_SWEEPS: usize = 4;
/// How many groups read a fingerprint every sweep before they start to take turns, which holds
/// all of them together to 480 reads an hour until each is down to `SLOW_SWEEPS`.
const GROUPS_PER_SWEEP: usize = 4;
/// The sweeps between fingerprints while hardly any quota is left.
const SCARCE_SWEEPS: usize = 10;
/// The longest a rate limit pauses a host. The limit is the account's, and another one can be
/// signed in long before an hour's quota is back.
const LONGEST_PAUSE_MS: f64 = 10.0 * 60_000.0;

/// Whether `sweeps` sweeps went by since `at`. Half a sweep early is on time, as the clock that
/// spaces the sweeps is not the one that dates the reads, and a time still to come, which a clock
/// set back leaves behind, is long past rather than something to wait for.
pub fn sweeps_passed(sweeps: usize, at: f64, now: f64) -> bool {
    let since = now - at;
    since < 0.0 || since >= (sweeps as f64 - 0.5) * SWEEP_MS
}

/// How much of the account's hourly quota a fingerprint left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    pub limit: u64,
    pub remaining: u64,
}

impl Quota {
    /// What a `watchFingerprint` answer says of it, `None` where the host names no limit.
    pub fn read(answer: &Value) -> Option<Self> {
        let quota = answer.get("quota")?;
        Some(Self {
            limit: quota["limit"].as_u64()?,
            remaining: quota["remaining"].as_u64()?,
        })
    }

    /// The fewest sweeps between two fingerprints of a group that it still allows.
    fn sweeps(self) -> usize {
        match self.remaining.saturating_mul(100) / self.limit.max(1) {
            50.. => 1,
            25.. => 2,
            10.. => SLOW_SWEEPS,
            _ => SCARCE_SWEEPS,
        }
    }
}

/// The sweeps between two fingerprints of a group that has checks running, one of `running` on
/// its host.
fn running_sweeps(running: usize, quota: Option<Quota>) -> usize {
    running
        .div_ceil(GROUPS_PER_SWEEP)
        .clamp(1, SLOW_SWEEPS)
        .max(quota.map_or(1, Quota::sweeps))
}

/// A group of watches as a sweep finds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Waiting<'a> {
    /// Its `group_key`.
    pub key: &'a str,
    pub host: &'a str,
    pub watches: Vec<ReadWatch<'a>>,
    /// Its last read, `None` once that failed or what it found could not be recorded.
    pub last: Option<&'a LastRead>,
    /// Its `group_fingerprint`, which the sync's own reads move.
    pub fingerprint: &'a str,
    /// Whether the sync saw it merge, which ends its watches.
    pub merged: bool,
    /// Whether something waits for this very read: a new watch for its baseline, or the end of the
    /// agent's own merge or close.
    pub at_once: bool,
}

/// What a sweep asks the host for a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// Its fingerprint, and what `plan_read` makes of it.
    Fingerprint,
    /// Whether it changed since the copy with this entity tag, or for its first tag.
    Changes { known: Option<String> },
    /// Nothing this time.
    Nothing,
    /// Nothing, as the host's rate limit holds.
    Paused,
}

/// What is remembered of asking for a group.
#[derive(Debug, Clone, Default, PartialEq)]
struct Asked {
    /// When its fingerprint was last answered.
    at: f64,
    /// The entity tag of the copy last seen.
    known: Option<String>,
    /// The fingerprints still to read for a change the host told of.
    owed: u8,
    /// Whether the host does not tell of its changes, which leaves only the fingerprint.
    untold: bool,
}

/// What is remembered of a host, whose credential every project shares.
#[derive(Debug, Clone, Default, PartialEq)]
struct Host {
    /// How many of its groups had checks running when the sweep began.
    running: usize,
    quota: Option<Quota>,
    /// Until when its rate limit holds.
    paused_until: f64,
    /// Until when it does not take the question whether something changed, whose limit is another
    /// than the fingerprint's.
    changes_paused_until: f64,
}

/// When a rate limit that names `retry_at` lets go: in `SLOW_SWEEPS` when it names no time.
fn paused_until(retry_at: Option<f64>, now: f64) -> f64 {
    retry_at.map_or(now + SLOW_SWEEPS as f64 * SWEEP_MS, |at| {
        at.min(now + LONGEST_PAUSE_MS)
    })
}

/// Whether a pause `until` then still holds. One further off than any pause is a clock set back.
fn holds(until: f64, now: f64) -> bool {
    until > now && until - now <= LONGEST_PAUSE_MS
}

/// When each group and host was last asked, and what that says of asking again.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cadence {
    /// By `group_key`.
    groups: HashMap<String, Asked>,
    /// By host name.
    hosts: HashMap<String, Host>,
}

impl Cadence {
    /// Starts a sweep over `groups`, every group there is: those no thread watches anymore are
    /// forgotten, and those with checks running counted.
    pub fn begin_sweep<'a>(&mut self, groups: impl IntoIterator<Item = Waiting<'a>>) {
        for host in self.hosts.values_mut() {
            host.running = 0;
        }
        let mut present = HashSet::new();
        for group in groups {
            if self.running(&group) {
                self.hosts.entry(group.host.to_owned()).or_default().running += 1;
            }
            present.insert(group.key.to_owned());
        }
        self.groups.retain(|key, _| present.contains(key));
    }

    /// Whether only a fingerprint tells of what the group waits for: its checks run or are still
    /// to start, its mergeability is not known yet, or the host does not tell of its changes.
    fn running(&self, group: &Waiting<'_>) -> bool {
        group.last.is_some_and(|last| last.in_flight)
            || group
                .watches
                .iter()
                .any(|watch| watch.checks_pending != Some(false))
            || self.groups.get(group.key).is_some_and(|asked| asked.untold)
    }

    /// What to ask for the group at `now`. `no_checks_ms` is how long a head may go without a
    /// check.
    pub fn ask(&self, group: &Waiting<'_>, now: f64, no_checks_ms: f64) -> Ask {
        let host = self.hosts.get(group.host).cloned().unwrap_or_default();
        if holds(host.paused_until, now) {
            return Ask::Paused;
        }
        let Some(asked) = self.groups.get(group.key).filter(|_| !group.at_once) else {
            return Ask::Fingerprint;
        };
        let Some(last) = group.last else {
            // `READ_FAILURE_LIMIT` counts on this spacing to outlast a short outage.
            return if sweeps_passed(SLOW_SWEEPS, asked.at, now) {
                Ask::Fingerprint
            } else {
                Ask::Nothing
            };
        };
        let told = !last.saw(&group.watches)
            || group.merged
            || last.fingerprint != group.fingerprint
            || checks_due(&group.watches, now, no_checks_ms)
            || asked.owed > 0
            || (last.remarks_waiting && sweeps_passed(SLOW_SWEEPS, last.at, now));
        let sweeps = if self.running(group) {
            running_sweeps(host.running, host.quota)
        } else {
            SLOW_SWEEPS.max(host.quota.map_or(1, Quota::sweeps))
        };
        if told || sweeps_passed(sweeps, asked.at, now) {
            Ask::Fingerprint
        } else if asked.untold || holds(host.changes_paused_until, now) {
            Ask::Nothing
        } else {
            Ask::Changes {
                known: asked.known.clone(),
            }
        }
    }

    /// The host answered whether the group changed, as `watchChanges` answers it: whether to read
    /// its fingerprint now.
    pub fn told(&mut self, group_key: &str, answer: &Value) -> bool {
        let asked = self.groups.entry(group_key.to_owned()).or_default();
        if answer["changed"] == false {
            return false;
        }
        let Some(tag) = answer["etag"].as_str() else {
            asked.untold = true;
            return false;
        };
        // The fingerprint can come from a copy the change did not reach yet, so the next sweep
        // reads it once more. The first tag is no change, only a time from which to tell one.
        asked.owed = if asked.known.replace(tag.to_owned()).is_some() {
            2
        } else {
            1
        };
        true
    }

    /// The question whether something changed ran into the host's rate limit.
    pub fn changes_limited(&mut self, host: &str, retry_at: Option<f64>, now: f64) {
        self.hosts
            .entry(host.to_owned())
            .or_default()
            .changes_paused_until = paused_until(retry_at, now);
    }

    /// The host answered for the group's fingerprint, be it that it has none, with the `quota`
    /// that left.
    pub fn answered(&mut self, group_key: &str, host: &str, quota: Option<Quota>, now: f64) {
        let asked = self.groups.entry(group_key.to_owned()).or_default();
        asked.at = now;
        asked.owed = asked.owed.saturating_sub(1);
        if quota.is_some() {
            self.hosts.entry(host.to_owned()).or_default().quota = quota;
        }
    }

    /// A fingerprint ran into the host's rate limit, and so would every other read of its groups.
    pub fn limited(&mut self, host: &str, retry_at: Option<f64>, now: f64) {
        self.hosts.entry(host.to_owned()).or_default().paused_until = paused_until(retry_at, now);
    }
}
