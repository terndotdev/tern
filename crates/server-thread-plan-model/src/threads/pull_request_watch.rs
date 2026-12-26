//! What the pull request watches (`PullRequestWatchReactor.ts`) decide from the watches
//! `tern-server-threads`' `pull_request_watch` reads and the host's answers it hands in: which
//! watches end without a read, what a group of watches reads this pass and what it remembers of
//! the read, what a failed detail read does and when failures in a row give a watch up
//! (`ReadFailures`), the wake a watch that gives up sends, what an evaluated watch does with the
//! pass (`settle_report`), how long a watch lived (`Lives`), which review thread tails a read
//! reuses and when a tail is complete, which merge and close commands are the agent's own, which
//! new watches read at once, which links a pass reads and how it groups them, what a watch with
//! changes records, and how a pass's wakes go out by thread. When a group is asked for at all is
//! in `pull_request_cadence`.
//!
//! What reads or writes stays there: the rows, the host's reads, what a read evaluates
//! (`tern_server_vcs::pull_requests::watch`) and the commands it dispatches.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use tern_server_projection_model::pull_requests::Key;

use super::pull_request_cadence::{SLOW_SWEEPS, sweeps_passed};
use super::pull_request_snapshot::date_parse;
use super::pull_request_sync::{LinkedThread, visible};

/// How many reads in a row may fail before a watch gives up.
pub const READ_FAILURE_LIMIT: u32 = 8;
/// Without fingerprints, reread quiet pull requests on snapshot changes or this often.
pub const QUIET_REREAD_MS: f64 = 10.0 * 60_000.0;
/// Reread despite unchanged fingerprints; they miss review-thread comment edits.
pub const FINGERPRINT_REREAD_MS: f64 = 30.0 * 60_000.0;

/// The watch a read saw: a thread's, from when it started.
pub fn watch_key(thread_id: &str, started_at: &str) -> String {
    format!("{thread_id} {started_at}")
}

/// A watch's life, from its start to the reason it ends.
pub fn life_key(thread_id: &str, key: &Key, started_at: &str) -> String {
    format!("{thread_id} {} {started_at}", key.text())
}

/// The group of a pull request's watches in a project: grouped by project because checkout
/// access differs, so one failure never ends another project's watches.
pub fn group_key(project_id: &str, pull_request: &str) -> String {
    format!("{project_id} {pull_request}")
}

/// The fields of a link's snapshot whose change has a quiet group read again.
pub fn snapshot_fingerprint(link: &Value) -> String {
    let snapshot = &link["snapshot"];
    if snapshot.is_null() {
        return String::new();
    }
    [
        "state",
        "updatedAt",
        "checksState",
        "mergeability",
        "rebaseRequired",
        "reviewDecision",
        "isDraft",
    ]
    .iter()
    .map(|key| match snapshot.get(*key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    })
    .collect::<Vec<_>>()
    .join(" ")
}

/// A group's fingerprint: its links' distinct snapshot fingerprints, sorted.
pub fn group_fingerprint<'a>(links: impl IntoIterator<Item = &'a Value>) -> String {
    let mut prints: Vec<String> = links.into_iter().map(snapshot_fingerprint).collect();
    prints.sort();
    prints.dedup();
    prints.join("\n")
}

/// `endsWithoutRead`: a settled or subagent thread's watch ends without a read. A merged snapshot
/// still gets one read, so the wake can name the merge.
pub fn ends_without_read(thread: &LinkedThread) -> Option<&'static str> {
    if thread.settled {
        Some("settled")
    } else if thread.subagent {
        Some("subagent")
    } else {
        None
    }
}

/// A link a pass reads, with its saved watch: a visible link with a watch whose pull request
/// key reads, and with `changed` (a key's text) only that pull request's.
pub fn watched_link<'a>(link: &'a Value, changed: Option<&str>) -> Option<(Key, &'a Value)> {
    if !visible(link) {
        return None;
    }
    let watch = link.get("watch").filter(|watch| watch.is_object())?;
    let key = Key::of(link)?;
    if changed.is_some_and(|changed| key.text() != changed) {
        return None;
    }
    Some((key, watch))
}

