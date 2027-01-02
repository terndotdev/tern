//! What the settings file keeps of the numbers a user can set, and what comes of one that cannot be
//! read or that nobody may set.

use serde_json::{Value, json};

use super::Settings;
use super::background_activity::{GIT_FETCH, PROVIDER_CHECKS, resolve};
use super::limits;

const SETTLE: &str = limits::SETTLE.key;

#[tokio::test]
async fn a_thread_settles_after_days_in_the_range_or_never() {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings::open(dir.path().join("settings.json"));
    assert_eq!(settings.current()[SETTLE], 7);
    for days in [json!(1), json!(90), Value::Null, json!(7)] {
        let patch = json!({ "patch": { SETTLE: days } });
        assert_eq!(settings.update(&patch).await.unwrap()[SETTLE], days);
        // It is the same once the server starts again.
        assert_eq!(Settings::open(settings.path()).current()[SETTLE], days);
    }
    for refused in [json!(0), json!(91), json!(2.5), json!("3")] {
        let patch = json!({ "patch": { SETTLE: refused, "workflowsEnabled": true } });
        let error = settings.update(&patch).await.unwrap_err();
        assert_eq!(
            error["cause"],
            "sidebarAutoSettleAfterDays must be a whole number from 1 to 90, or null to turn \
             it off",
            "{refused}"
        );
        assert_eq!(settings.current()[SETTLE], 7);
        assert_eq!(settings.current()["workflowsEnabled"], false);
    }
}

/// With the default in their place, threads that were to stay for a year would settle at once.
#[test]
fn more_days_than_there_are_count_as_the_most_and_what_is_no_number_of_them_as_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings::open(dir.path().join("settings.json"));
    for (written, days) in [
        ("91", 90),
        ("365", 90),
        ("1e300", 90),
        ("30.5", 31),
        ("89.5", 90),
        ("0", 7),
        ("0.5", 7),
        ("-1", 7),
        ("\"many\"", 7),
        ("{}", 7),
    ] {
        let file = format!(r#"{{ "{SETTLE}": {written}, "workflowsEnabled": true }}"#);
        std::fs::write(settings.path(), &file).unwrap();
        settings.reload();
        assert_eq!(settings.current()[SETTLE], days, "{written}");
        assert_eq!(settings.current()["workflowsEnabled"], true);
        assert_eq!(std::fs::read_to_string(settings.path()).unwrap(), file);
    }
}

/// The defaults are what these were before there was a setting.
#[tokio::test]
async fn each_number_keeps_to_its_range_and_only_some_can_be_off() {
    for (key, default, least, most, can_be_off) in [
        ("idleAgentReleaseMinutes", 2, 1, 240, true),
        ("claudeRetryLimitMinutes", 10, 5, 180, false),
        ("antigravitySilenceLimitMinutes", 15, 5, 180, false),
        ("agentSilenceNoticeMinutes", 2, 1, 60, false),
        ("pullRequestWatchCommentLimit", 10, 1, 100, false),
        // The window kept as many before. The server kept half of them.
        ("terminalScrollbackLines", 10_000, 1_000, 50_000, false),
    ] {
        let (_dir, settings) = settings(json!({}));
        assert_eq!(settings.current()[key], default, "{key}");
        for number in [least, most] {
            let patch = json!({ "patch": { key: number } });
            let changed = settings.update(&patch).await.unwrap();
            assert_eq!(changed[key], number, "{key}");
            assert_eq!(Settings::open(settings.path()).current()[key], number);
        }
        let off = settings.update(&json!({ "patch": { key: null } })).await;
        let kept = if can_be_off { Value::Null } else { json!(most) };
        assert_eq!(off.is_ok(), can_be_off, "{key}");
        assert_eq!(settings.current()[key], kept, "{key}");
        for refused in [json!(least - 1), json!(most + 1), json!(5.5), json!("5")] {
            let patch = json!({ "patch": { key: refused } });
            let error = settings.update(&patch).await.unwrap_err();
            let why = format!("{key} must be a whole number from {least} to {most}");
            assert!(
                error["cause"].as_str().unwrap().starts_with(&why),
                "{error}"
            );
            assert_eq!(settings.current()[key], kept, "{key}");
        }
        // Back at the default, the file says nothing of it.
        settings
            .update(&json!({ "patch": { key: default } }))
            .await
            .unwrap();
        assert_eq!(file(&settings), json!({}), "{key}");
    }
}

