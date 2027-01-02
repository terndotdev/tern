//! The pull request watches (`PullRequestWatchReactor.ts`): twice a minute, and at once for a new
//! watch or when an agent's merge or close command ends, Rust asks the host about the watched pull
//! requests that are due, evaluates what changed since each watch last looked
//! (`tern_server_vcs::pull_requests::watch`), and records it with the wake it owes as
//! `thread.pull-request-watch.sync`, which queues the wake as the agent's message
//! (`watches`). A pass holds its wakes back and sends each thread one for everything it found.
//! What a pass reads and what its answers do are decided in
//! `tern_server_threads_model::threads::pull_request_watch`, and which pull requests are due in
//! its `pull_request_cadence`, which spares the account's quota.
//!
//! The GitHub reads run in `tern-server-vcs`. Left out: the host
//! change feeds (`pullRequests.changes`, which only a GitHub app sign-in on github.com streams),
//! so a watch hears of a change at the next sweep, and the read cache's invalidation, which the
//! bridge keeps off.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use futures_util::StreamExt;
use jiff::Timestamp;
use serde_json::{Value, json};
use tern_server_threads_model::threads::pull_request_cadence::{
    Ask, Cadence, Quota, SWEEP, Waiting,
};
use tern_server_threads_model::threads::pull_request_sync::CommandItem;
use tern_server_threads_model::threads::pull_request_watch::{
    AgentEnds, FailedRead, Failure, Fingerprint, Grouped, Landed, LastRead, Life, Lives,
    ReadFailures, ReadWatch, Settled, Tail, Tails, by_thread, comment_count, finish_reason,
    fresh_tails, give_up, group_fingerprint, group_targets, keep_page_comment, life_key,
    merged_snapshot, paginated, plan_read, remarks_unfinishable, reusable_tails, settle_report,
    sort_remarks, tail_complete, tails_reread_ms, unread_watches, visible_through, watch_key,
    watched_groups, watched_link,
};

use super::Threads;
use super::command::{Command, Kind};
use super::pull_request_sync::{LinkedThread, linked_threads, reference, terminal_run};
use super::watches::{WakeDraft, WatchEntry, WatchSync, wake_message};
use tern_server_store::settings::limits;
use tern_server_vcs::pull_requests::watch::{
    Change, Detail, NO_CHECKS_MS, Remark, Wake, Watch, combine, end_message, evaluate, message,
};
use tern_server_vcs::pull_requests::{APP_NAME, Key, shell};
use tern_server_vcs::source_control::{ReadFailure, SourceControl};

/// Group reads in flight at once, inside the host's own request limit.
const GROUP_READS: usize = 4;

#[derive(Clone)]
struct Target {
    thread: LinkedThread,
    link: Value,
    key: Key,
    watch: Watch,
    watch_value: Value,
}

impl Target {
    /// Its life among `lives`, which begins when it is first seen.
    fn life<'a>(&self, lives: &'a mut Lives) -> &'a mut Life {
        lives.of(&self.thread.id, &self.key, &self.watch.started_at)
    }

    fn watch_key(&self) -> String {
        watch_key(&self.thread.id, &self.watch.started_at)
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

    /// The watch as the read plan sees it.
    fn read_watch(&self) -> ReadWatch<'_> {
        ReadWatch {
            key: self.watch_key(),
            checks_pending: self.watch.checks_pending,
            checks_awaited_since: self
                .watch
                .checks_awaited_since
                .as_ref()
                .and_then(Option::as_deref),
        }
    }
}

#[derive(Clone)]
struct Group {
    key: String,
    targets: Vec<Target>,
    fingerprint: String,
    /// Whether the sync saw it merge.
    merged: bool,
}

impl Group {
    fn read_watches(&self) -> Vec<ReadWatch<'_>> {
        self.targets.iter().map(Target::read_watch).collect()
    }

    fn host(&self) -> &str {
        &self.targets[0].key.host
    }

    /// The group as the cadence sees it, after its `last` read.
    fn waiting<'a>(&'a self, last: Option<&'a LastRead>, at_once: bool) -> Waiting<'a> {
        Waiting {
            key: &self.key,
            host: self.host(),
            watches: self.read_watches(),
            last,
            fingerprint: &self.fingerprint,
            merged: self.merged,
            at_once,
        }
    }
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

#[derive(Default)]
struct State {
    lives: Lives,
    read_failures: ReadFailures,
    last_reads: HashMap<String, LastRead>,
    cadence: Cadence,
    agent_ends: AgentEnds,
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

/// The failure as the decisions read it.
fn failure(failure: &ReadFailure) -> Failure<'_> {
    Failure {
        tag: &failure.tag,
        reason: failure.reason.as_deref(),
        provider_reason: failure.provider_reason.as_deref(),
        message: &failure.message,
    }
}