/// A pass's watches as it reads them: grouped by `group_key` in the order each group first
/// appears, and those whose thread ends them without a read apart, with why.
#[derive(Debug, PartialEq)]
pub struct Grouped<T> {
    pub groups: Vec<(String, Vec<T>)>,
    pub ending: Vec<(T, &'static str)>,
}

/// `targets` grouped, `of` naming each one's thread and its pull request's key text.
pub fn group_targets<T>(targets: Vec<T>, of: impl Fn(&T) -> (&LinkedThread, String)) -> Grouped<T> {
    let mut groups: Vec<(String, Vec<T>)> = Vec::new();
    let mut ending = Vec::new();
    for target in targets {
        let (thread, pull_request) = of(&target);
        if let Some(reason) = ends_without_read(thread) {
            ending.push((target, reason));
            continue;
        }
        let key = group_key(&thread.project_id, &pull_request);
        match groups.iter_mut().find(|(group, _)| *group == key) {
            Some((_, targets)) => targets.push(target),
            None => groups.push((key, vec![target])),
        }
    }
    Grouped { groups, ending }
}

/// What a watch whose evaluation found changes records with its held wake: the watch as it now
/// stands, or, when its remarks ran out (`exhausted`), no watch, the ended watch keeping what
/// this pass saw so watching again starts from it, and why it ends.
pub fn held_watch(
    next: Value,
    exhausted: bool,
) -> (Option<Value>, Option<Value>, Option<&'static str>) {
    if exhausted {
        (None, Some(next), Some("comment-limit"))
    } else {
        (Some(next), None, None)
    }
}

/// Whether two watches, as `Watch::to_value` writes them, say the same (`watchesEqual`): an
/// absent list is an empty one and an absent announcement is none.
pub fn watches_equal(left: &Value, right: &Value) -> bool {
    let said = |watch: &Value| {
        let mut watch = watch.as_object().cloned().unwrap_or_default();
        watch.retain(|key, value| match key.as_str() {
            "owedChecks" | "awaitingApproval" => {
                value.as_array().is_none_or(|list| !list.is_empty())
            }
            "approvalAnnounced" => *value != false,
            _ => true,
        });
        watch
    };
    said(left) == said(right)
}

/// What a pass does with a watch it evaluated.
#[derive(Debug, Clone, PartialEq)]
pub enum Settled {
    /// It found changes: its wake waits for the pass's end, with what `held_watch` records.
    Hold {
        next: Option<Value>,
        ended_watch: Option<Value>,
        reason: Option<&'static str>,
    },
    /// Nothing moved, so nothing is written.
    Unchanged,
    /// Nothing to wake for, and the watch as it now stands is recorded.
    Record(Value),
}

/// What an evaluation that left `next` of the watch `saved` does, `changed` when it found
/// anything to wake for and `exhausted` when its remarks ran out.
pub fn settle_report(changed: bool, exhausted: bool, next: Value, saved: &Value) -> Settled {
    if changed {
        let (next, ended_watch, reason) = held_watch(next, exhausted);
        Settled::Hold {
            next,
            ended_watch,
            reason,
        }
    } else if watches_equal(&next, saved) {
        Settled::Unchanged
    } else {
        Settled::Record(next)
    }
}

/// Whether a link's snapshot already says it merged, which ends its watch without the host.
pub fn merged_snapshot(link: &Value) -> bool {
    link["snapshot"]["state"] == "merged"
}

/// Why a watch of a pull request in `detail` ends.
pub fn finish_reason(detail: &Value) -> &'static str {
    if detail["state"] == "merged" {
        "merged"
    } else {
        "closed"
    }
}

/// What a read last saw of a group.
#[derive(Debug, Clone, PartialEq)]
pub struct LastRead {
    /// When its remarks were read.
    pub at: f64,
    /// When its detail was read.
    pub detail_at: f64,
    pub fingerprint: String,
    pub in_flight: bool,
    pub remarks_complete: bool,
    /// Whether the host's fingerprint says there are remarks it has not read.
    pub remarks_waiting: bool,
    pub watches: HashSet<String>,
    pub status: Option<String>,
    pub remarks: Option<String>,
}

