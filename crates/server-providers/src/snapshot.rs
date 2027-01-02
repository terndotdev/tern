//! One instance's snapshot on its schedule (`makeManagedServerProvider` in
//! `provider-core/src/server/managedProvider.ts`): the placeholder until the first check, the
//! checks themselves, usage limits that sessions push or a usage read brings, and when each runs.
//!
//! - **Checks.** The first runs when the instance starts. A periodic one runs every provider
//!   health interval while a client asks for provider status (`background`); one that fails
//!   over a ready snapshot is held back and checked again after 30 seconds before it shows. A
//!   signed-out instance is checked again on any settings change.
//! - **Usage.** A push merges window by window ([`ManagedSnapshot::apply_usage_limits`]); a
//!   usage read ([`ManagedSnapshot::refresh_usage`]) runs one at a time, with at most one
//!   waiting behind it.
//! - **Resets** (tern's own, `docs/server.md` step 7). When a window's reset time passes, the
//!   instance reads its limits again by itself, so a reading never stays on a spent window.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};

use crate::driver::Host;
use crate::usage_limits::{self, Report};

mod usage;

/// How soon a periodic check that failed over a ready snapshot is checked again.
const FAILED_CHECK_RECHECK: Duration = Duration::from_secs(30);
/// How soon after a check that could not read the limits the next one comes, where the user has the
/// providers checked more often: as often as they were before that could be set, so a provider that
/// refuses them is not asked every minute.
const UNREAD_RECHECK: Duration = Duration::from_secs(5 * 60);
/// What the interval loop sleeps while periodic checks are off.
const IDLE_INTERVAL: Duration = Duration::from_secs(60);
/// How long after a window's reset its limits are read again, so the provider has rolled over.
pub const AFTER_RESET: Duration = Duration::from_secs(2);

/// What a driver checks, in place of `makeManagedServerProvider`'s inputs.
pub trait Check: Send + Sync + 'static {
    /// The snapshot before the first check (`initialSnapshot`).
    fn initial(&self) -> Value;
    /// A full check (`checkProvider`). `defer_failure` is true for a periodic check whose
    /// failure over a ready snapshot would be held back for a recheck.
    fn check(&self, defer_failure: bool) -> BoxFuture<'static, Value>;
    /// Whether this status-only answer still represents the account whose limits are shown.
    fn keeps_usage_after_check(&self, _checked: &Value) -> bool {
        false
    }
    /// Whether the driver reads usage limits on their own (`checkUsageLimits`).
    fn checks_usage(&self) -> bool {
        false
    }
    /// Reads the usage limits alone; called only when [`Check::checks_usage`].
    fn check_usage(&self) -> BoxFuture<'static, UsageProbe> {
        Box::pin(async { UsageProbe::default() })
    }
    /// Forgets cached usage before a full check stands in for a usage read.
    fn invalidate_usage_cache(&self) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
}

/// What a usage read found: the limits, and the account it read them for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageProbe {
    pub limits: Option<Value>,
    pub email: Option<String>,
    pub workspace_id: Option<String>,
    pub label: Option<String>,
}

/// The label a usage report set: none yet, or a label or its removal.
type UsageLabel = Option<Option<String>>;

struct State {
    snapshot: Value,
    usage_label: UsageLabel,
    checked: bool,
    last_usage_report: Option<Instant>,
}

impl State {
    fn reported_usage_since(&self, since: Option<Instant>) -> bool {
        matches!((self.last_usage_report, since), (Some(report), Some(since)) if report >= since)
            && self.snapshot["usageLimits"]["windows"]
                .as_array()
                .is_some_and(|windows| !windows.is_empty())
    }
}

pub struct ManagedSnapshot {
    check: Arc<dyn Check>,
    host: Arc<Host>,
    instance_id: String,
    state: Mutex<State>,
    /// A committed account change supersedes checks started before it.
    account_revision: Mutex<u64>,
    /// One check at a time.
    refresh: tokio::sync::Mutex<()>,
    /// One usage read at a time.
    usage: tokio::sync::Mutex<()>,
    /// The usage read waiting for the one that runs, by its claim.
    usage_queued: Mutex<Option<PendingUsage>>,
    next_claim: AtomicU64,
    recheck_pending: AtomicBool,
    /// Whether the last check could not read the limits.
    limits_unread: AtomicBool,
    interval_changed: Notify,
    changes: watch::Sender<Value>,
    tasks: Mutex<Vec<tokio::task::AbortHandle>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn auth_text<'a>(snapshot: &'a Value, key: &str) -> Option<&'a str> {
    snapshot["auth"][key].as_str()
}

