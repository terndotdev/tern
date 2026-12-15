use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::*;

fn failure_of(info: Value) -> Value {
    turn_failure(
        &json!({ "message": "The request failed.", "codexErrorInfo": info }),
        None,
        None,
    )
}

#[test]
fn limits_and_retries_that_gave_up_on_429_are_usage_limits() {
    for (info, class) in [
        (json!("usageLimitExceeded"), "usage_limit"),
        (json!("rateLimitExceeded"), "usage_limit"),
        (
            json!({ "responseTooManyFailedAttempts": { "httpStatusCode": 429 } }),
            "usage_limit",
        ),
        (
            json!({ "responseTooManyFailedAttempts": { "httpStatusCode": 500 } }),
            "provider_error",
        ),
        (json!("serverOverloaded"), "provider_error"),
        (
            json!({ "responseStreamDisconnected": { "httpStatusCode": null } }),
            "transport_error",
        ),
        (
            json!({ "httpConnectionFailed": { "httpStatusCode": 503 } }),
            "provider_error",
        ),
    ] {
        assert_eq!(failure_of(info.clone())["class"], class, "{info}");
    }
    assert_eq!(
        failure_of(json!("usageLimitExceeded"))["code"],
        "usageLimitExceeded"
    );
    // Without a code, Codex's own sentence still tells a limit.
    let uncoded = json!({ "message": "You’ve hit your usage limit. Try again later." });
    assert_eq!(turn_failure(&uncoded, None, None)["class"], "usage_limit");
}

#[test]
fn a_sharing_cap_is_a_usage_limit_with_a_safe_message_and_no_ordinary_reset() {
    let body = json!({ "error": { "code": "subscription_sharing_usage_limit_exceeded" } });
    for message in [
        body.to_string(),
        "Workspace ws-private has reached their Subscription Sharing usage limit".to_owned(),
    ] {
        let failure = turn_failure(
            &json!({ "message": message, "codexErrorInfo": "other" }),
            None,
            None,
        );
        assert_eq!(failure["class"], "usage_limit");
        assert_eq!(failure["code"], "subscription_sharing_usage_limit_exceeded");
        assert!(!failure.to_string().contains("ws-private"));
        let mut failure = failure.as_object().unwrap().clone();
        let snapshot = json!({ "primary": { "usedPercent": 100, "resetsAt": 1_800_000_000 } });
        set_reset_at(
            &mut failure,
            Some(&snapshot),
            Timestamp::UNIX_EPOCH,
            &TimeZone::UTC,
        );
        assert_eq!(failure.get("resetAt"), None);
        assert!(!awaits_reset(&failure));
    }
    // Other sharing errors only say what to do.
    let refused = json!({
        "message": "wrapped",
        "additionalDetails": r#"{"error":{"code":"subscription_sharing_user_unavailable"}}"#,
    });
    let failure = turn_failure(&refused, None, None);
    assert_eq!(failure["class"], "provider_error");
    assert_eq!(failure["code"], "subscription_sharing_user_unavailable");
}

#[test]
fn a_turns_last_error_lends_the_evidence_its_end_leaves_out() {
    let error = |info: Value| json!({ "message": "Giving up.", "codexErrorInfo": info });
    let exhausted =
        |status: Value| json!({ "responseTooManyFailedAttempts": { "httpStatusCode": status } });
    let limited = Reported::notice(&error(exhausted(json!(429))), false);
    let retried = Reported::notice(&error(exhausted(json!(429))), true);
    assert_eq!(retried.failure["class"], "usage_limit");
    assert_eq!(retried.failure["retryable"], true);

    for (noticed, retried) in [(Some(&limited), None), (None, Some(&retried))] {
        for end in [
            error(exhausted(Value::Null)),
            error(Value::Null),
            Value::Null,
        ] {
            assert_eq!(
                turn_failure(&end, noticed, retried)["class"],
                "usage_limit",
                "{end}"
            );
        }
        // An end that says what failed is believed over them.
        let end = error(exhausted(json!(500)));
        assert_eq!(
            turn_failure(&end, noticed, retried)["class"],
            "provider_error"
        );
    }
    let other = json!({ "message": "The model is unavailable." });
    assert_eq!(
        turn_failure(&other, Some(&limited), None)["class"],
        "provider_error"
    );
}