/// `ProviderChangeRequestWatchFingerprint`.
#[derive(Debug, Clone, PartialEq)]
pub struct Fingerprint {
    pub status: Option<String>,
    pub remarks: Option<String>,
    pub covers_detail: bool,
}

impl Fingerprint {
    /// The fingerprint a `watchFingerprint` read answered, `None` for an answer that is none.
    pub fn read(answer: &Value) -> Option<Self> {
        let fingerprint = answer.as_object()?;
        Some(Self {
            status: fingerprint
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_owned),
            remarks: fingerprint
                .get("remarks")
                .and_then(Value::as_str)
                .map(str::to_owned),
            covers_detail: fingerprint.get("coversDetail") == Some(&Value::Bool(true)),
        })
    }
}

/// One watch of a group, as the read plan sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadWatch<'a> {
    /// Its `watch_key`.
    pub key: String,
    pub checks_pending: Option<bool>,
    /// Since when its head has had no checks.
    pub checks_awaited_since: Option<&'a str>,
}

/// What a group reads this pass: the detail, and with `activity` its comments too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadPlan {
    pub detail: bool,
    pub activity: bool,
}

/// Whether a watch owes a read that nothing on the host prompts: the no-checks deadline passed, or
/// a push to another branch cleared its answer.
pub fn checks_due(watches: &[ReadWatch<'_>], now: f64, no_checks_ms: f64) -> bool {
    watches.iter().any(|watch| {
        watch.checks_pending.is_none()
            || watch
                .checks_awaited_since
                .is_some_and(|since| now - date_parse(since) >= no_checks_ms)
    })
}

/// `planRead`: everything for a watch the last read did not see, otherwise only what the host's
/// fingerprint or the snapshots say changed, a check deadline that passed, or a quiet group's
/// periodic reread. `no_checks_ms` is how long a head may go without a check.
///
/// Sweeps come more often than upstream's, so what a fingerprint does not cover is read again only
/// every `SLOW_SWEEPS`, as upstream reads it. So are comments right after comments: a burst of
/// them stays one wake, which the limit on comment-only wakes counts on.
pub fn plan_read(
    watches: &[ReadWatch<'_>],
    last: Option<&LastRead>,
    fingerprint: Option<&Fingerprint>,
    group_fingerprint: &str,
    now: f64,
    no_checks_ms: f64,
) -> ReadPlan {
    let Some(last) = last.filter(|last| last.saw(watches)) else {
        return ReadPlan {
            detail: true,
            activity: true,
        };
    };
    let checks_due = checks_due(watches, now, no_checks_ms);
    let detail_due = sweeps_passed(SLOW_SWEEPS, last.detail_at, now);
    let Some(fingerprint) = fingerprint else {
        let read = detail_due
            && (last.in_flight
                || !last.remarks_complete
                || last.fingerprint != group_fingerprint
                || now - last.at >= QUIET_REREAD_MS);
        return ReadPlan {
            detail: read || checks_due,
            activity: read,
        };
    };
    let activity = sweeps_passed(SLOW_SWEEPS, last.at, now)
        && (last.remarks != fingerprint.remarks
            || !last.remarks_complete
            || now - last.at >= FINGERPRINT_REREAD_MS);
    ReadPlan {
        detail: activity
            || checks_due
            || last.status != fingerprint.status
            || (detail_due && last.in_flight && !fingerprint.covers_detail),
        activity,
    }
}

/// Whether a read needs a fresh view of every review thread's tail: a watch the last read did
/// not see, or remarks the host says changed.
pub fn fresh_tails(
    watches: &[ReadWatch<'_>],
    last: Option<&LastRead>,
    fingerprint: Option<&Fingerprint>,
) -> bool {
    last.is_none_or(|last| !last.saw(watches))
        || fingerprint
            .is_some_and(|fingerprint| last.is_some_and(|last| last.remarks != fingerprint.remarks))
}

/// How long a read reuses review thread tails: as long as its group goes between rereads.
pub fn tails_reread_ms(fingerprint: Option<&Fingerprint>) -> f64 {
    if fingerprint.is_none() {
        QUIET_REREAD_MS
    } else {
        FINGERPRINT_REREAD_MS
    }
}

/// A detail read that landed, as the group remembers it.
#[derive(Debug, Clone, PartialEq)]
pub struct Landed<'a> {
    pub plan: ReadPlan,
    pub now: f64,
    /// When the review thread tails the read kept were read.
    pub tails_fetched_at: Option<f64>,
    pub fingerprint: Option<&'a Fingerprint>,
    /// The group's `group_fingerprint`.
    pub group_fingerprint: &'a str,
    pub watches: HashSet<String>,
    pub detail: &'a Value,
    /// Whether the activity read gave every remark.
    pub remarks_read: bool,
}

impl LastRead {
    /// Whether it saw every one of `watches`.
    pub fn saw(&self, watches: &[ReadWatch<'_>]) -> bool {
        watches
            .iter()
            .all(|watch| self.watches.contains(&watch.key))
    }

    /// The host's `fingerprint` left nothing to read, so what the group's snapshots say now
    /// (`group_fingerprint`) is no news either. Remarks can still wait for their turn.
    pub fn unchanged(&mut self, fingerprint: &Fingerprint, group_fingerprint: &str) {
        self.fingerprint = group_fingerprint.to_owned();
        self.remarks_waiting = self.remarks != fingerprint.remarks;
    }

    /// What a landed read leaves of a group: when its remarks were read, which stays the last
    /// read's when it read no activity, and whether the host was still working on it.
    pub fn after(last: Option<&LastRead>, read: Landed<'_>) -> Self {
        let checks = read.detail["checks"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let says = read.fingerprint.and_then(|f| f.remarks.clone());
        // Without an activity read, the remarks are still those of the last one.
        let remarks = match last {
            Some(last) if !read.plan.activity => last.remarks.clone(),
            _ => says.clone(),
        };
        Self {
            at: match last {
                Some(last) if !read.plan.activity => last.at,
                _ => read.tails_fetched_at.unwrap_or(read.now),
            },
            detail_at: read.now,
            fingerprint: read.group_fingerprint.to_owned(),
            in_flight: read.detail["mergeability"] == "unknown"
                || checks.iter().any(|check| check["status"] == "pending"),
            remarks_complete: if read.plan.activity {
                read.remarks_read
            } else {
                last.is_some_and(|last| last.remarks_complete)
            },
            remarks_waiting: read.fingerprint.is_some() && remarks != says,
            watches: read.watches,
            status: read.fingerprint.and_then(|f| f.status.clone()),
            remarks,
        }
    }
}

/// A read's failure, as the host's client reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure<'a> {
    /// `PullRequestUnavailableError` or `PullRequestOperationError`; empty when the read failed
    /// otherwise.
    pub tag: &'a str,
    pub reason: Option<&'a str>,
    pub provider_reason: Option<&'a str>,
    pub message: &'a str,
}

impl Failure<'_> {
    /// The reason of the failure's provider error, as `providerFailureReason` reads it.
    pub fn provider_reason(&self) -> Option<&str> {
        (self.tag == "PullRequestOperationError")
            .then_some(self.provider_reason)
            .flatten()
    }

    /// Whether the host's rate limit holds.
    pub fn rate_limited(&self) -> bool {
        self.provider_reason() == Some("rate-limited")
    }
}

/// What a failed detail read does to watches the host still has to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailFailure {
    /// The host's rate limit holds: the next pass reads again, counting nothing.
    Wait,
    /// A transport or host failure, or a bridge that is not answering, which can outlast the
    /// failure limit: the watch stays for recovery, its count cleared.
    Keep,
    /// One more failure in a row, which gives up at `READ_FAILURE_LIMIT`.
    Count,
}

/// What a failed detail read does.
pub fn detail_failure(failure: &Failure<'_>) -> DetailFailure {
    let reason = failure.provider_reason();
    if reason == Some("rate-limited") {
        DetailFailure::Wait
    } else if reason == Some("failed") || failure.tag.is_empty() {
        DetailFailure::Keep
    } else {
        DetailFailure::Count
    }
}

/// Whether `failures` reads in a row end a watch.
pub fn gives_up(failures: u32) -> bool {
    failures >= READ_FAILURE_LIMIT
}

/// What a pass does after a failed detail read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailedRead {
    /// The host's rate limit holds, which is no failure of the watch's.
    Wait,
    /// The watch stays, and the failure is reported.
    Keep,
    /// It failed too often in a row: the watch gives up.
    GiveUp,
}