/// Two known values that differ, as upstream's `differs`.
pub(crate) fn differs(left: Option<&str>, right: Option<&str>) -> bool {
    matches!((left, right), (Some(left), Some(right)) if left != right)
}

pub(crate) fn lowercase(value: Option<&str>) -> Option<String> {
    value.map(str::to_lowercase)
}

impl ManagedSnapshot {
    /// The instance's snapshot, at its placeholder until [`ManagedSnapshot::start`] checks it.
    pub fn new(instance_id: &str, check: Arc<dyn Check>, host: Arc<Host>) -> Arc<Self> {
        let initial = check.initial();
        Arc::new(Self {
            check,
            host,
            instance_id: instance_id.to_owned(),
            state: Mutex::new(State {
                snapshot: initial.clone(),
                usage_label: None,
                checked: false,
                last_usage_report: None,
            }),
            account_revision: Default::default(),
            refresh: tokio::sync::Mutex::new(()),
            usage: tokio::sync::Mutex::new(()),
            usage_queued: Mutex::new(None),
            next_claim: AtomicU64::new(0),
            recheck_pending: AtomicBool::new(false),
            limits_unread: AtomicBool::new(false),
            interval_changed: Notify::new(),
            changes: watch::channel(initial).0,
            tasks: Mutex::new(Vec::new()),
        })
    }

    /// Starts the first check, the periodic checks, the settings watch and the reset timer.
    pub fn start(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let first = tokio::spawn({
            let weak = weak.clone();
            async move {
                if let Some(snapshot) = weak.upgrade() {
                    let _refreshing = snapshot.refresh.lock().await;
                    snapshot.apply(true, false).await;
                }
            }
        });
        let interval = tokio::spawn(interval_loop(weak.clone()));
        let settings = tokio::spawn(settings_loop(weak.clone(), self.host.settings.subscribe()));
        let resets = tokio::spawn(reset_loop(weak, self.changes.subscribe()));
        lock(&self.tasks).extend([
            first.abort_handle(),
            interval.abort_handle(),
            settings.abort_handle(),
            resets.abort_handle(),
        ]);
    }

    /// Stops the instance's schedule.
    pub fn close(&self) {
        for task in lock(&self.tasks).drain(..) {
            task.abort();
        }
    }

    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// The snapshot now.
    pub fn get(&self) -> Value {
        lock(&self.state).snapshot.clone()
    }

    /// Whether the snapshot is still the placeholder from before the first check.
    pub fn awaiting_first_check(&self) -> bool {
        !lock(&self.state).checked
    }

    /// Each snapshot it publishes, from now on.
    pub fn subscribe(&self) -> watch::Receiver<Value> {
        self.changes.subscribe()
    }

    /// The snapshot now, and whether a check has ended.
    pub(crate) fn latest(&self) -> (Value, bool) {
        let state = lock(&self.state);
        (state.snapshot.clone(), state.checked)
    }

    /// Sends the snapshot to who follows it. `state` is still locked, so of two changes made at
    /// once the older is not published last.
    fn publish(&self, state: &MutexGuard<'_, State>) {
        self.changes.send_replace(state.snapshot.clone());
    }