impl PullRequestWatches {
    /// The watches without their timer, which a test sweeps itself.
    pub fn new(threads: Arc<Threads>, source_control: Arc<SourceControl>) -> Arc<Self> {
        Arc::new(Self {
            threads,
            source_control,
            state: Mutex::default(),
            reported_poison: AtomicBool::new(false),
            passes: tokio::sync::Mutex::new(false),
            writes: Arc::default(),
        })
    }

    /// Starts the sweeps: one now, then `SWEEP` after each ends.
    pub fn start(threads: Arc<Threads>, source_control: Arc<SourceControl>) -> Arc<Self> {
        let watches = Self::new(threads, source_control);
        let sweeper = watches.clone();
        tokio::spawn(async move {
            loop {
                sweeper.sweep().await;
                tokio::time::sleep(SWEEP).await;
            }
        });
        watches
    }

    /// One sweep over every watch, as the timer runs it, which asks only for what is due.
    pub async fn sweep(self: &Arc<Self>) {
        self.pass(None).await;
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

    fn woke(&self, target: &Target) {
        if let Ok(mut state) = self.state() {
            target.life(&mut state.lives).wakes += 1;
        }
    }

    fn report_end(life: &Life, reason: &str) {
        tracing::info!(
            thread = life.thread_id,
            pull_request = life.pull_request,
            reason,
            minutes = life.minutes(now_ms()),
            wakes = life.wakes,
            reads = life.reads,
            "pull request watch ended"
        );
    }

    fn ended(&self, target: &Target, reason: &str) {
        let Ok(mut state) = self.state() else {
            return;
        };
        let life = state
            .lives
            .end(&target.thread.id, &target.key, &target.watch.started_at);
        Self::report_end(&life, reason);
    }

    /// `endedByAgent`: the agent needs no wake for a merge or close it made itself.
    fn ended_by_agent(&self, target: &Target) -> Result<bool, String> {
        Ok(self
            .state()?
            .agent_ends
            .ended_by_agent(&target.thread.id, target.number()))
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
    async fn give_up(&self, target: &Target, failure: &Failure<'_>) -> Result<(), String> {
        let (text, notification) = give_up(APP_NAME, target.number(), target.url(), failure);
        let wake = Owed {
            wake: Wake { text, notification },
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
        if remarks_unfinishable(activity) {
            return None;
        }
        let comments = activity["comments"].as_array().cloned().unwrap_or_default();
        let visible_through = visible_through(&comments);
        let threads = activity["reviewThreads"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let paginated = paginated(&threads);
        let cached: Option<(f64, HashMap<String, Tail>)> = {
            let state = self.state().ok()?;
            reusable_tails(
                state.thread_tails.get(key),
                now,
                reread_ms,
                visible_through,
                &paginated,
            )
        };
        let mut tails = HashMap::new();
        let mut remarks = comments;
        for thread in paginated {
            let id = thread["id"].as_str().unwrap_or_default().to_owned();
            let count = comment_count(thread);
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
                            keep_page_comment(&mut read, thread, comment);
                        }
                        hidden += page["hiddenCount"].as_u64().unwrap_or(0);
                        cursor = page["nextCursor"].as_str().map(str::to_owned);
                    }
                    if !tail_complete(thread, read.len(), hidden) {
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
        sort_remarks(&mut remarks);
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
        let reason = finish_reason(detail);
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
            .partition(|target| merged_snapshot(&target.link));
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
        let read = self
            .read("watchFingerprint", Self::reference_of(group))
            .await;
        let mut state = self.state().map_err(drop)?;
        let cadence = &mut state.cadence;
        match read {
            Ok(answer) => {
                cadence.answered(&group.key, group.host(), Quota::read(&answer), now_ms());
                Ok(Fingerprint::read(&answer))
            }
            Err(read) if failure(&read).rate_limited() => {
                cadence.limited(group.host(), read.retry_at, now_ms());
                Err(())
            }
            Err(failure) => {
                cadence.answered(&group.key, group.host(), None, now_ms());
                tracing::debug!(pull_request = group.key, reason = %failure.message, "pull request watch fingerprint failed");
                Ok(None)
            }
        }
    }

    /// Whether the host says the group changed since the copy `known`, which has its fingerprint
    /// read now rather than when it is due. A host that cannot say leaves it due when it was.
    async fn moved_since(&self, group: &Group, known: Option<String>) -> bool {
        let mut input = Self::reference_of(group);
        input["etag"] = json!(known);
        let read = self.read("watchChanges", input).await;
        let Ok(mut state) = self.state() else {
            return false;
        };
        match read {
            Ok(answer) => state.cadence.told(&group.key, &answer),
            Err(read) => {
                if failure(&read).rate_limited() {
                    state
                        .cadence
                        .changes_limited(group.host(), read.retry_at, now_ms());
                }
                tracing::debug!(pull_request = group.key, reason = %read.message, "asking whether a watched pull request changed failed");
                false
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
        let watches = group.read_watches();
        let plan = plan_read(
            &watches,
            last.as_ref(),
            fingerprint.as_ref(),
            &group.fingerprint,
            now,
            NO_CHECKS_MS,
        );
        // A merge the sync saw is read whatever the fingerprint says, which can lag behind it.
        if !plan.detail && !group.merged {
            if let Some(fingerprint) = &fingerprint
                && let Some(last) = self.state()?.last_reads.get_mut(&group.key)
            {
                last.unchanged(fingerprint, &group.fingerprint);
            }
            return Ok(());
        }
        if fresh_tails(&watches, last.as_ref(), fingerprint.as_ref()) {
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
            Err(read) => {
                self.state()?.last_reads.remove(&group.key);
                let unended = self.end_merged_snapshots(group, held).await;
                if unended.targets.is_empty() {
                    self.state()?.read_failures.clear(&group.key);
                    return Ok(());
                }
                let failure = failure(&read);
                let outcome = self.state()?.read_failures.failed(&group.key, &failure);
                if outcome == FailedRead::Wait {
                    return Ok(());
                }
                if outcome == FailedRead::GiveUp {
                    let mut landed = true;
                    for target in &unended.targets {
                        let result = self.give_up(target, &failure).await;
                        landed &= self.landed(&group.key, target, result);
                    }
                    if landed {
                        self.state()?.read_failures.clear(&group.key);
                    }
                }
                return Err(read.message);
            }
        };
        self.state()?.read_failures.clear(&group.key);
        for target in &group.targets {
            target.life(&mut self.state()?.lives).reads += 1;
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
            Some(Err(read)) => {
                self.state()?.thread_tails.remove(&group.key);
                if !failure(&read).rate_limited() {
                    tracing::warn!(pull_request = group.key, reason = %read.message, "pull request watch activity read failed");
                }
                None
            }
            None => None,
        };
        // Never advance the remark watermark past comments an incomplete read could have missed.
        let remarks = match &activity {
            Some(activity) => {
                let reread = tails_reread_ms(fingerprint.as_ref());
                self.read_remarks(&group.key, &reference, activity, now, reread)
                    .await
            }
            None => None,
        };
        {
            let mut state = self.state()?;
            let tails_fetched_at = state
                .thread_tails
                .get(&group.key)
                .map(|tails| tails.fetched_at);
            let read = LastRead::after(
                last.as_ref(),
                Landed {
                    plan,
                    now,
                    tails_fetched_at,
                    fingerprint: fingerprint.as_ref(),
                    group_fingerprint: &group.fingerprint,
                    watches: group.targets.iter().map(Target::watch_key).collect(),
                    detail: &detail,
                    remarks_read: remarks.is_some(),
                },
            );
            state.last_reads.insert(group.key.clone(), read);
        }
        let Some(parsed) = Detail::read(&detail) else {
            return Err("a pull request detail that does not decode".to_owned());
        };
        let remarks: Option<Vec<Remark>> =
            remarks.map(|remarks| remarks.iter().filter_map(Remark::read).collect());
        let base_branch = detail["baseBranch"].as_str().unwrap_or_default();
        let wake_limit = limits::WATCH_COMMENTS.always(&self.threads.settings());
        for target in &group.targets {
            let report = evaluate(
                &target.watch,
                &parsed,
                remarks.as_deref(),
                now as i64,
                wake_limit,
            );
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
        let settled = settle_report(
            !report.changes.is_empty(),
            report.exhausted,
            report.next.to_value(),
            &target.watch.to_value(),
        );
        match settled {
            Settled::Hold {
                next,
                ended_watch,
                reason,
            } => {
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
                Ok(())
            }
            Settled::Unchanged => Ok(()),
            Settled::Record(next) => self.record(target, Some(next), None, None).await,
        }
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
        for items in by_thread(held, |item| &item.target.thread.id) {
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
                    .filter_map(|link| {
                        let (key, watch_value) = watched_link(link, changed)?;
                        let watch = Watch::read(watch_value)?;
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
            let stopped = self.state()?.lives.stopped(&present);
            for life in &stopped {
                Self::report_end(life, "stopped");
            }
        }
        if let Ok(mut state) = self.state() {
            for target in &targets {
                target.life(&mut state.lives);
            }
        }
        let Grouped { groups, ending } =
            group_targets(targets, |target| (&target.thread, target.key.text()));
        let groups: Vec<Group> = groups
            .into_iter()
            .map(|(key, targets)| Group {
                fingerprint: group_fingerprint(targets.iter().map(|target| &target.link)),
                merged: targets.iter().any(|target| merged_snapshot(&target.link)),
                key,
                targets,
            })
            .collect();
        if changed.is_none() {
            let present: HashSet<&str> = groups.iter().map(|group| group.key.as_str()).collect();
            let mut state = self.state()?;
            state.read_failures.retain(|key| present.contains(key));
            state
                .last_reads
                .retain(|key, _| present.contains(key.as_str()));
            state
                .thread_tails
                .retain(|key, _| present.contains(key.as_str()));
            let State {
                cadence,
                last_reads,
                ..
            } = &mut *state;
            cadence.begin_sweep(
                groups
                    .iter()
                    .map(|group| group.waiting(last_reads.get(&group.key), false)),
            );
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
            .map(|group| self.read_one(group, changed.is_some(), &held))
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

    /// What is due of one group: its fingerprint, then its read unless the host's rate limit
    /// holds. `at_once` has it read whether or not it is due.
    async fn read_one(&self, group: &Group, at_once: bool, held: &Mutex<Vec<Held>>) {
        let ask = {
            let Ok(state) = self.state() else {
                return;
            };
            let last = state.last_reads.get(&group.key);
            state
                .cadence
                .ask(&group.waiting(last, at_once), now_ms(), NO_CHECKS_MS)
        };
        match ask {
            Ask::Fingerprint => {}
            Ask::Changes { known } => {
                if !self.moved_since(group, known).await {
                    return;
                }
            }
            Ask::Nothing => return,
            Ask::Paused => {
                self.end_merged_snapshots(group, held).await;
                return;
            }
        }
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
        for (group_key, pull_request) in watched_groups(&linked) {
            {
                // After any pass in flight, which could record a read from before the merge.
                let _pass = self.passes.lock().await;
                let Ok(mut state) = self.state() else {
                    return;
                };
                state.last_reads.remove(&group_key);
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
                state.agent_ends.run_ended(thread_id);
            }
            "turn-item.updated" => self.command_updated(thread_id, payload),
            // A watch's first read is its baseline, so it reads now: checks that finish before
            // the next sweep would otherwise be taken as old news and never wake the thread.
            "thread.pull-request-synced" => {
                let unread = {
                    let Ok(state) = self.state() else {
                        return;
                    };
                    unread_watches(thread_id, payload, |life| state.lives.lived(life))
                };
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
        let Some(item) = CommandItem::read(payload) else {
            return;
        };
        if !shell::is_close_command(item.input()) {
            return;
        }
        let id = item.id().to_owned();
        {
            let Ok(mut state) = self.state() else {
                return;
            };
            let named = shell::closed_by(item.input()).map(|numbers| numbers.into_iter().collect());
            if !state
                .agent_ends
                .command(thread_id, &id, named, item.active())
            {
                return;
            }
        }
        let done = {
            let this = self.clone();
            let (thread_id, id) = (thread_id.to_owned(), id.clone());
            move || {
                let Ok(mut state) = this.state() else {
                    return;
                };
                state.agent_ends.done(&thread_id, &id);
            }
        };
        if !item.succeeded() {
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
    fn interrupted_watch_pass_drops_reads_that_may_have_unsent_wakes() {
        let group = Group {
            key: "g".into(),
            targets: vec![target(watch())],
            fingerprint: String::new(),
            merged: false,
        };
        let now = tern_server_vcs::pull_requests::date_parse("2026-12-06T12:05:00Z");
        let mut state = State::default();
        let mut unfinished = false;
        state.begin_pass(&mut unfinished);
        state.last_reads.insert(
            group.key.clone(),
            LastRead {
                at: now,
                detail_at: now,
                fingerprint: String::new(),
                in_flight: false,
                remarks_complete: true,
                remarks_waiting: false,
                watches: HashSet::from([group.targets[0].watch_key()]),
                status: None,
                remarks: None,
            },
        );
        let cached = |state: &State| {
            plan_read(
                &group.read_watches(),
                state.last_reads.get(&group.key),
                None,
                &group.fingerprint,
                now,
                NO_CHECKS_MS,
            )
        };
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
        tokio::time::timeout(crate::PATIENCE, writing)
            .await
            .unwrap()
            .unwrap();
        awaiting.abort();
        assert!(awaiting.await.unwrap_err().is_cancelled());
        assert!(writes.try_write().is_err());
        release.send(()).unwrap();
        let _retry = tokio::time::timeout(crate::PATIENCE, writes.write())
            .await
            .unwrap();
        committed.await.unwrap();
    }
}