#[test]
fn a_number_in_an_edited_file_counts_as_the_nearest_it_can_mean() {
    for number in limits::ALL {
        let (least, most) = number.limit.range.clone().into_inner();
        let default = number.limit.default;
        for (written, means) in [
            (json!(most + 1), most),
            (json!(1e300), most),
            (json!(f64::from(least) + 0.5), least + 1),
            (json!(least - 1), default),
            (json!(-1), default),
            (json!("10"), default),
            (json!([10]), default),
        ] {
            let (_dir, settings) = settings(json!({ number.key: written }));
            assert_eq!(
                settings.current()[number.key],
                means,
                "{} {written}",
                number.key
            );
        }
        let (_dir, settings) = settings(json!({ number.key: null }));
        let means = if number.can_be_off {
            Value::Null
        } else {
            json!(default)
        };
        assert_eq!(settings.current()[number.key], means, "{}", number.key);
    }
}

fn settings(file: Value) -> (tempfile::TempDir, std::sync::Arc<Settings>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, file.to_string()).unwrap();
    (dir, Settings::open(path))
}

fn file(settings: &Settings) -> Value {
    serde_json::from_slice(&std::fs::read(settings.path()).unwrap()).unwrap()
}

#[test]
fn clients_see_what_the_server_goes_by() {
    for (file, checks, fetch) in [
        (json!({}), 300_000, 30_000),
        (
            json!({ "providerHealthRefreshInterval": 600_000 }),
            600_000,
            30_000,
        ),
        // Somebody turned them off in the file.
        (json!({ "providerHealthRefreshInterval": 0 }), 0, 30_000),
        (json!({ "automaticGitFetchInterval": 0 }), 300_000, 0),
        (
            json!({ "automaticGitFetchInterval": "often" }),
            300_000,
            30_000,
        ),
        (
            json!({ "backgroundActivity": { "profile": "battery-saver" },
                "providerHealthRefreshInterval": 600_000 }),
            900_000,
            0,
        ),
    ] {
        let (_dir, settings) = settings(file.clone());
        let current = settings.current();
        assert_eq!(current[PROVIDER_CHECKS], checks, "{file}");
        assert_eq!(current[GIT_FETCH], fetch, "{file}");
    }
}

#[test]
fn an_interval_that_is_none_counts_as_the_one_it_would_be_without() {
    for damaged in [json!(59_999), json!(-1), json!("5m")] {
        let (_dir, top) = settings(json!({ "providerHealthRefreshInterval": damaged }));
        assert_eq!(top.current()[PROVIDER_CHECKS], 300_000, "{damaged}");
        let (_dir, beside) = settings(json!({ "backgroundActivity": {
            "profile": "custom", "baseProfile": "performance",
            "overrides": { "providerHealthRefreshInterval": damaged },
        } }));
        assert_eq!(beside.current()[PROVIDER_CHECKS], 60_000, "{damaged}");
    }
}

/// Somebody who had the providers checked every two hours does not want it every five minutes.
#[test]
fn more_time_between_the_checks_than_can_be_set_counts_as_the_most() {
    for millis in [json!(3_600_001), json!(7_200_000), json!(1e300)] {
        let (_dir, settings) = settings(json!({ "providerHealthRefreshInterval": millis }));
        assert_eq!(settings.current()[PROVIDER_CHECKS], 3_600_000, "{millis}");
    }
}