    /// A full check now, after any running one (`refresh`).
    pub fn refresh(&self) -> BoxFuture<'_, Value> {
        Box::pin(async move {
            let _refreshing = self.refresh.lock().await;
            self.apply(true, false).await
        })
    }

    /// Publish a newly selected account without waiting for an earlier
    /// network check. Its result must not restore the old account.
    pub(crate) fn selected_account(&self, auth: Value) {
        let mut revision = lock(&self.account_revision);
        *revision = revision.wrapping_add(1);
        self.modify(|row| {
            row["auth"] = auth;
            true
        });
    }

    /// Changes the snapshot in place, as a driver learns something between checks; publishes
    /// when `change` says it changed something.
    pub fn modify(&self, change: impl FnOnce(&mut Value) -> bool) {
        let mut state = lock(&self.state);
        if change(&mut state.snapshot) {
            self.publish(&state);
        }
    }

    /// `applySnapshot`: checks when `force`, or when the instance is enabled and signed out
    /// (nothing else would notice a sign-in); otherwise answers the snapshot as it is.
    async fn apply(&self, force: bool, defer_failure: bool) -> Value {
        let revision = *lock(&self.account_revision);
        let current = self.get();
        let signed_out =
            current["enabled"] == true && auth_text(&current, "status") == Some("unauthenticated");
        if !force && !signed_out {
            return current;
        }
        let usage_before = usage_limits::limits_of(&current).cloned();
        let probed = self.check.check(defer_failure).await;
        let current_revision = lock(&self.account_revision);
        if *current_revision != revision {
            return self.get();
        }
        self.note_limits_read(!usage_limits::read_failed(&probed));
        // One failed periodic check over a ready provider is often passing; check again first.
        if defer_failure
            && probed["status"] == "error"
            && auth_text(&probed, "status") != Some("unauthenticated")
        {
            let now = self.get();
            if now["enabled"] == true && now["status"] == "ready" {
                self.recheck_pending.store(true, Ordering::SeqCst);
                return now;
            }
        }
        let keep_usage = self.check.keeps_usage_after_check(&probed);
        let mut state = lock(&self.state);
        let (next, label) = after_check(&state, probed, usage_before.as_ref(), keep_usage);
        state.usage_label = label;
        state.snapshot = next.clone();
        state.checked = true;
        self.publish(&state);
        next
    }

    /// `applyUsageLimits`: a session's report merged into the snapshot, published when it
    /// changes anything.
    pub fn apply_usage_limits(&self, report: &Report) {
        let mut state = lock(&self.state);
        if !report.windows.is_empty() {
            state.last_usage_report = Some(Instant::now());
        }
        let complete = report.complete && !report.windows.is_empty();
        let previous = usage_limits::limits_of(&state.snapshot).cloned();
        let limits = if complete {
            Some(usage_limits::make_usage_limits(
                &report.checked_at,
                report.windows.clone(),
            ))
        } else {
            usage_limits::apply_update(previous.as_ref(), &report.windows, &report.checked_at)
        };
        let label = (!report.windows.is_empty())
            .then(|| report.auth_label.clone())
            .flatten();
        let current_label = auth_text(&state.snapshot, "label").map(str::to_owned);
        let relabel = (label.is_some() || (complete && state.usage_label.is_some()))
            && label != current_label;
        if limits.is_none() && !relabel {
            return;
        }
        let mut snapshot = state.snapshot.clone();
        if relabel {
            set_auth_text(&mut snapshot, "label", label.as_deref());
        }
        if let Some(limits) = limits {
            usage_limits::set_limits(&mut snapshot, Some(limits));
        }
        state.usage_label = match label {
            Some(label) => Some(Some(label)),
            None if complete => Some(None),
            None => state.usage_label.take(),
        };
        state.snapshot = snapshot;
        self.publish(&state);
    }

    /// `canRefreshUsage`.
    fn can_refresh_usage(&self, snapshot: &Value) -> bool {
        if snapshot["enabled"] != true {
            return false;
        }
        if self.check.checks_usage() {
            return snapshot["installed"] == true
                && auth_text(snapshot, "status") != Some("unauthenticated");
        }
        usage_limits::limits_of(snapshot)
            .is_some_and(|limits| limits["unavailable"]["reason"] != "unsupported")
    }

    /// Reads the usage limits again (`refreshUsage`): the driver's usage read, or a full check
    /// for a driver without one. A read already waiting behind a running one stands for this.
    pub fn refresh_usage(&self) -> BoxFuture<'_, ()> {
        self.refresh_usage_unless_reported(None)
    }

    /// A successful turn only needs a read when no session has reported usage since it began.
    pub(crate) fn refresh_usage_unless_reported(
        &self,
        since: Option<Instant>,
    ) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            {
                let state = lock(&self.state);
                if !self.can_refresh_usage(&state.snapshot) || state.reported_usage_since(since) {
                    return;
                }
            }
            let claim = self.next_claim.fetch_add(1, Ordering::Relaxed);
            {
                let mut queued = lock(&self.usage_queued);
                if let Some(queued) = queued.as_mut() {
                    // An explicit read always runs. Two fallbacks can share a report only
                    // if it covers the more recent turn as well.
                    queued.since = queued.since.zip(since).map(|(old, new)| old.max(new));
                    return;
                }
                *queued = Some(PendingUsage { claim, since });
            }
            // Released once this read starts, or if it is dropped while it waits.
            let mut claimed = Claim {
                queued: &self.usage_queued,
                claim: Some(claim),
            };
            let separate = self.check.checks_usage();
            let _reading = if separate {
                self.usage.lock().await
            } else {
                self.refresh.lock().await
            };
            let Some(pending) = claimed.take() else {
                return;
            };
            if lock(&self.state).reported_usage_since(pending.since) {
                return;
            }
            if separate {
                self.apply_usage_probe(pending.since).await;
            } else {
                self.check.invalidate_usage_cache().await;
                self.apply(true, false).await;
            }
        })
    }

    /// Keeps whether the last check read the limits. The periodic checks wait anew where that
    /// changes how long they do.
    fn note_limits_read(&self, read: bool) {
        let was_unread = self.limits_unread.swap(!read, Ordering::SeqCst);
        let interval = self.host.background_settings().provider_health_interval;
        if was_unread == read && self.waits_longer_while_unread(interval) {
            self.interval_changed.notify_one();
        }
    }

    fn waits_longer_while_unread(&self, interval: Duration) -> bool {
        !interval.is_zero() && interval < UNREAD_RECHECK
    }

    /// Whether a client asks for this instance's status in the background.
    fn wanted(&self) -> bool {
        let settings = self.host.background_settings();
        self.host
            .background
            .wants_provider_status(&self.instance_id, &settings)
    }
}

