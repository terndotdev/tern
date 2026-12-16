use super::*;

const AT: &str = "2026-12-10T00:00:00.000Z";

fn windows(output: &Value) -> Vec<Value> {
    parse_usage(&output.to_string(), AT)["windows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[test]
fn fixed_period_patterns_distinguish_labels_from_bucket_ids() {
    for (patterns, label, id) in [
        (&*MONTHLY, "30 days", "claude_30d"),
        (&*WEEKLY, "seven day", "claude_7d"),
        (&*SESSION, "5 hours", "claude_five_hour"),
    ] {
        assert!(patterns[0].is_match(label));
        assert!(patterns[1].is_match(id));
        assert!(patterns.iter().all(|pattern| !pattern.is_match("unknown")));
    }
    assert!(period_only("Current 7-day quota", None));
    assert!(!period_only("Gemini 7-day quota", None));
    assert!(GENERIC_GROUP.is_match("All models"));
    assert!(!GENERIC_GROUP.is_match("Gemini models"));
}

#[test]
fn quota_buckets_read_as_windows_named_for_their_models() {
    let output = json!({ "status": "SUCCESS", "command": { "name": "usage", "data": json!({
        "groups": [
            { "name": "Gemini Models", "buckets": [
                { "id": "gemini_5h", "window": "5 hours", "remaining_fraction": 0.25,
                  "reset_time": "2026-12-10T05:00:00Z" },
                { "name": "Weekly", "remaining_fraction": 0.0, "reset_time": "1970-01-01T00:00:00Z" },
                { "name": "Weekly", "remaining_fraction": 1.0 },
                { "name": "Off", "remaining_fraction": 0.5, "disabled": true },
                { "name": "Broken", "remaining_fraction": "half" },
            ] },
            { "name": "Usage", "buckets": [
                { "name": "Daily requests", "window": "daily", "remaining_fraction": 0.9999 },
            ] },
        ],
    }).to_string() } });
    let read = windows(&output);
    let pick = |id: &str| read.iter().find(|w| w["id"] == id).cloned().unwrap();
    let session = pick("gemini_5h");
    assert_eq!(session["kind"], "session");
    assert_eq!(session["label"], "Session \u{b7} Gemini");
    assert_eq!(session["usedPercent"], 75);
    assert_eq!(session["windowDurationMins"], 300);
    assert_eq!(session["resetsAt"], "2026-12-10T05:00:00.000Z");
    // Two buckets with no id share a slug; the epoch is no reset time.
    let weekly = pick("gemini_models_weekly");
    assert_eq!(
        (weekly["kind"].as_str(), weekly["usedPercent"].as_i64()),
        (Some("weekly"), Some(100))
    );
    assert!(weekly.get("resetsAt").is_none());
    assert_eq!(pick("gemini_models_weekly_2")["usedPercent"], 0);
    // A generic group gives no scope; the bucket's name does.
    let other = pick("usage_daily_requests_daily");
    assert_eq!(other["kind"], "other");
    assert_eq!(
        other["label"], "Daily requests",
        "the scope already names the window"
    );
    assert_eq!(other["usedPercent"], 0.01);
    assert_eq!(read.len(), 4);
}

#[test]
fn what_agy_answers_without_buckets_reads_as_a_reason() {
    let reason = |text: &str| parse_usage(text, AT)["unavailable"]["reason"].clone();
    assert_eq!(reason(""), "probeFailed");
    assert_eq!(reason("not json"), "probeFailed");
    assert_eq!(reason(r#"{"status":"ERROR","groups":[]}"#), "probeFailed");
    assert_eq!(
        reason(r#"{"command":{"data":"{oops"},"groups":[]}"#),
        "probeFailed"
    );
    // An agy that answers `usage --json` supports it, even with no bucket to show this time.
    assert_eq!(reason(r#"{"groups":[]}"#), "probeFailed");
    assert_eq!(
        reason(
            r#"{"groups":[{"name":"Gemini","buckets":[{"id":"a","disabled":true,"remaining_fraction":0.5}]}]}"#
        ),
        "probeFailed"
    );
    assert_eq!(
        classify_failure("Error: unknown command \"usage\"", ""),
        Unavailable::Unsupported
    );
    assert_eq!(
        classify_failure("network down", ""),
        Unavailable::ProbeFailed
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_read_runs_on_a_copy_of_the_sign_in_and_refuses_another_account() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let agy = dir.path().join("agy");
    // Answers only for the copied sign-in, under the temporary home it was given.
    std::fs::write(
        &agy,
        "#!/bin/sh\n[ \"$1 $2\" = 'usage --json' ] || exit 2\n\
         [ -f \"$HOME/.gemini/antigravity-cli/antigravity-oauth-token\" ] || exit 3\n\
         [ \"$AGY_CLI_FORCE_FILE_TOKEN_STORAGE\" = true ] || exit 4\n\
         printf '{\"groups\":[{\"name\":\"Claude Models\",\"buckets\":[{\"window\":\"weekly\",\"remaining_fraction\":0.5}]}]}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o755)).unwrap();
    let token = dir.path().join("token");
    std::fs::write(
        &token,
        r#"{"token":{"refresh_token":"r"},"id_token_email":"me@x.y"}"#,
    )
    .unwrap();
    let profile = |account: &str| {
        Some(TokenProfile {
            token_path: token.clone(),
            directory: Some(dir.path().to_path_buf()),
            account: account.into(),
        })
    };
    let read = probe_usage(&agy, HashMap::new(), profile("me@x.y")).await;
    assert_eq!(read["windows"][0]["label"], "Weekly \u{b7} Claude");
    let other = probe_usage(&agy, HashMap::new(), profile("you@x.y")).await;
    assert_eq!(other["unavailable"]["reason"], "probeFailed");
    // The temporary homes are gone.
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("usage-"))
        .collect();
    assert!(left.is_empty());
}

#[test]
fn a_reading_without_buckets_keeps_the_limits_read_before() {
    let good = parse_usage(
        r#"{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini_5h","window":"5 hours","remaining_fraction":0.5}]}]}"#,
        AT,
    );
    let empty = parse_usage(r#"{"groups":[]}"#, "2026-12-11T09:00:00.000Z");
    assert_eq!(
        crate::usage_limits::resolve_after_probe(Some(&good), Some(&empty)),
        Some(good)
    );
}