/// Each group's failed detail reads in a row, by `group_key`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ReadFailures(HashMap<String, u32>);

impl ReadFailures {
    /// A detail read of the group failed. A group that gives up keeps its count until `clear`, so
    /// one whose watches could not be ended gives up again at its next failure.
    pub fn failed(&mut self, group_key: &str, failure: &Failure<'_>) -> FailedRead {
        match detail_failure(failure) {
            DetailFailure::Wait => FailedRead::Wait,
            DetailFailure::Keep => {
                self.clear(group_key);
                FailedRead::Keep
            }
            DetailFailure::Count => {
                let failures = self.0.entry(group_key.to_owned()).or_insert(0);
                *failures += 1;
                if gives_up(*failures) {
                    FailedRead::GiveUp
                } else {
                    FailedRead::Keep
                }
            }
        }
    }

    /// The group was read, or its watches ended.
    pub fn clear(&mut self, group_key: &str) {
        self.0.remove(group_key);
    }

    /// Forgets the groups a full pass no longer finds.
    pub fn retain(&mut self, present: impl Fn(&str) -> bool) {
        self.0.retain(|key, _| present(key));
    }
}

/// A watch's life, logged when it ends.
#[derive(Debug, Clone, PartialEq)]
pub struct Life {
    pub thread_id: String,
    pub pull_request: String,
    pub started_at: f64,
    pub wakes: u32,
    pub reads: u32,
}