struct PendingUsage {
    claim: u64,
    /// None for a manual, periodic, reset or usage-limit failure read.
    since: Option<Instant>,
}

/// A queued usage read's place, given up once it starts or is dropped.
struct Claim<'a> {
    queued: &'a Mutex<Option<PendingUsage>>,
    claim: Option<u64>,
}

impl Claim<'_> {
    fn take(&mut self) -> Option<PendingUsage> {
        let claim = self.claim.take()?;
        let mut queued = lock(self.queued);
        if queued.as_ref().is_some_and(|queued| queued.claim == claim) {
            queued.take()
        } else {
            None
        }
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let _ = self.take();
    }
}

/// Sets or removes one of the snapshot's `auth` fields.
pub(crate) fn set_auth_text(snapshot: &mut Value, key: &str, value: Option<&str>) {
    if !snapshot["auth"].is_object() {
        snapshot["auth"] = json!({});
    }
    let Some(auth) = snapshot["auth"].as_object_mut() else {
        return;
    };
    match value {
        Some(value) => {
            auth.insert(key.into(), json!(value));
        }
        None => {
            auth.shift_remove(key);
        }
    }
}

/// The snapshot a check leaves, and the usage label that survives it.
///
/// A check that found another account takes its own limits. A status-only answer for the same
/// account keeps its limits, as does a check that found none while a session pushed new ones.
/// A failed read keeps the last good one
/// (`resolveUsageLimitsAfterProbe`). The label a usage report set survives only with the
/// reading it came with.
fn after_check(
    state: &State,
    mut probed: Value,
    usage_before: Option<&Value>,
    keep_usage: bool,
) -> (Value, UsageLabel) {
    let current = &state.snapshot;
    let checked_email = lowercase(auth_text(&probed, "email"));
    let current_email = lowercase(auth_text(current, "email"));
    let switched = differs(checked_email.as_deref(), current_email.as_deref())
        || auth_text(&probed, "workspaceId")
            .is_some_and(|workspace| Some(workspace) != auth_text(current, "workspaceId"));
    let current_limits = usage_limits::limits_of(current);
    let mut published = current_limits.cloned();
    if (checked_email.is_none() || checked_email != current_email)
        && let Some(limits) = published.as_mut().and_then(Value::as_object_mut)
    {
        // Health checks may keep the last quota, but an unidentified login cannot
        // carry that quota forward as verified for the next identified account.
        limits.shift_remove("accountVerified");
    }
    let probed_limits = usage_limits::limits_of(&probed).cloned();
    let (limits, from_probe) = if switched {
        (probed_limits.clone(), true)
    } else if probed_limits.is_none() && (keep_usage || current_limits != usage_before) {
        (published.clone(), false)
    } else {
        let resolved =
            usage_limits::resolve_after_probe(published.as_ref(), probed_limits.as_ref());
        let from_probe = resolved == probed_limits;
        (resolved, from_probe)
    };
    let same_reading = limits.as_ref().map(|limits| &limits["checkedAt"])
        == published.as_ref().map(|limits| &limits["checkedAt"]);
    let usage_label = if !switched && same_reading {
        state.usage_label.clone()
    } else {
        None
    };
    if let Some(label) = &usage_label {
        set_auth_text(&mut probed, "label", label.as_deref());
    }
    if !from_probe
        && auth_text(&probed, "workspaceId").is_none()
        && let Some(workspace) = auth_text(current, "workspaceId")
    {
        let workspace = workspace.to_owned();
        set_auth_text(&mut probed, "workspaceId", Some(&workspace));
    }
    usage_limits::set_limits(&mut probed, limits);
    (probed, usage_label)
}