#[tokio::test]
async fn a_change_holds_whichever_setting_the_interval_is_in() {
    let change = async |settings: &Settings, millis: u64| {
        let patch = json!({ "patch": { PROVIDER_CHECKS: millis } });
        let changed = settings.update(&patch).await.unwrap();
        assert_eq!(changed[PROVIDER_CHECKS], millis);
        assert_eq!(
            resolve(&changed).provider_health_interval.as_millis(),
            u128::from(millis)
        );
        file(settings)
    };
    let (_dir, plain) = settings(json!({}));
    assert_eq!(
        change(&plain, 600_000).await,
        json!({ PROVIDER_CHECKS: 600_000 })
    );
    // Back at the default, the file says nothing of it.
    assert_eq!(change(&plain, 300_000).await, json!({}));

    let saver = json!({ "backgroundActivity": { "profile": "battery-saver" } });
    let (_dir, saver) = settings(saver);
    let kept = change(&saver, 300_000).await;
    assert_eq!(kept["backgroundActivity"]["baseProfile"], "battery-saver");
    // The rest of the profile stays.
    assert!(resolve(&saver.current()).git_fetch_interval.is_zero());

    let (_dir, custom) = settings(json!({ "backgroundActivity": {
        "profile": "custom", "baseProfile": "performance",
        "overrides": { "automaticGitFetchInterval": 0, "pauseWhenOnBattery": true },
    } }));
    let kept = change(&custom, 120_000).await;
    assert_eq!(
        kept["backgroundActivity"],
        json!({
            "schemaVersion": 1, "profile": "custom", "baseProfile": "performance",
            "overrides": {
                "automaticGitFetchInterval": 0, "pauseWhenOnBattery": true,
                "providerHealthRefreshInterval": 120_000,
            },
        })
    );
}

#[tokio::test]
async fn fetching_is_turned_off_and_on_whichever_setting_says_so() {
    for before in [
        json!({}),
        json!({ "backgroundActivity": { "profile": "battery-saver" } }),
        json!({ "backgroundActivity": {
            "profile": "custom", "overrides": { "automaticGitFetchInterval": 15_000 }
        } }),
    ] {
        let (_dir, settings) = settings(before.clone());
        let checks = resolve(&settings.current()).provider_health_interval;
        for fetch in [0, 30_000] {
            let patch = json!({ "patch": { GIT_FETCH: fetch } });
            let changed = settings.update(&patch).await.unwrap();
            assert_eq!(changed[GIT_FETCH], fetch, "{before}");
            let resolved = resolve(&Settings::open(settings.path()).current());
            assert_eq!(
                resolved.git_fetch_interval.is_zero(),
                fetch == 0,
                "{before}"
            );
            assert_eq!(resolved.provider_health_interval, checks, "{before}");
        }
    }
}

#[tokio::test]
async fn both_intervals_of_one_change_hold() {
    let (_dir, settings) = settings(json!({ "backgroundActivity": { "profile": "performance" } }));
    let patch = json!({ "patch": { PROVIDER_CHECKS: 120_000, GIT_FETCH: 0 } });
    let changed = settings.update(&patch).await.unwrap();
    assert_eq!(changed[PROVIDER_CHECKS], 120_000);
    assert_eq!(changed[GIT_FETCH], 0);
}

#[tokio::test]
async fn an_interval_outside_the_range_is_refused_with_it() {
    let (_dir, settings) = settings(json!({}));
    for refused in [
        json!(0),
        json!(59_999),
        json!(3_600_001),
        json!(90_000.5),
        Value::Null,
    ] {
        let patch = json!({ "patch": { PROVIDER_CHECKS: refused } });
        let error = settings.update(&patch).await.unwrap_err();
        assert_eq!(
            error["cause"],
            "providerHealthRefreshInterval must be 1 to 60 minutes, in whole milliseconds",
            "{refused}"
        );
    }
    for refused in [json!(-1), json!(0.5), json!("often"), Value::Null] {
        let patch = json!({ "patch": { GIT_FETCH: refused } });
        let error = settings.update(&patch).await.unwrap_err();
        assert_eq!(
            error["cause"],
            "automaticGitFetchInterval must be whole milliseconds, or 0 to turn it off",
            "{refused}"
        );
    }
    assert_eq!(file(&settings), json!({}));
}