impl Life {
    /// How many minutes it has lasted at `now`, to the nearest one.
    pub fn minutes(&self, now: f64) -> f64 {
        ((now - self.started_at) / 60_000.0).round().max(0.0)
    }
}

/// The lives of the watches seen since the server started, by `life_key`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Lives(HashMap<String, Life>);

impl Lives {
    /// The watch's life, which begins when it is first seen.
    pub fn of(&mut self, thread_id: &str, key: &Key, started_at: &str) -> &mut Life {
        self.0
            .entry(life_key(thread_id, key, started_at))
            .or_insert_with(|| Life {
                thread_id: thread_id.to_owned(),
                pull_request: key.text(),
                started_at: date_parse(started_at),
                wakes: 0,
                reads: 0,
            })
    }

    /// Whether a watch with this `life_key` was seen and has not ended.
    pub fn lived(&self, life_key: &str) -> bool {
        self.0.contains_key(life_key)
    }

    /// The watch ended: its life, forgotten here.
    pub fn end(&mut self, thread_id: &str, key: &Key, started_at: &str) -> Life {
        let life = self.of(thread_id, key, started_at).clone();
        self.0.remove(&life_key(thread_id, key, started_at));
        life
    }

    /// The lives a full pass no longer finds in `present`, by `life_key`, forgotten here: their
    /// watches were stopped.
    pub fn stopped(&mut self, present: &HashSet<String>) -> Vec<Life> {
        let gone: Vec<String> = self
            .0
            .keys()
            .filter(|key| !present.contains(*key))
            .cloned()
            .collect();
        gone.iter().filter_map(|key| self.0.remove(key)).collect()
    }
}

/// `readThreadWatches`' pull requests: the watched links of `linked`, each with its `group_key`
/// and its key's text.
pub fn watched_groups(linked: &[LinkedThread]) -> Vec<(String, String)> {
    linked
        .iter()
        .flat_map(|thread| {
            thread.pull_requests.iter().filter_map(|link| {
                let pull_request = watched_link(link, None)?.0.text();
                Some((group_key(&thread.project_id, &pull_request), pull_request))
            })
        })
        .collect()
}