#[test]
fn only_a_limit_is_read_out_of_a_refused_request() {
    let mut reply = RpcError::new(-32603, "You've hit your usage limit.");
    reply.data = Some(json!({ "codexErrorInfo": "usageLimitExceeded" }));
    assert_eq!(refused_by_limit(&reply).unwrap()["class"], "usage_limit");
    reply.data = Some(json!({ "error": { "codexErrorInfo": "rateLimitExceeded" } }));
    assert_eq!(refused_by_limit(&reply).unwrap()["class"], "usage_limit");
    let reply = RpcError::new(-32600, "bad config at /home/someone/.codex/config.toml");
    assert_eq!(refused_by_limit(&reply), None);
}

fn reset(message: &str, snapshot: Option<Value>, failed_at: &str, zone: &str) -> Option<String> {
    let mut failure = json!({ "class": "usage_limit", "message": message, "code": null })
        .as_object()
        .unwrap()
        .clone();
    set_reset_at(
        &mut failure,
        snapshot.as_ref(),
        failed_at.parse().unwrap(),
        &TimeZone::get(zone).unwrap(),
    );
    failure
        .get("resetAt")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

const FAILED_AT: &str = "2026-11-07T03:00:00Z"; // 09:00 in Dhaka

#[test]
fn the_snapshots_last_exhausted_window_resets_before_the_messages_time() {
    let message = "You’ve hit your usage limit. Try again at 3:37 PM.";
    let read = |snapshot: Value| reset(message, Some(snapshot), FAILED_AT, "Asia/Dhaka");
    assert_eq!(
        read(json!({
            "primary": { "usedPercent": 100, "resetsAt": 1_800_000_000 },
            "secondary": { "usedPercent": 100, "resetsAt": 1_800_100_000 },
        }))
        .as_deref(),
        Some("2027-01-16T11:46:40.000Z")
    );
    // A window with room left does not hold the turn back.
    assert_eq!(
        read(json!({
            "primary": { "usedPercent": 100, "resetsAt": 1_800_000_000 },
            "secondary": { "usedPercent": 40, "resetsAt": 1_800_100_000 },
        }))
        .as_deref(),
        Some("2027-01-15T08:00:00.000Z")
    );
    // One exhausted window without a reset, or whose reset has passed, leaves only the message.
    for snapshot in [
        json!({ "primary": { "usedPercent": 100, "resetsAt": 1_700_000_000 } }),
        json!({ "primary": { "usedPercent": 100 } }),
        json!({ "primary": { "usedPercent": 99, "resetsAt": 1_800_000_000 } }),
    ] {
        assert_eq!(read(snapshot).as_deref(), Some("2026-11-07T09:38:00.000Z"));
    }
}

#[test]
fn the_messages_reset_reads_in_codexs_zone_as_the_minute_after() {
    let read = |message: &str| reset(message, None, FAILED_AT, "Asia/Dhaka");
    for (message, expected) in [
        ("Try again at 3:37 PM.", Some("2026-11-07T09:38:00.000Z")),
        ("Try again at 12:30 PM.", Some("2026-11-07T06:31:00.000Z")),
        (
            "Upgrade, or try again at Dec 1st, 2026 12:05 AM.",
            Some("2026-11-30T18:06:00.000Z"),
        ),
        // Already past, or no time at all.
        ("Try again at 8:15 AM.", None),
        ("Try again later.", None),
        ("Try again at Foo 1st, 2026 12:05 AM.", None),
    ] {
        assert_eq!(read(message).as_deref(), expected, "{message}");
    }
    // An hour a clock change repeats takes its later instant.
    assert_eq!(
        reset(
            "Try again at 1:30 AM.",
            None,
            "2026-11-01T05:15:00Z",
            "America/New_York"
        )
        .as_deref(),
        Some("2026-11-01T06:31:00.000Z")
    );
}

#[test]
fn codexs_own_zone_wins_over_this_machines() {
    let zone = |name: &str| time_zone(&[("TZ".to_owned(), name.to_owned())].into());
    assert_eq!(zone(":Asia/Dhaka").iana_name(), Some("Asia/Dhaka"));
    assert_eq!(zone("not/a-zone"), TimeZone::system());
}