/// Checks the instance every provider health interval while a client asks for its status; a
/// failure held back is checked again after 30 seconds, and limits that could not be read after
/// [`UNREAD_RECHECK`] at the soonest.
async fn interval_loop(snapshot: Weak<ManagedSnapshot>) {
    loop {
        let Some(this) = snapshot.upgrade() else {
            return;
        };
        let interval = this.host.background_settings().provider_health_interval;
        let pending = this.recheck_pending.load(Ordering::SeqCst);
        let wait = if pending && !interval.is_zero() {
            FAILED_CHECK_RECHECK
        } else if this.waits_longer_while_unread(interval)
            && this.limits_unread.load(Ordering::SeqCst)
        {
            UNREAD_RECHECK
        } else {
            interval
        };
        // Held while it sleeps: closing the instance aborts this loop.
        let elapsed = tokio::select! {
            () = tokio::time::sleep(if wait.is_zero() { IDLE_INTERVAL } else { wait }) => true,
            () = this.interval_changed.notified() => false,
        };
        if !elapsed || wait.is_zero() || this.get()["enabled"] != true || !this.wanted() {
            continue;
        }
        this.recheck_pending.store(false, Ordering::SeqCst);
        let _refreshing = this.refresh.lock().await;
        if this.get()["enabled"] == true {
            this.apply(true, !pending).await;
        }
    }
}

/// On each settings change: a signed-out instance is checked again, and a new provider health
/// interval restarts the wait.
async fn settings_loop(
    snapshot: Weak<ManagedSnapshot>,
    mut changes: tokio::sync::broadcast::Receiver<Value>,
) {
    let mut interval = snapshot
        .upgrade()
        .map(|this| this.host.background_settings().provider_health_interval);
    loop {
        match changes.recv().await {
            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
        let Some(this) = snapshot.upgrade() else {
            return;
        };
        let next = this.host.background_settings().provider_health_interval;
        if Some(next) != interval {
            interval = Some(next);
            // Kept for a loop that has read the old interval and does not wait yet.
            this.interval_changed.notify_one();
        }
        let _refreshing = this.refresh.lock().await;
        this.apply(false, false).await;
    }
}

/// Reads the limits again shortly after the soonest window resets, whether or not a client
/// asks, so a reading never stays on a spent window (`docs/server.md` step 7).
async fn reset_loop(snapshot: Weak<ManagedSnapshot>, mut changes: watch::Receiver<Value>) {
    loop {
        let reset = {
            let current = changes.borrow_and_update();
            let now = jiff::Timestamp::now().as_millisecond();
            usage_limits::limits_of(&current)
                .and_then(|limits| usage_limits::next_reset(limits, now))
        };
        let due = reset.map(|reset| {
            let now = jiff::Timestamp::now().as_millisecond();
            Duration::from_millis(u64::try_from(reset - now).unwrap_or(0)) + AFTER_RESET
        });
        tokio::select! {
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            () = tokio::time::sleep(due.unwrap_or(Duration::from_secs(86_400))), if due.is_some() => {
                let Some(this) = snapshot.upgrade() else { return };
                this.refresh_usage().await;
            }
        }
    }
}

#[cfg(test)]
mod tests;
