use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use super::*;
use crate::CreateInput;
use crate::Driver;
use crate::testing::{FakeDriver, host, ready};

async fn instance(driver: &FakeDriver, dir: &std::path::Path) -> Arc<dyn crate::Instance> {
    driver
        .create(CreateInput {
            instance_id: "fake".into(),
            display_name: None,
            accent_color: None,
            environment: Value::Null,
            enabled: true,
            usage_access: Default::default(),
            config: json!({}),
            host: host(dir, &json!({})).unwrap(),
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn a_periodic_failure_over_a_ready_snapshot_waits_for_a_recheck() {
    let dir = tempfile::tempdir().unwrap();
    let driver = FakeDriver::new("fake", |id, count| {
        let mut snapshot = ready("fake", id, &format!("t{count}"));
        if count == 2 {
            snapshot["status"] = json!("error");
        }
        snapshot
    });
    let instance = instance(&driver, dir.path()).await;
    let snapshot = instance.snapshot();
    assert_eq!(snapshot.apply(true, false).await["status"], "ready");
    // The periodic check fails: the ready snapshot stays, and a recheck is due.
    assert_eq!(snapshot.apply(true, true).await["checkedAt"], "t1");
    assert!(snapshot.recheck_pending.load(Ordering::SeqCst));
    // A failure seen without deferral shows.
    let mut failing = FakeDriver::new("fake", |id, _| {
        let mut snapshot = ready("fake", id, "t");
        snapshot["status"] = json!("error");
        snapshot
    });
    failing.checks = driver.checks.clone();
    let failing = instance_of(&failing, dir.path()).await;
    assert_eq!(
        failing.snapshot().apply(true, true).await["status"],
        "error"
    );
}

async fn instance_of(driver: &FakeDriver, dir: &std::path::Path) -> Arc<dyn crate::Instance> {
    instance(driver, dir).await
}

#[test]
fn a_check_without_limits_keeps_the_ones_a_session_pushed_while_it_ran() {
    let before = json!({ "checkedAt": "2026-12-10T00:00:00.000Z", "windows": [] });
    let pushed = json!({ "checkedAt": "2026-12-10T00:01:00.000Z", "windows": [
        { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 40 }] });
    let mut current = ready("fake", "fake", "t0");
    current["usageLimits"] = pushed.clone();
    current["auth"]["label"] = json!("Claude Max");
    let state = State {
        snapshot: current,
        usage_label: Some(Some("Claude Max".into())),
        checked: true,
        last_usage_report: None,
    };
    let (checked, label) = after_check(&state, ready("fake", "fake", "t1"), Some(&before), false);
    assert_eq!(checked["usageLimits"], pushed);
    assert_eq!(checked["auth"]["label"], "Claude Max");
    assert_eq!(label, Some(Some("Claude Max".into())));
    // Limits pushed before the check began go with a check that read none.
    let (checked, label) = after_check(&state, ready("fake", "fake", "t1"), Some(&pushed), false);
    assert!(checked.get("usageLimits").is_none());
    assert_eq!(label, None);
}

#[test]
fn a_check_cannot_carry_verified_usage_through_an_unidentified_login() {
    let mut current = ready("codex", "codex", "t0");
    current["auth"]["email"] = json!("previous@example.invalid");
    current["usageLimits"] = json!({
        "checkedAt":"2026-12-10T00:00:00Z","accountVerified":true,"windows":[{"id":"session"}]
    });
    let state = State {
        snapshot: current,
        usage_label: None,
        checked: true,
        last_usage_report: None,
    };
    let mut next = ready("codex", "codex", "t1");
    let (unverified, _) = after_check(&state, next.clone(), None, true);
    assert!(unverified["usageLimits"].get("accountVerified").is_none());
    assert_eq!(
        unverified["usageLimits"]["windows"],
        state.snapshot["usageLimits"]["windows"]
    );

    next["auth"]["email"] = json!("previous@example.invalid");
    let (verified, _) = after_check(&state, next, None, true);
    assert_eq!(verified["usageLimits"]["accountVerified"], true);
}

#[test]
fn a_session_report_merges_and_names_the_plan() {
    let dir = tempfile::tempdir().unwrap();
    let check = Arc::new(Plain);
    let snapshot = ManagedSnapshot::new("fake", check, host(dir.path(), &json!({})).unwrap());
    snapshot.apply_usage_limits(&Report {
        windows: vec![
            json!({ "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 40 }),
        ],
        checked_at: "2026-12-10T00:00:00.000Z".into(),
        auth_label: Some("Claude Max".into()),
        complete: false,
    });
    let pushed = snapshot.get();
    assert_eq!(pushed["usageLimits"]["windows"][0]["usedPercent"], 40);
    assert_eq!(
        pushed["usageLimits"]["unavailable"],
        json!({ "reason": "probeFailed" })
    );
    assert_eq!(pushed["auth"]["label"], "Claude Max");
}

struct Plain;

impl Check for Plain {
    fn initial(&self) -> Value {
        ready("fake", "fake", "t0")
    }
    fn check(&self, _: bool) -> BoxFuture<'static, Value> {
        Box::pin(async { ready("fake", "fake", "t1") })
    }
}

#[tokio::test]
async fn a_usage_read_of_another_account_takes_its_limits_and_identity() {
    let dir = tempfile::tempdir().unwrap();
    let driver = FakeDriver::new("fake", |id, _| {
        let mut snapshot = ready("fake", id, "t1");
        snapshot["auth"]["email"] = json!("a@example.com");
        snapshot["usageLimits"] = json!({ "checkedAt": "2026-12-10T00:00:00.000Z", "windows": [] });
        snapshot
    })
    .with_usage(|_, _| UsageProbe {
        limits: Some(
            json!({ "checkedAt": "2026-12-10T01:00:00.000Z", "windows": [
            { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 5 }] }),
        ),
        email: Some("b@example.com".into()),
        ..UsageProbe::default()
    });
    let instance = instance(&driver, dir.path()).await;
    let snapshot = instance.snapshot();
    snapshot.apply(true, false).await;
    snapshot.refresh_usage().await;
    let after = snapshot.get();
    assert_eq!(after["auth"]["email"], "b@example.com");
    assert_eq!(after["usageLimits"]["windows"][0]["usedPercent"], 5);
}

#[tokio::test]
async fn a_session_report_covers_the_turn_but_a_manual_read_still_runs() {
    let dir = tempfile::tempdir().unwrap();
    let driver =
        FakeDriver::new("fake", |id, _| ready("fake", id, "t1")).with_usage(|_, read| UsageProbe {
            limits: Some(usage_limits::make_usage_limits(
                &format!("2026-12-10T00:0{read}:00.000Z"),
                vec![
                    json!({ "id": "session", "kind": "session", "label": "Session",
                             "usedPercent": read * 10 }),
                ],
            )),
            ..UsageProbe::default()
        });
    let instance = instance(&driver, dir.path()).await;
    let snapshot = instance.snapshot();
    snapshot.apply(true, false).await;
    let used = || snapshot.get()["usageLimits"]["windows"][0]["usedPercent"].clone();

    // Providers that did not stream their quotas still get an after-turn probe.
    let started = Instant::now();
    snapshot.refresh_usage_unless_reported(Some(started)).await;
    assert_eq!(used(), 10);

    // The turn's live report is authoritative over a fallback probe.
    let started = Instant::now();
    let earlier_read = snapshot.usage.lock().await;
    let mut fallback = snapshot.refresh_usage_unless_reported(Some(started));
    assert!(
        std::future::Future::poll(
            fallback.as_mut(),
            &mut std::task::Context::from_waker(std::task::Waker::noop()),
        )
        .is_pending()
    );
    snapshot.apply_usage_limits(&Report {
        checked_at: "2026-12-10T00:01:30.000Z".into(),
        windows: vec![
            json!({ "id": "session", "kind": "session", "label": "Session", "usedPercent": 42 }),
        ],
        ..Report::default()
    });
    snapshot.refresh_usage_unless_reported(Some(started)).await;
    assert_eq!(used(), 42);

    // A manual request promotes the queued fallback to a real read, even though the live
    // report would make the fallback skip when it gets the lock.
    snapshot.refresh_usage().await;
    drop(earlier_read);
    fallback.await;
    assert_eq!(used(), 20);
}

#[tokio::test(start_paused = true)]
async fn limits_are_read_again_once_a_window_resets() {
    /// How long before the reset the limits must still be unread. The reset is a wall-clock
    /// time, so the real time the test itself takes brings it this much closer at most.
    const MARGIN: Duration = Duration::from_secs(60);
    let dir = tempfile::tempdir().unwrap();
    let until_reset = Duration::from_secs(3600);
    let reset = tern_server_wire::time::format_iso(jiff::Timestamp::now() + until_reset);
    let reads = Arc::new(AtomicUsize::new(0));
    let driver = FakeDriver::new("fake", move |id, _| {
        let mut snapshot = ready("fake", id, "t1");
        snapshot["usageLimits"] = json!({ "checkedAt": "2026-12-10T00:00:00.000Z", "windows": [
            { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 100, "resetsAt": reset }] });
        snapshot
    })
    .with_usage({
        let reads = reads.clone();
        move |_, count| {
            reads.store(count, Ordering::SeqCst);
            UsageProbe {
                limits: Some(json!({ "checkedAt": format!("2026-12-10T0{count}:00:00.000Z"), "windows": [
                    { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 0 }] })),
                ..UsageProbe::default()
            }
        }
    });
    let instance = instance(&driver, dir.path()).await;
    let snapshot = instance.snapshot();
    let mut changes = snapshot.subscribe();
    let used = |snapshot: &Value| snapshot["usageLimits"]["windows"][0]["usedPercent"].clone();
    snapshot.start();
    tokio::time::timeout(MARGIN / 2, changes.wait_for(|now| used(now) == 100))
        .await
        .expect("the first check shows the spent window")
        .unwrap();

    tokio::time::sleep(until_reset - MARGIN).await;
    assert_eq!(reads.load(Ordering::SeqCst), 0, "read before the reset");
    assert_eq!(used(&snapshot.get()), 100);

    tokio::time::timeout(
        MARGIN + 2 * AFTER_RESET,
        changes.wait_for(|now| used(now) == 0),
    )
    .await
    .expect("the limits are read again once the window resets")
    .unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    snapshot.close();
}

#[tokio::test]
async fn a_late_check_cannot_publish_the_previous_account() {
    struct Slow(Arc<Notify>);
    impl Check for Slow {
        fn initial(&self) -> Value {
            ready("fake", "fake", "t0")
        }
        fn check(&self, _: bool) -> BoxFuture<'static, Value> {
            let release = self.0.clone();
            Box::pin(async move {
                release.notified().await;
                json!({"auth":{"profileId":"old"}})
            })
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let release = Arc::new(Notify::new());
    let snapshot = ManagedSnapshot::new(
        "fake",
        Arc::new(Slow(release.clone())),
        host(dir.path(), &json!({})).unwrap(),
    );
    let changes = snapshot.subscribe();
    let mut check = snapshot.refresh();
    tokio::select! { biased; _ = &mut check => panic!("check did not wait"), _ = std::future::ready(()) => {} }
    snapshot.selected_account(json!({"profileId":"new"}));
    release.notify_one();
    assert_eq!(check.await["auth"]["profileId"], "new");
    assert_eq!(snapshot.get()["auth"]["profileId"], "new");
    assert_eq!(changes.borrow()["auth"]["profileId"], "new");
}

/// Notes, each time a snapshot is published, whether another change could be made meanwhile.
struct Published {
    snapshot: Arc<ManagedSnapshot>,
    open: Mutex<Vec<bool>>,
}

impl std::task::Wake for Published {
    fn wake(self: Arc<Self>) {
        let open = self.snapshot.state.try_lock().is_ok();
        lock(&self.open).push(open);
    }
}

/// Of two changes made at once, the older could be published last, and stayed until the next
/// check. The receivers are woken inside the publishing, so a change that waits for it to end
/// cannot get ahead of it.
#[tokio::test]
async fn no_change_is_made_while_another_is_published() {
    let dir = tempfile::tempdir().unwrap();
    let driver =
        FakeDriver::new("fake", |id, _| ready("fake", id, "t1")).with_usage(|_, _| UsageProbe {
            limits: Some(
                json!({ "checkedAt": "2026-12-10T00:02:00.000Z", "windows": [
                { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 50 }] }),
            ),
            ..UsageProbe::default()
        });
    let instance = instance(&driver, dir.path()).await;
    let snapshot = instance.snapshot();
    let report = Report {
        windows: vec![
            json!({ "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 40 }),
        ],
        checked_at: "2026-12-10T00:01:00.000Z".into(),
        auth_label: None,
        complete: false,
    };
    let changes: [(&str, BoxFuture<'_, ()>); 4] = [
        (
            "a check",
            Box::pin(async { drop(snapshot.refresh().await) }),
        ),
        (
            "a session's report",
            Box::pin(async { snapshot.apply_usage_limits(&report) }),
        ),
        ("a usage read", snapshot.refresh_usage()),
        (
            "a change of the driver",
            Box::pin(async {
                snapshot.modify(|row| {
                    row["version"] = json!("2.0.0");
                    true
                });
            }),
        ),
    ];
    for (name, change) in changes {
        let published = Arc::new(Published {
            snapshot: snapshot.clone(),
            open: Mutex::default(),
        });
        let waker = std::task::Waker::from(published.clone());
        let mut receiver = snapshot.subscribe();
        let mut woken = Box::pin(receiver.changed());
        let polled = woken
            .as_mut()
            .poll(&mut std::task::Context::from_waker(&waker));
        assert!(polled.is_pending());
        change.await;
        assert_eq!(*lock(&published.open), [false], "{name}");
    }
}

/// How a check of the limits goes, in [`waits`].
#[derive(Clone, Copy, Debug)]
enum Reading {
    Read,
    /// The provider refused to say them.
    Refused,
    /// It answered without a window.
    Empty,
    /// The whole check failed, which shows at once.
    Failed,
    /// The same, which is first held back over a ready snapshot.
    HeldBack,
    /// The account has no limits.
    Unsupported,
    SignedOut,
}

impl Reading {
    fn row(self, id: &str) -> Value {
        let mut row = ready("fake", id, "t");
        let limits =
            |windows: Value| json!({ "checkedAt": "2026-12-10T00:00:00.000Z", "windows": windows });
        match self {
            Self::Read => {
                row["usageLimits"] = limits(json!([
                    { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 9 }
                ]));
            }
            Self::Empty => row["usageLimits"] = limits(json!([])),
            Self::Refused | Self::Unsupported => {
                let reason = match self {
                    Self::Refused => "probeFailed",
                    _ => "unsupported",
                };
                row["usageLimits"] = limits(json!([]));
                row["usageLimits"]["unavailable"] = json!({ "reason": reason });
            }
            Self::Failed => row["status"] = json!("warning"),
            Self::HeldBack => row["status"] = json!("error"),
            Self::SignedOut => {
                row["status"] = json!("error");
                row["auth"] = json!({ "status": "unauthenticated" });
            }
        }
        row
    }
}

/// An instance checked every `minutes` while a client looks, whose checks go as `readings` say, and
/// when each of them ran.
async fn checked_every(
    minutes: u64,
    readings: Vec<Reading>,
) -> (
    tempfile::TempDir,
    Arc<dyn crate::Instance>,
    Arc<Mutex<Vec<tokio::time::Instant>>>,
) {
    let dir = tempfile::tempdir().unwrap();
    let settings = json!({ "providerHealthRefreshInterval": minutes * 60_000 });
    let host = host(dir.path(), &settings).unwrap();
    let report = json!({
        "clientId": "fixture", "visible": true, "focused": true, "recentlyInteracted": false,
        "scopes": [{ "type": "provider-status" }],
    });
    // The lease goes by the wall clock, which the paused one does not move.
    let later = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(1);
    host.background
        .report_at("fixture", 1, &report, later)
        .unwrap();
    let ran = Arc::new(Mutex::new(Vec::new()));
    let driver = FakeDriver::new("fake", {
        let ran = ran.clone();
        move |id, count| {
            lock(&ran).push(tokio::time::Instant::now());
            readings[(count - 1).min(readings.len() - 1)].row(id)
        }
    });
    let input = CreateInput {
        instance_id: "fake".into(),
        display_name: None,
        accent_color: None,
        environment: Value::Null,
        enabled: true,
        usage_access: Default::default(),
        config: json!({}),
        host,
    };
    let instance = driver.create(input).await.unwrap();
    (dir, instance, ran)
}

/// How many seconds pass before each check after the first.
async fn waits(minutes: u64, readings: &[Reading]) -> Vec<u64> {
    let (_dir, instance, ran) = checked_every(minutes, readings.to_vec()).await;
    instance.snapshot().start();
    while lock(&ran).len() < readings.len() {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    instance.snapshot().close();
    let ran = lock(&ran);
    let seconds = |pair: &[tokio::time::Instant]| (pair[1] - pair[0]).as_secs_f64().round() as u64;
    ran.windows(2).map(seconds).collect()
}

/// A provider that refuses to be asked every minute would be asked on every minute.
#[tokio::test(start_paused = true)]
async fn limits_that_were_not_read_are_asked_for_after_five_minutes_and_then_as_the_user_set() {
    use Reading::*;
    for unread in [Refused, Empty, Failed] {
        let readings = [Read, unread, unread, Read, Read];
        assert_eq!(waits(1, &readings).await, [60, 300, 300, 60], "{unread:?}");
    }
    // One that is held back is looked at again soon, as ever.
    let readings = [Read, HeldBack, HeldBack, Read, Read];
    assert_eq!(waits(1, &readings).await, [60, 30, 300, 60]);
    // Nobody refused these.
    for none in [Unsupported, SignedOut] {
        assert_eq!(waits(1, &[Read, none, none]).await, [60, 60], "{none:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_interval_of_five_minutes_or_more_is_the_same_whether_the_limits_were_read() {
    use Reading::*;
    for minutes in [5, 15] {
        let seconds = minutes * 60;
        let readings = [Read, Refused, Empty, Failed, Read, Read];
        assert_eq!(waits(minutes, &readings).await, [seconds; 5]);
        let readings = [Read, HeldBack, HeldBack, Read];
        assert_eq!(waits(minutes, &readings).await, [seconds, 30, seconds]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_refresh_the_user_asks_for_reads_at_once_and_brings_the_interval_back() {
    use Reading::*;
    let readings = vec![Refused, Refused, Read, Read];
    let (_dir, instance, ran) = checked_every(1, readings).await;
    let snapshot = instance.snapshot();
    snapshot.start();
    tokio::time::sleep(Duration::from_secs(100)).await;
    assert_eq!(lock(&ran).len(), 1);
    for reads in [2, 3] {
        snapshot.refresh().await;
        assert_eq!(lock(&ran).len(), reads);
    }
    tokio::time::sleep(Duration::from_secs(59)).await;
    assert_eq!(lock(&ran).len(), 3);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(lock(&ran).len(), 4);
    snapshot.close();
}