/// `giveUp`'s wake, its text and notification: a host the server cannot use says why in the
/// host's own setup instruction, never a subprocess's output; any other failure counts the
/// reads. `app` is what the text calls the app.
pub fn give_up(app: &str, number: u64, url: &str, failure: &Failure<'_>) -> (String, Value) {
    let unusable = (failure.tag == "PullRequestUnavailableError"
        && failure.reason != Some("provider-unsupported"))
    .then_some(failure.message);
    let text = match unusable {
        None => format!(
            "{app} stopped watching pull request #{number} ({url}) because it failed to read it from the host {READ_FAILURE_LIMIT} times in a row. Check it yourself, and call watch_pull_request only if it is still open."
        ),
        Some(unusable) => format!(
            "{app} stopped watching pull request #{number} ({url}) because the {app} server cannot use the host: {unusable} Fix that on the server, then call watch_pull_request only if it is still open."
        ),
    };
    let summary = format!(
        "#{number}: stopped watching, {}",
        if unusable.is_none() {
            "could not read it"
        } else {
            "host not set up on the server"
        }
    );
    let notification = json!({
        "source": { "kind": "monitor" },
        "outcome": "failed",
        "summary": summary,
    });
    (text, notification)
}

/// The comments of a review thread past its first page.
#[derive(Debug, Clone, PartialEq)]
pub struct Tail {
    pub count: u64,
    pub comments: Vec<Value>,
}

/// A group's review thread tails, with when they were read and the newest visible remark then.
#[derive(Debug, Clone, PartialEq)]
pub struct Tails {
    pub fetched_at: f64,
    pub visible_through: f64,
    pub tails: HashMap<String, Tail>,
}

/// Whether an activity read leaves remarks it cannot finish: comment cursors cannot account for
/// missing threads, so a truncated read finishes only when the host confirms every thread was
/// listed.
pub fn remarks_unfinishable(activity: &Value) -> bool {
    activity["commentsTruncated"] == true && activity["reviewThreadsTruncated"] != false
}

/// When the newest of `comments` was written or edited.
pub fn visible_through(comments: &[Value]) -> f64 {
    comments.iter().fold(0.0_f64, |latest, comment| {
        let at = comment["editedAt"]
            .as_str()
            .or(comment["createdAt"].as_str())
            .unwrap_or_default();
        latest.max(date_parse(at))
    })
}

/// The review threads of an activity read with comments past their first page.
pub fn paginated(threads: &[Value]) -> Vec<&Value> {
    threads
        .iter()
        .filter(|thread| !thread["nextCommentsCursor"].is_null())
        .collect()
}

/// How many comments a review thread has.
pub fn comment_count(thread: &Value) -> u64 {
    thread["commentCount"].as_u64().unwrap_or(0)
}

/// The cached tails a read reuses, with when they were read: all tails share one watermark, so
/// newer visible remarks or a changed thread refresh the whole group before any remarks can
/// advance it, and none outlive `reread_ms`.
pub fn reusable_tails(
    cached: Option<&Tails>,
    now: f64,
    reread_ms: f64,
    visible_through: f64,
    paginated: &[&Value],
) -> Option<(f64, HashMap<String, Tail>)> {
    let cached = cached?;
    let reuse = now - cached.fetched_at < reread_ms
        && cached.visible_through == visible_through
        && cached.tails.len() == paginated.len()
        && paginated.iter().all(|thread| {
            cached
                .tails
                .get(thread["id"].as_str().unwrap_or_default())
                .is_some_and(|tail| tail.count == comment_count(thread))
        });
    reuse.then(|| (cached.fetched_at, cached.tails.clone()))
}

/// A comment of a review thread's later page as a remark, kept in `read` by its id: a comment
/// read again replaces the one read before, in its place.
pub fn keep_page_comment(read: &mut Vec<(String, Value)>, thread: &Value, comment: &Value) {
    let mut comment = comment.clone();
    comment["kind"] = json!("review-comment");
    comment["path"] = thread["path"].clone();
    comment["reviewState"] = Value::Null;
    let comment_id = comment["id"].as_str().unwrap_or_default().to_owned();
    match read.iter_mut().find(|(seen, _)| *seen == comment_id) {
        Some((_, kept)) => *kept = comment,
        None => read.push((comment_id, comment)),
    }
}

