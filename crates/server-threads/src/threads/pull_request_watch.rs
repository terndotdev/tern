//! The pull request watches (`PullRequestWatchReactor.ts`): every two minutes, and at once for a
//! new watch or when an agent's merge or close command ends, Rust reads each watched pull
//! request from its host, evaluates what changed since the watch last looked
//! (`tern_server_vcs::pull_requests::watch`), and records it with the wake it owes as
//! `thread.pull-request-watch.sync`, which queues the wake as the agent's message
//! (`watches`). A pass holds its wakes back and sends each thread one for everything it found.
//!
//! The GitHub reads run in `tern-server-vcs`. Left out: the host
//! change feeds (`pullRequests.changes`, which only a GitHub app sign-in on github.com streams),
//! so a watch hears of a change at the next sweep, and the read cache's invalidation, which the
//! bridge keeps off.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::StreamExt;
use jiff::Timestamp;
use serde_json::{Value, json};

use super::Threads;
use super::command::{Command, Kind};
use super::pull_request_sync::{
    LinkedThread, linked_threads, reference, terminal_run, work_active,
};
use super::watches::{WakeDraft, WatchEntry, WatchSync, wake_message};
use tern_server_projection::reads::command_indicates_failure;
use tern_server_vcs::pull_requests::watch::{
    Change, Detail, NO_CHECKS_MS, Remark, Wake, Watch, combine, end_message, evaluate, message,
};
use tern_server_vcs::pull_requests::{APP_NAME, Key, date_parse, shell, visible};
use tern_server_vcs::source_control::{ReadFailure, SourceControl};

/// Checks take minutes; faster sweeps waste the account's shared host quota.
const SWEEP_INTERVAL: Duration = Duration::from_secs(2 * 60);
const READ_FAILURE_LIMIT: u32 = 8;
/// Group reads in flight at once, inside the host's own request limit.
const GROUP_READS: usize = 4;
/// Without fingerprints, reread quiet pull requests on snapshot changes or this often.
const QUIET_REREAD_MS: f64 = 10.0 * 60_000.0;
/// Reread despite unchanged fingerprints; they miss review-thread comment edits.
const FINGERPRINT_REREAD_MS: f64 = 30.0 * 60_000.0;

#[derive(Clone)]
struct Target {
    thread: LinkedThread,
    link: Value,
    key: Key,
    watch: Watch,
    watch_value: Value,
}

impl Target {
    fn watch_key(&self) -> String {
        format!("{} {}", self.thread.id, self.watch.started_at)
    }

    fn life_key(&self) -> String {
        life_key(&self.thread.id, &self.key, &self.watch.started_at)
    }

    fn number(&self) -> u64 {
        self.key.number
    }

    fn url(&self) -> &str {
        self.link["url"].as_str().unwrap_or_default()
    }

    /// `checksPendingBeforeOf`: lets the decision tell that a push cleared the answer while
    /// this read was in flight.
    fn checks_pending_before(&self) -> Option<bool> {
        self.watch_value
            .get("checksPending")
            .and_then(Value::as_bool)
    }
}

fn life_key(thread_id: &str, key: &Key, started_at: &str) -> String {
    format!("{thread_id} {} {started_at}", key.text())
}

#[derive(Clone)]
struct Group {
    key: String,
    targets: Vec<Target>,
    fingerprint: String,
}

#[derive(Clone)]
struct LastRead {
    at: f64,
    fingerprint: String,
    in_flight: bool,
    remarks_complete: bool,
    watches: HashSet<String>,
    status: Option<String>,
    remarks: Option<String>,
}

/// `ProviderChangeRequestWatchFingerprint`.
#[derive(Clone)]
struct Fingerprint {
    status: Option<String>,
    remarks: Option<String>,
    covers_detail: bool,
}

struct Plan {
    detail: bool,
    activity: bool,
}

/// A wake with whether it reports remarks.
#[derive(Clone)]
struct Owed {
    wake: Wake,
    includes_remarks: bool,
}

/// A wake a pass holds back so each thread gets one for everything the pass found.
struct Held {
    group_key: String,
    target: Target,
    next: Option<Value>,
    ended_watch: Option<Value>,
    wake: Owed,
    reason: Option<&'static str>,
}

/// A watch's life, logged when it ends.
struct Life {
    thread_id: String,
    pull_request: String,
    started_at: f64,
    wakes: u32,
    reads: u32,
}

#[derive(Clone)]
struct Tail {
    count: u64,
    comments: Vec<Value>,
}

struct Tails {
    fetched_at: f64,
    visible_through: f64,
    tails: HashMap<String, Tail>,
}

#[derive(Default)]
struct State {
    lives: HashMap<String, Life>,
    read_failures: HashMap<String, u32>,
    last_reads: HashMap<String, LastRead>,
    /// Each thread's merge and close commands, by item, with the pull requests each names
    /// (`None`: any). One counts while it runs and, if it succeeded, until the read at its end.
    agent_ends: HashMap<String, HashMap<String, Option<HashSet<u64>>>>,
    finished_commands: HashSet<String>,
    thread_tails: HashMap<String, Tails>,
}

impl State {
    fn begin_pass(&mut self, unfinished: &mut bool) {
        // A pass can cache reads before its held wakes reach the database.
        // A retry must read from the saved watch again if that pass was dropped.
        if std::mem::replace(unfinished, true) {
            self.last_reads.clear();
            self.thread_tails.clear();
        }
    }
}

pub struct PullRequestWatches {
    threads: Arc<Threads>,
    source_control: Arc<SourceControl>,
    state: Mutex<State>,
    reported_poison: AtomicBool,
    /// A pass reads watches and records new ones, so passes must not overlap.
    passes: tokio::sync::Mutex<bool>,
    writes: Arc<tokio::sync::RwLock<()>>,
}

/// Once dispatch starts, let it finish even if the pass awaiting it is dropped.
/// The next pass waits for it before reading the saved watches again.
async fn finish_watch_write(
    writes: &Arc<tokio::sync::RwLock<()>>,
    write: impl Future<Output = Result<(), String>> + Send + 'static,
) -> Result<(), String> {
    let guard = writes.clone().read_owned().await;
    tokio::spawn(async move {
        let _guard = guard;
        write.await
    })
    .await
    .map_err(|error| format!("the pull request watch write stopped: {error}"))?
}

fn now_ms() -> f64 {
    Timestamp::now().as_millisecond() as f64
}

fn snapshot_fingerprint(target: &Target) -> String {
    let snapshot = &target.link["snapshot"];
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

/// `planRead`.
fn plan_read(
    group: &Group,
    last: Option<&LastRead>,
    fingerprint: Option<&Fingerprint>,
    now: f64,
) -> Plan {
    let Some(last) = last.filter(|last| {
        group
            .targets
            .iter()
            .all(|target| last.watches.contains(&target.watch_key()))
    }) else {
        return Plan {
            detail: true,
            activity: true,
        };
    };
    // Nothing on the host changes when the no-checks deadline passes, or when a push to another
    // branch clears a watch's answer, so either alone prompts a read.
    let checks_due = group.targets.iter().any(|target| {
        target.watch.checks_pending.is_none()
            || target
                .watch
                .checks_awaited_since
                .as_ref()
                .and_then(Option::as_deref)
                .is_some_and(|since| now - date_parse(since) >= NO_CHECKS_MS)
    });
    let Some(fingerprint) = fingerprint else {
        let read = last.in_flight
            || !last.remarks_complete
            || last.fingerprint != group.fingerprint
            || now - last.at >= QUIET_REREAD_MS;
        return Plan {
            detail: read || checks_due,
            activity: read,
        };
    };
    let activity = last.remarks != fingerprint.remarks
        || !last.remarks_complete
        || now - last.at >= FINGERPRINT_REREAD_MS;
    Plan {
        detail: activity
            || checks_due
            || last.status != fingerprint.status
            || (last.in_flight && !fingerprint.covers_detail),
        activity,
    }
}

/// `watchesEqual`: an absent list is an empty one and an absent announcement is none.
fn watches_equal(left: &Watch, right: &Watch) -> bool {
    let list = |items: &Option<Vec<String>>| items.clone().unwrap_or_default();
    left.started_at == right.started_at
        && left.head_sha == right.head_sha
        && left.failed_checks == right.failed_checks
        && left.passed == right.passed
        && left.passed_checks == right.passed_checks
        && list(&left.owed_checks) == list(&right.owed_checks)
        && list(&left.awaiting_approval) == list(&right.awaiting_approval)
        && left.approval_announced.unwrap_or(false) == right.approval_announced.unwrap_or(false)
        && left.remarks_through == right.remarks_through
        && left.remark_ids == right.remark_ids
        && left.conflicting == right.conflicting
        && left.rebase_required == right.rebase_required
        && left.merge_queue_removal_id == right.merge_queue_removal_id
        && left.wakes == right.wakes
        && left.awaiting_baseline == right.awaiting_baseline
        && left.checks_awaited_since == right.checks_awaited_since
        && left.checks_pending == right.checks_pending
        && left.until == right.until
}

/// `endsWithoutRead`: a merged snapshot still gets one read, so the wake can name the merge.
fn ends_without_read(target: &Target) -> Option<&'static str> {
    if target.thread.settled {
        Some("settled")
    } else if target.thread.subagent {
        Some("subagent")
    } else {
        None
    }
}

/// The reason of a failure's provider error, as `providerFailureReason` reads it.
fn provider_reason(failure: &ReadFailure) -> Option<&str> {
    (failure.tag == "PullRequestOperationError")
        .then_some(failure.provider_reason.as_deref())
        .flatten()
}

impl PullRequestWatches {
    /// Starts the sweeps: one now, then two minutes after each ends.
    pub fn start(threads: Arc<Threads>, source_control: Arc<SourceControl>) -> Arc<Self> {
        let watches = Arc::new(Self {
            threads,
            source_control,
            state: Mutex::default(),
            reported_poison: AtomicBool::new(false),
            passes: tokio::sync::Mutex::new(false),
            writes: Arc::default(),
        });
        let sweeper = watches.clone();
        tokio::spawn(async move {
            loop {
                sweeper.pass(None).await;
                tokio::time::sleep(SWEEP_INTERVAL).await;
            }
        });
        watches
    }