/// Whether a review thread's first page, the comments read past it and those the host hid
/// account for every comment it has.
pub fn tail_complete(thread: &Value, read: usize, hidden: u64) -> bool {
    let shown = thread["comments"].as_array().map_or(0, Vec::len) as u64;
    shown + read as u64 + hidden >= comment_count(thread)
}

/// Remarks oldest first, by when each was written.
pub fn sort_remarks(remarks: &mut [Value]) {
    remarks.sort_by(|left, right| {
        left["createdAt"]
            .as_str()
            .unwrap_or_default()
            .cmp(right["createdAt"].as_str().unwrap_or_default())
    });
}

/// Each thread's merge and close commands, by item, with the pull requests each names (`None`:
/// any), and the commands that finished. One counts while it runs and, if it succeeded, until
/// the read at its end.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct AgentEnds {
    commands: HashMap<String, HashMap<String, Option<HashSet<u64>>>>,
    finished: HashSet<String>,
}

impl AgentEnds {
    /// `endedByAgent`: whether the thread's agent merged or closed pull request `number` itself,
    /// which needs no wake.
    pub fn ended_by_agent(&self, thread_id: &str, number: u64) -> bool {
        self.commands.get(thread_id).is_some_and(|commands| {
            commands.values().any(|named| {
                named
                    .as_ref()
                    .is_none_or(|numbers| numbers.contains(&number))
            })
        })
    }

    /// A merge or close command of the thread's was reported, naming `named`: whether it ended
    /// now, so the thread's watches read at once. A command reported after it finished is
    /// ignored.
    pub fn command(
        &mut self,
        thread_id: &str,
        item_id: &str,
        named: Option<HashSet<u64>>,
        active: bool,
    ) -> bool {
        if self.finished.contains(item_id) {
            return false;
        }
        self.commands
            .entry(thread_id.to_owned())
            .or_default()
            .insert(item_id.to_owned(), named);
        if active {
            return false;
        }
        self.finished.insert(item_id.to_owned());
        true
    }

    /// The command no longer counts: it failed, or the read at its end is done.
    pub fn done(&mut self, thread_id: &str, item_id: &str) {
        if let Some(commands) = self.commands.get_mut(thread_id) {
            commands.remove(item_id);
            if commands.is_empty() {
                self.commands.remove(thread_id);
            }
        }
    }

    /// A run of the thread ended: a command it ran without reporting its end no longer counts,
    /// since a run can stop before its command reports that it ended.
    pub fn run_ended(&mut self, thread_id: &str) {
        let Self { commands, finished } = self;
        if let Some(thread) = commands.get_mut(thread_id) {
            thread.retain(|id, _| finished.contains(id));
            if thread.is_empty() {
                commands.remove(thread_id);
            }
        }
    }
}

/// The pull requests a committed `thread.pull-request-synced` of `thread_id` watches that no
/// watch of it has lived yet (`known` tells a `life_key` that has), each once: a watch's first
/// read is its baseline, so it reads now, since checks that finish before the next sweep would
/// otherwise be taken as old news and never wake the thread.
pub fn unread_watches(
    thread_id: &str,
    payload: &Value,
    known: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut unread: Vec<String> = Vec::new();
    for link in payload["pullRequests"].as_array().into_iter().flatten() {
        if !visible(link) {
            continue;
        }
        let (Some(key), Some(started_at)) = (Key::of(link), link["watch"]["startedAt"].as_str())
        else {
            continue;
        };
        if !known(&life_key(thread_id, &key, started_at)) && !unread.contains(&key.text()) {
            unread.push(key.text());
        }
    }
    unread
}

/// `sendHeld`'s threads: a pass's wakes by the thread each wakes, in the order each thread first
/// appears, so each gets one for everything the pass found.
pub fn by_thread<T>(items: Vec<T>, thread_of: impl Fn(&T) -> &str) -> Vec<Vec<T>> {
    let mut threads: Vec<(String, Vec<T>)> = Vec::new();
    for item in items {
        let thread = thread_of(&item).to_owned();
        match threads.iter_mut().find(|(id, _)| *id == thread) {
            Some((_, items)) => items.push(item),
            None => threads.push((thread, vec![item])),
        }
    }
    threads.into_iter().map(|(_, items)| items).collect()
}