    fn state(&self) -> Result<MutexGuard<'_, State>, String> {
        self.state.lock().map_err(|_| {
            let error =
                "pull request watch state is poisoned; restart the server to resume watches";
            if !self.reported_poison.swap(true, Ordering::Relaxed) {
                tracing::error!("{error}");
            }
            error.to_owned()
        })
    }

    async fn read(&self, method: &str, input: Value) -> Result<Value, ReadFailure> {
        match self
            .source_control
            .read_pull_request(self.threads.db(), method, input, json!({}))
            .await
        {
            Some(answer) => answer,
            None => Err(ReadFailure {
                message: "tern-server has not started its GitHub client".to_owned(),
                ..ReadFailure::default()
            }),
        }
    }

    fn life(&self, target: &Target) {
        let Ok(mut state) = self.state() else {
            return;
        };
        state
            .lives
            .entry(target.life_key())
            .or_insert_with(|| Life {
                thread_id: target.thread.id.clone(),
                pull_request: target.key.text(),
                started_at: date_parse(&target.watch.started_at),
                wakes: 0,
                reads: 0,
            });
    }

    fn woke(&self, target: &Target) {
        self.life(target);
        if let Ok(mut state) = self.state()
            && let Some(life) = state.lives.get_mut(&target.life_key())
        {
            life.wakes += 1;
        }
    }

    fn report_end(life: &Life, reason: &str) {
        let now = now_ms();
        tracing::info!(
            thread = life.thread_id,
            pull_request = life.pull_request,
            reason,
            minutes = ((now - life.started_at) / 60_000.0).round().max(0.0),
            wakes = life.wakes,
            reads = life.reads,
            "pull request watch ended"
        );
    }

    fn ended(&self, target: &Target, reason: &str) {
        self.life(target);
        let Ok(mut state) = self.state() else {
            return;
        };
        let life = state.lives.remove(&target.life_key());
        if let Some(life) = life {
            Self::report_end(&life, reason);
        }
    }

    /// `endedByAgent`: the agent needs no wake for a merge or close it made itself.
    fn ended_by_agent(&self, target: &Target) -> Result<bool, String> {
        Ok(self
            .state()?
            .agent_ends
            .get(&target.thread.id)
            .is_some_and(|commands| {
                commands.values().any(|named| {
                    named
                        .as_ref()
                        .is_none_or(|numbers| numbers.contains(&target.number()))
                })
            }))
    }

    fn entry(
        target: &Target,
        next: Option<Value>,
        ended_watch: Option<Value>,
        includes_remarks: bool,
    ) -> WatchEntry {
        WatchEntry {
            key: target.key.clone(),
            started_at: target.watch.started_at.clone(),
            watch: next,
            checks_pending_before: target.checks_pending_before(),
            ended_watch,
            includes_remarks,
        }
    }

    async fn dispatch_sync(
        &self,
        thread_id: &str,
        entries: Vec<WatchEntry>,
        wake: Option<(Wake, Option<Vec<Value>>)>,
    ) -> Result<(), String> {
        drop(self.state()?);
        let uuid = uuid::Uuid::new_v4();
        let wake = wake.map(|(wake, sections)| {
            Box::new(wake_message(
                &entries,
                WakeDraft {
                    message_id: format!("message:pr-watch:{uuid}"),
                    text: wake.text,
                    notification: wake.notification,
                    sections,
                },
            ))
        });
        let command = Command {
            command_id: format!("server:pr-watch:{thread_id}:{uuid}"),
            thread_id: thread_id.to_owned(),
            kind: Kind::PullRequestWatchSync(Box::new(WatchSync { entries, wake })),
        };
        let threads = self.threads.clone();
        finish_watch_write(&self.writes, async move {
            threads.dispatch_server(command).await
        })
        .await
    }

    /// `record`: applied only while the same watch is on, so a stop or restart that lands
    /// during the host read wins.
    async fn record(
        &self,
        target: &Target,
        next: Option<Value>,
        wake: Option<Owed>,
        ended_watch: Option<Value>,
    ) -> Result<(), String> {
        let includes_remarks = wake.as_ref().is_some_and(|wake| wake.includes_remarks);
        let entries = vec![Self::entry(target, next, ended_watch, includes_remarks)];
        self.dispatch_sync(
            &target.thread.id,
            entries,
            wake.map(|owed| (owed.wake, None)),
        )
        .await
    }

    /// `giveUp`.
    async fn give_up(&self, target: &Target, failure: &ReadFailure) -> Result<(), String> {
        // The message is the host's own setup instruction, never a subprocess's output.
        let unusable = (failure.tag == "PullRequestUnavailableError"
            && failure.reason.as_deref() != Some("provider-unsupported"))
        .then_some(failure.message.as_str());
        let (number, url) = (target.number(), target.url());
        let text = match unusable {
            None => format!(
                "{APP_NAME} stopped watching pull request #{number} ({url}) because it failed to read it from the host {READ_FAILURE_LIMIT} times in a row. Check it yourself, and call watch_pull_request only if it is still open."
            ),
            Some(unusable) => format!(
                "{APP_NAME} stopped watching pull request #{number} ({url}) because the {APP_NAME} server cannot use the host: {unusable} Fix that on the server, then call watch_pull_request only if it is still open."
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
        let wake = Owed {
            wake: Wake {
                text,
                notification: json!({
                    "source": { "kind": "monitor" },
                    "outcome": "failed",
                    "summary": summary,
                }),
            },
            includes_remarks: false,
        };
        let result = match self.record(target, None, Some(wake), None).await {
            Ok(()) => {
                self.woke(target);
                Ok(())
            }
            Err(_) => self.record(target, None, None, None).await,
        };
        if result.is_ok() {
            self.ended(target, "unreadable");
        }
        result
    }

    /// `readRemarks`: every remark, the review threads' later pages included, or `None` when a
    /// read could have missed some.
    async fn read_remarks(
        &self,
        key: &str,
        reference: &Value,
        activity: &Value,
        now: f64,
        reread_ms: f64,
    ) -> Option<Vec<Value>> {
        let remarks = self
            .read_remarks_once(key, reference, activity, now, reread_ms)
            .await;
        if remarks.is_none() {
            // A retry must refresh every tail before advancing the shared remark watermark.
            self.state().ok()?.thread_tails.remove(key);
        }
        remarks
    }

    async fn read_remarks_once(
        &self,
        key: &str,
        reference: &Value,
        activity: &Value,
        now: f64,
        reread_ms: f64,
    ) -> Option<Vec<Value>> {
        // Comment cursors cannot account for missing threads. Only finish a truncated read
        // when the host confirms that every thread was listed.
        if activity["commentsTruncated"] == true && activity["reviewThreadsTruncated"] != false {
            return None;
        }
        let comments = activity["comments"].as_array().cloned().unwrap_or_default();
        let visible_through = comments.iter().fold(0.0_f64, |latest, comment| {
            let at = comment["editedAt"]
                .as_str()
                .or(comment["createdAt"].as_str())
                .unwrap_or_default();
            latest.max(date_parse(at))
        });
        let threads = activity["reviewThreads"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let paginated: Vec<&Value> = threads
            .iter()
            .filter(|thread| !thread["nextCommentsCursor"].is_null())
            .collect();
        let count_of = |thread: &Value| thread["commentCount"].as_u64().unwrap_or(0);
        // All tails share one watermark, so newer visible remarks or a changed thread must
        // refresh the entire group before any remarks can advance it.
        let cached: Option<(f64, HashMap<String, Tail>)> = {
            let state = self.state().ok()?;
            state.thread_tails.get(key).and_then(|cached| {
                let reuse = now - cached.fetched_at < reread_ms
                    && cached.visible_through == visible_through
                    && cached.tails.len() == paginated.len()
                    && paginated.iter().all(|thread| {
                        cached
                            .tails
                            .get(thread["id"].as_str().unwrap_or_default())
                            .is_some_and(|tail| tail.count == count_of(thread))
                    });
                reuse.then(|| (cached.fetched_at, cached.tails.clone()))
            })
        };
        let mut tails = HashMap::new();
        let mut remarks = comments;
        for thread in paginated {
            let id = thread["id"].as_str().unwrap_or_default().to_owned();
            let count = count_of(thread);
            let tail = match cached.as_ref().and_then(|(_, tails)| tails.get(&id)) {
                Some(tail) => tail.clone(),
                None => {
                    let mut cursor = thread["nextCommentsCursor"].as_str().map(str::to_owned);
                    let mut read: Vec<(String, Value)> = Vec::new();
                    let mut cursors = HashSet::new();
                    let mut hidden = 0;
                    while let Some(at) = cursor {
                        if !cursors.insert(at.clone()) {
                            return None;
                        }
                        let mut input = reference.clone();
                        input["threadId"] = json!(id);
                        input["cursor"] = json!(at);
                        let page = match self.read("threadComments", input).await {
                            Ok(page) => page,
                            Err(failure) => {
                                tracing::warn!(reason = %failure.message, "pull request watch comment pagination failed");
                                return None;
                            }
                        };
                        for comment in page["comments"].as_array().into_iter().flatten() {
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
                        hidden += page["hiddenCount"].as_u64().unwrap_or(0);
                        cursor = page["nextCursor"].as_str().map(str::to_owned);
                    }
                    let shown = thread["comments"].as_array().map_or(0, Vec::len) as u64;
                    if shown + read.len() as u64 + hidden < count {
                        return None;
                    }
                    Tail {
                        count,
                        comments: read.into_iter().map(|(_, comment)| comment).collect(),
                    }
                }
            };
            remarks.extend(tail.comments.iter().cloned());
            tails.insert(id, tail);
        }
        self.state().ok()?.thread_tails.insert(
            key.to_owned(),
            Tails {
                fetched_at: cached.map_or(now, |(at, _)| at),
                visible_through,
                tails,
            },
        );
        remarks.sort_by(|left, right| {
            left["createdAt"]
                .as_str()
                .unwrap_or_default()
                .cmp(right["createdAt"].as_str().unwrap_or_default())
        });
        Some(remarks)
    }

    /// `finished`: the pull request merged or closed.
    async fn finished(
        &self,
        group_key: &str,
        target: &Target,
        detail: &Value,
        held: &Mutex<Vec<Held>>,
    ) -> Result<(), String> {
        let reason = if detail["state"] == "merged" {
            "merged"
        } else {
            "closed"
        };
        if self.ended_by_agent(target)? {
            self.record(target, None, None, None).await?;
            self.ended(target, reason);
            return Ok(());
        }
        held.lock()
            .map_err(|_| "the pending watch wakes were poisoned")?
            .push(Held {
                group_key: group_key.to_owned(),
                target: target.clone(),
                next: None,
                ended_watch: None,
                wake: Owed {
                    wake: end_message(target.number(), target.url(), detail),
                    includes_remarks: false,
                },
                reason: Some(reason),
            });
        Ok(())
    }

    /// `eachTarget`'s failure: whether the step landed; a failed one forgets the group's read.
    fn landed(&self, group_key: &str, target: &Target, result: Result<(), String>) -> bool {
        let Err(error) = result else { return true };
        if let Ok(mut state) = self.state() {
            state.last_reads.remove(group_key);
        }
        tracing::warn!(thread = target.thread.id, pull_request = group_key, %error, "pull request watch update failed");
        false
    }

    /// `endMergedSnapshots`: a merged pull request's watch holds its thread from settling, so it
    /// must not wait out the host. The group left.
    async fn end_merged_snapshots(&self, group: &Group, held: &Mutex<Vec<Held>>) -> Group {
        let (merged, rest): (Vec<Target>, Vec<Target>) = group
            .targets
            .iter()
            .cloned()
            .partition(|target| target.link["snapshot"]["state"] == "merged");
        let merged_group = Group {
            targets: merged,
            ..group.clone()
        };
        for target in &merged_group.targets {
            let result = self
                .finished(&group.key, target, &target.link["snapshot"], held)
                .await;
            self.landed(&group.key, target, result);
        }
        Group {
            targets: rest,
            ..group.clone()
        }
    }

    fn reference_of(group: &Group) -> Value {
        let first = &group.targets[0];
        reference(&first.thread.project_id, &first.key, &first.link)
    }

    /// `fingerprintOf`: `Err(())` while the host's rate limit holds.
    async fn fingerprint_of(&self, group: &Group) -> Result<Option<Fingerprint>, ()> {
        match self
            .read("watchFingerprint", Self::reference_of(group))
            .await
        {
            Ok(Value::Object(fingerprint)) => Ok(Some(Fingerprint {
                status: fingerprint
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                remarks: fingerprint
                    .get("remarks")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                covers_detail: fingerprint.get("coversDetail") == Some(&Value::Bool(true)),
            })),
            Ok(_) => Ok(None),
            Err(failure) if provider_reason(&failure) == Some("rate-limited") => Err(()),
            Err(failure) => {
                tracing::debug!(pull_request = group.key, reason = %failure.message, "pull request watch fingerprint failed");
                Ok(None)
            }
        }
    }

    /// `readGroup`.
    async fn read_group(
        &self,
        group: &Group,
        fingerprint: Option<Fingerprint>,
        held: &Mutex<Vec<Held>>,
    ) -> Result<(), String> {
        let now = now_ms();
        let last = self.state()?.last_reads.get(&group.key).cloned();
        let plan = plan_read(group, last.as_ref(), fingerprint.as_ref(), now);
        if !plan.detail {
            return Ok(());
        }
        let new_watch = last.as_ref().is_none_or(|last| {
            group
                .targets
                .iter()
                .any(|target| !last.watches.contains(&target.watch_key()))
        });
        if new_watch
            || fingerprint.as_ref().is_some_and(|fingerprint| {
                last.as_ref()
                    .is_some_and(|last| last.remarks != fingerprint.remarks)
            })
        {
            // A new watch or changed host remarks needs a fresh view of every tail.
            self.state()?.thread_tails.remove(&group.key);
        }
        let reference = Self::reference_of(group);
        let mut detail_input = reference.clone();
        detail_input["allowStale"] = json!(false);
        let (detail_read, activity_read) = tokio::join!(self.read("detail", detail_input), async {
            if plan.activity {
                Some(self.read("activity", reference.clone()).await)
            } else {
                None
            }
        });
        let detail = match detail_read {
            Ok(detail) => detail,
            Err(failure) => {
                self.state()?.last_reads.remove(&group.key);
                let unended = self.end_merged_snapshots(group, held).await;
                if unended.targets.is_empty() {
                    self.state()?.read_failures.remove(&group.key);
                    return Ok(());
                }
                let reason = provider_reason(&failure);
                if reason == Some("rate-limited") {
                    return Ok(());
                }
                // Transport and host failures can outlast the failure limit; keep the watch for
                // recovery. A bridge that is not answering is one too.
                if reason == Some("failed") || failure.tag.is_empty() {
                    self.state()?.read_failures.remove(&group.key);
                    return Err(failure.message);
                }
                let failures = {
                    let mut state = self.state()?;
                    let failures = state.read_failures.entry(group.key.clone()).or_insert(0);
                    *failures += 1;
                    *failures
                };
                if failures >= READ_FAILURE_LIMIT {
                    let mut landed = true;
                    for target in &unended.targets {
                        let result = self.give_up(target, &failure).await;
                        landed &= self.landed(&group.key, target, result);
                    }
                    if landed {
                        self.state()?.read_failures.remove(&group.key);
                    }
                }
                return Err(failure.message);
            }
        };
        {
            let mut state = self.state()?;
            state.read_failures.remove(&group.key);
        }
        for target in &group.targets {
            self.life(target);
            if let Some(life) = self.state()?.lives.get_mut(&target.life_key()) {
                life.reads += 1;
            }
        }
        if detail["state"] != "open" {
            self.state()?.last_reads.remove(&group.key);
            for target in &group.targets {
                let result = self.finished(&group.key, target, &detail, held).await;
                self.landed(&group.key, target, result);
            }
            return Ok(());
        }
        // A failed comments read leaves remarks incomplete, so the next pass reads them again;
        // checks, head and conflicts from the detail still reach the evaluator.
        let activity = match activity_read {
            Some(Ok(activity)) => Some(activity),
            Some(Err(failure)) => {
                self.state()?.thread_tails.remove(&group.key);
                if provider_reason(&failure) != Some("rate-limited") {
                    tracing::warn!(pull_request = group.key, reason = %failure.message, "pull request watch activity read failed");
                }
                None
            }
            None => None,
        };
        // Never advance the remark watermark past comments an incomplete read could have missed.
        let remarks = match &activity {
            Some(activity) => {
                let reread = if fingerprint.is_none() {
                    QUIET_REREAD_MS
                } else {
                    FINGERPRINT_REREAD_MS
                };
                self.read_remarks(&group.key, &reference, activity, now, reread)
                    .await
            }
            None => None,
        };
        {
            let mut state = self.state()?;
            let fetched_at = state
                .thread_tails
                .get(&group.key)
                .map(|tails| tails.fetched_at);
            let checks = detail["checks"].as_array().cloned().unwrap_or_default();
            state.last_reads.insert(
                group.key.clone(),
                LastRead {
                    at: match &last {
                        Some(last) if !plan.activity => last.at,
                        _ => fetched_at.unwrap_or(now),
                    },
                    fingerprint: group.fingerprint.clone(),
                    in_flight: detail["mergeability"] == "unknown"
                        || checks.iter().any(|check| check["status"] == "pending"),
                    remarks_complete: if plan.activity {
                        remarks.is_some()
                    } else {
                        last.as_ref().is_some_and(|last| last.remarks_complete)
                    },
                    watches: group.targets.iter().map(Target::watch_key).collect(),
                    status: fingerprint.as_ref().and_then(|f| f.status.clone()),
                    remarks: fingerprint.as_ref().and_then(|f| f.remarks.clone()),
                },
            );
        }
        let Some(parsed) = Detail::read(&detail) else {
            return Err("a pull request detail that does not decode".to_owned());
        };
        let remarks: Option<Vec<Remark>> =
            remarks.map(|remarks| remarks.iter().filter_map(Remark::read).collect());
        let base_branch = detail["baseBranch"].as_str().unwrap_or_default();
        for target in &group.targets {
            let report = evaluate(&target.watch, &parsed, remarks.as_deref(), now as i64);
            let result = self
                .settle_report(group, target, report, base_branch, held)
                .await;
            self.landed(&group.key, target, result);
        }
        Ok(())
    }

    /// What one watch's evaluation owes: a held wake, or the watch recorded as it now stands.
    async fn settle_report(
        &self,
        group: &Group,
        target: &Target,
        report: tern_server_vcs::pull_requests::watch::Report,
        base_branch: &str,
        held: &Mutex<Vec<Held>>,
    ) -> Result<(), String> {
        if !report.changes.is_empty() {
            let wake = Owed {
                wake: message(
                    target.number(),
                    target.url(),
                    base_branch,
                    report.next.head_sha.as_deref(),
                    &report,
                ),
                includes_remarks: report
                    .changes
                    .iter()
                    .any(|change| matches!(change, Change::Remarks(_))),
            };
            // An ending watch keeps what this pass saw, so watching again starts from it.
            let next = report.next.to_value();
            let (next, ended_watch, reason) = if report.exhausted {
                (None, Some(next), Some("comment-limit"))
            } else {
                (Some(next), None, None)
            };
            held.lock()
                .map_err(|_| "the pending watch wakes were poisoned")?
                .push(Held {
                    group_key: group.key.clone(),
                    target: target.clone(),
                    next,
                    ended_watch,
                    wake,
                    reason,
                });
            return Ok(());
        }
        if watches_equal(&report.next, &target.watch) {
            return Ok(());
        }
        self.record(target, Some(report.next.to_value()), None, None)
            .await
    }

    async fn send_one(&self, item: &Held) {
        match self
            .record(
                &item.target,
                item.next.clone(),
                Some(item.wake.clone()),
                item.ended_watch.clone(),
            )
            .await
        {
            Ok(()) => {
                self.woke(&item.target);
                if let Some(reason) = item.reason {
                    self.ended(&item.target, reason);
                }
            }
            Err(error) => {
                if let Ok(mut state) = self.state() {
                    state.last_reads.remove(&item.group_key);
                }
                tracing::warn!(thread = item.target.thread.id, pull_request = item.group_key, %error, "pull request watch update failed");
            }
        }
    }

    async fn send_together(&self, items: &[Held]) -> Result<(), String> {
        let entries: Vec<WatchEntry> = items
            .iter()
            .map(|item| {
                Self::entry(
                    &item.target,
                    item.next.clone(),
                    item.ended_watch.clone(),
                    item.wake.includes_remarks,
                )
            })
            .collect();
        let wakes: Vec<Wake> = items.iter().map(|item| item.wake.wake.clone()).collect();
        let sections = items
            .iter()
            .map(|item| {
                json!({
                    "text": item.wake.wake.text,
                    "outcome": item.wake.wake.outcome(),
                    "summary": item.wake.wake.summary(),
                })
            })
            .collect();
        self.dispatch_sync(
            &items[0].target.thread.id,
            entries,
            Some((combine(&wakes), Some(sections))),
        )
        .await?;
        for item in items {
            self.woke(&item.target);
            if let Some(reason) = item.reason {
                self.ended(&item.target, reason);
            }
        }
        Ok(())
    }

    /// `sendHeld`: one wake per thread for everything the pass found.
    async fn send_held(&self, held: Vec<Held>) {
        let mut by_thread: Vec<(String, Vec<Held>)> = Vec::new();
        for item in held {
            match by_thread
                .iter_mut()
                .find(|(id, _)| *id == item.target.thread.id)
            {
                Some((_, items)) => items.push(item),
                None => by_thread.push((item.target.thread.id.clone(), vec![item])),
            }
        }
        for (_, items) in by_thread {
            if items.len() == 1 {
                self.send_one(&items[0]).await;
                continue;
            }
            // A watch that ended or moved during the pass fails the whole command; each then goes
            // on its own, as the decision decides for it alone.
            if self.send_together(&items).await.is_err() {
                for item in &items {
                    self.send_one(item).await;
                }
            }
        }
    }

    /// `pass`: every watch, or with `changed`, only that pull request's.
    async fn pass(self: &Arc<Self>, changed: Option<String>) {
        let mut unfinished = self.passes.lock().await;
        {
            let Ok(mut state) = self.state() else {
                return;
            };
            state.begin_pass(&mut unfinished);
        }
        match self.pass_once(changed.as_deref()).await {
            Ok(()) => *unfinished = false,
            Err(error) => tracing::warn!(%error, "pull request watch sweep failed"),
        }
    }

    async fn pass_once(self: &Arc<Self>, changed: Option<&str>) -> Result<(), String> {
        drop(self.writes.write().await);
        let threads = self.threads.clone();
        let linked = tokio::task::spawn_blocking(move || linked_threads(&threads, None))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        let targets: Vec<Target> = linked
            .iter()
            .flat_map(|thread| {
                thread
                    .pull_requests
                    .iter()
                    .filter(|link| visible(link))
                    .filter_map(|link| {
                        let watch_value = link.get("watch").filter(|watch| watch.is_object())?;
                        let watch = Watch::read(watch_value)?;
                        let key = Key::of(link)?;
                        if changed.is_some_and(|changed| key.text() != changed) {
                            return None;
                        }
                        Some(Target {
                            thread: thread.clone(),
                            link: link.clone(),
                            key,
                            watch,
                            watch_value: watch_value.clone(),
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        if changed.is_none() {
            let present: HashSet<String> = targets.iter().map(Target::life_key).collect();
            let gone: Vec<Life> = {
                let mut state = self.state()?;
                let keys: Vec<String> = state
                    .lives
                    .keys()
                    .filter(|key| !present.contains(*key))
                    .cloned()
                    .collect();
                keys.iter()
                    .filter_map(|key| state.lives.remove(key))
                    .collect()
            };
            for life in &gone {
                Self::report_end(life, "stopped");
            }
        }
        for target in &targets {
            self.life(target);
        }
        let mut groups: Vec<Group> = Vec::new();
        let mut ending: Vec<(Target, &'static str)> = Vec::new();
        for target in targets {
            if let Some(reason) = ends_without_read(&target) {
                ending.push((target, reason));
                continue;
            }
            // Grouped by project because checkout access differs; one failure must not end
            // another project's watches.
            let key = format!("{} {}", target.thread.project_id, target.key.text());
            match groups.iter_mut().find(|group| group.key == key) {
                Some(group) => group.targets.push(target),
                None => groups.push(Group {
                    key,
                    targets: vec![target],
                    fingerprint: String::new(),
                }),
            }
        }
        for group in &mut groups {
            let mut prints: Vec<String> = group.targets.iter().map(snapshot_fingerprint).collect();
            prints.sort();
            prints.dedup();
            group.fingerprint = prints.join("\n");
        }
        if changed.is_none() {
            let present: HashSet<&String> = groups.iter().map(|group| &group.key).collect();
            let mut state = self.state()?;
            state.read_failures.retain(|key, _| present.contains(key));
            state.last_reads.retain(|key, _| present.contains(key));
            state.thread_tails.retain(|key, _| present.contains(key));
        }
        for (target, reason) in &ending {
            match self.record(target, None, None, None).await {
                Ok(()) => self.ended(target, reason),
                Err(error) => {
                    tracing::warn!(thread = target.thread.id, pull_request = target.key.text(), %error, "pull request watch stop failed");
                }
            }
        }
        // Each group reads as soon as its own fingerprint lands rather than waiting on the
        // slowest host.
        let held = Mutex::new(Vec::new());
        let reads: Vec<_> = groups
            .iter()
            .map(|group| self.read_one(group, &held))
            .collect();
        futures_util::stream::iter(reads)
            .buffer_unordered(GROUP_READS)
            .collect::<Vec<()>>()
            .await;
        let held = held
            .into_inner()
            .map_err(|_| "the pending watch wakes were poisoned")?;
        self.send_held(held).await;
        Ok(())
    }

    /// One group's fingerprint, then its read unless the host's rate limit holds.
    async fn read_one(&self, group: &Group, held: &Mutex<Vec<Held>>) {
        match self.fingerprint_of(group).await {
            Err(()) => {
                self.end_merged_snapshots(group, held).await;
            }
            Ok(fingerprint) => {
                if let Err(error) = self.read_group(group, fingerprint, held).await {
                    tracing::warn!(pull_request = group.key, %error, "pull request watch check failed");
                }
            }
        }
    }

    /// `readThreadWatches`: a full read of a thread's watches, since an unchanged fingerprint or
    /// snapshot would otherwise skip the detail.
    async fn read_thread_watches(self: &Arc<Self>, thread_id: &str) {
        let threads = self.threads.clone();
        let id = thread_id.to_owned();
        let Ok(Ok(linked)) =
            tokio::task::spawn_blocking(move || linked_threads(&threads, Some(&id))).await
        else {
            return;
        };
        let watched: Vec<(String, String)> = linked
            .iter()
            .flat_map(|thread| {
                thread
                    .pull_requests
                    .iter()
                    .filter(|link| visible(link) && link["watch"].is_object())
                    .filter_map(|link| Some((thread.project_id.clone(), Key::of(link)?.text())))
                    .collect::<Vec<_>>()
            })
            .collect();
        for (project_id, pull_request) in watched {
            {
                // After any pass in flight, which could record a read from before the merge.
                let _pass = self.passes.lock().await;
                let Ok(mut state) = self.state() else {
                    return;
                };
                state
                    .last_reads
                    .remove(&format!("{project_id} {pull_request}"));
            }
            self.pass(Some(pull_request)).await;
        }
    }

    /// Reacts to a committed event as upstream's watch reactor follows the domain events.
    pub fn react(self: &Arc<Self>, thread_id: &str, kind: &str, payload: &Value) {
        match kind {
            // A run can stop before its command reports that it ended.
            "run.updated" => {
                if !terminal_run(payload["status"].as_str()) {
                    return;
                }
                let Ok(mut state) = self.state() else {
                    return;
                };
                let State {
                    agent_ends,
                    finished_commands,
                    ..
                } = &mut *state;
                if let Some(commands) = agent_ends.get_mut(thread_id) {
                    commands.retain(|id, _| finished_commands.contains(id));
                    if commands.is_empty() {
                        agent_ends.remove(thread_id);
                    }
                }
            }
            "turn-item.updated" => self.command_updated(thread_id, payload),
            // A watch's first read is its baseline, so it reads now: checks that finish before
            // the next sweep would otherwise be taken as old news and never wake the thread.
            "thread.pull-request-synced" => {
                let mut unread: Vec<String> = Vec::new();
                {
                    let Ok(state) = self.state() else {
                        return;
                    };
                    for link in payload["pullRequests"].as_array().into_iter().flatten() {
                        if !visible(link) {
                            continue;
                        }
                        let (Some(key), Some(started_at)) =
                            (Key::of(link), link["watch"]["startedAt"].as_str())
                        else {
                            continue;
                        };
                        if !state
                            .lives
                            .contains_key(&life_key(thread_id, &key, started_at))
                            && !unread.contains(&key.text())
                        {
                            unread.push(key.text());
                        }
                    }
                }
                for pull_request in unread {
                    let this = self.clone();
                    tokio::spawn(async move { this.pass(Some(pull_request)).await });
                }
            }
            _ => {}
        }
    }

    /// Reading a thread's watches as its agent's merge or close ends lets them end at once.
    fn command_updated(self: &Arc<Self>, thread_id: &str, payload: &Value) {
        let Some(item) = payload.as_object() else {
            return;
        };
        let input = item
            .get("input")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let status = item.get("status").and_then(Value::as_str);
        {
            let Ok(mut state) = self.state() else {
                return;
            };
            if item.get("type").and_then(Value::as_str) != Some("command_execution")
                || state.finished_commands.contains(&id)
                || !shell::is_close_command(input)
            {
                return;
            }
            let named = shell::closed_by(input).map(|numbers| numbers.into_iter().collect());
            state
                .agent_ends
                .entry(thread_id.to_owned())
                .or_default()
                .insert(id.clone(), named);
            if work_active(status) {
                return;
            }
            state.finished_commands.insert(id.clone());
        }
        let done = {
            let this = self.clone();
            let (thread_id, id) = (thread_id.to_owned(), id.clone());
            move || {
                let Ok(mut state) = this.state() else {
                    return;
                };
                if let Some(commands) = state.agent_ends.get_mut(&thread_id) {
                    commands.remove(&id);
                    if commands.is_empty() {
                        state.agent_ends.remove(&thread_id);
                    }
                }
            }
        };
        // Some providers report a command that failed as completed.
        let succeeded = status == Some("completed") && !command_indicates_failure(item);
        if !succeeded {
            done();
        }
        let this = self.clone();
        let thread_id = thread_id.to_owned();
        tokio::spawn(async move {
            this.read_thread_watches(&thread_id).await;
            done();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(watch: Value) -> Target {
        Target {
            thread: LinkedThread {
                id: "t".into(),
                project_id: "p".into(),
                subagent: false,
                settled: false,
                pull_requests: Vec::new(),
            },
            link: json!({ "snapshot": null }),
            key: tern_server_vcs::pull_requests::normalize_key("github.com", "o/r", 1),
            watch: Watch::read(&watch).expect("a watch"),
            watch_value: watch,
        }
    }

    fn watch() -> Value {
        json!({
            "startedAt": "2026-12-06T12:00:00.000Z", "headSha": "a", "failedChecks": [],
            "passed": false, "passedChecks": [], "remarksThrough": "2026-12-06T12:00:00.000Z",
            "remarkIds": [], "conflicting": false, "wakes": 0, "checksPending": true,
        })
    }

    #[test]
    fn a_new_watch_reads_everything_and_a_quiet_one_waits() {
        let target = target(watch());
        let group = Group {
            key: "g".into(),
            targets: vec![target.clone()],
            fingerprint: String::new(),
        };
        let now = date_parse("2026-12-06T12:05:00Z");
        let plan = plan_read(&group, None, None, now);
        assert!(plan.detail && plan.activity);
        let last = LastRead {
            at: now - 60_000.0,
            fingerprint: String::new(),
            in_flight: false,
            remarks_complete: true,
            watches: HashSet::from([target.watch_key()]),
            status: None,
            remarks: None,
        };
        let plan = plan_read(&group, Some(&last), None, now);
        assert!(!plan.detail && !plan.activity);
        let fingerprint = Fingerprint {
            status: Some("changed".into()),
            remarks: None,
            covers_detail: true,
        };
        let plan = plan_read(&group, Some(&last), Some(&fingerprint), now);
        assert!(plan.detail && !plan.activity);
    }

    #[test]
    fn interrupted_watch_pass_drops_reads_that_may_have_unsent_wakes() {
        let group = Group {
            key: "g".into(),
            targets: vec![target(watch())],
            fingerprint: String::new(),
        };
        let now = date_parse("2026-12-06T12:05:00Z");
        let mut state = State::default();
        let mut unfinished = false;
        state.begin_pass(&mut unfinished);
        state.last_reads.insert(
            group.key.clone(),
            LastRead {
                at: now,
                fingerprint: String::new(),
                in_flight: false,
                remarks_complete: true,
                watches: HashSet::from([group.targets[0].watch_key()]),
                status: None,
                remarks: None,
            },
        );
        let cached = |state: &State| plan_read(&group, state.last_reads.get(&group.key), None, now);
        assert!(!cached(&state).detail);

        // The first pass was dropped before sending its held wakes.
        state.begin_pass(&mut unfinished);
        let retry = cached(&state);
        assert!(retry.detail && retry.activity);
    }

    #[tokio::test]
    async fn interrupted_watch_dispatch_finishes_before_retry_reads() {
        let writes = Arc::new(tokio::sync::RwLock::new(()));
        let (entered, writing) = tokio::sync::oneshot::channel();
        let (release, finish) = tokio::sync::oneshot::channel();
        let (commit, committed) = tokio::sync::oneshot::channel();
        let first = writes.clone();
        let awaiting = tokio::spawn(async move {
            finish_watch_write(&first, async move {
                entered.send(()).unwrap();
                finish.await.unwrap();
                commit.send(()).unwrap();
                Ok(())
            })
            .await
        });
        tokio::time::timeout(Duration::from_secs(5), writing)
            .await
            .unwrap()
            .unwrap();
        awaiting.abort();
        assert!(awaiting.await.unwrap_err().is_cancelled());
        assert!(writes.try_write().is_err());
        release.send(()).unwrap();
        let _retry = tokio::time::timeout(Duration::from_secs(5), writes.write())
            .await
            .unwrap();
        committed.await.unwrap();
    }
}
