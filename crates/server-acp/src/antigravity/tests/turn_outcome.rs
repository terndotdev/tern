//! Ported from upstream's `AntigravityTurnOutcome.test.ts`, with the usage limits tern reads
//! besides, and a user's own agy that has no log yet.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tern_server_acp_core::flavor::PromptOutcome;

use crate::antigravity::native::AppDataDir;
use crate::antigravity::native::turn_outcome::{Clock, usage_limit, watch_prompt_outcome};

const USER_INPUT: i64 = 14;
const PLANNER_RESPONSE: i64 = 15;
const TOOL: i64 = 8;
const ERROR_MESSAGE: i64 = 17;
const SESSION: &str = "e6aba774-5472-4277-b6ee-27b2e05570a7";
const VERIFICATION_URL: &str =
    "https://accounts.google.com/v3/signin/continue?plt=fixture&flowName=GlifWebSignIn";
const CLASSIC_VERIFICATION_URL: &str =
    "https://accounts.google.com/signin/continue?sarp=1&scc=1&plt=fixture&flowName=GlifWebSignIn";
const QUOTA_MESSAGE: &str = "You have reached your Antigravity quota for this period.";

/// The test clock stands at the epoch.
fn epoch() -> Clock {
    Arc::new(|| 0)
}

/// Error step payloads trimmed from Antigravity 1.4.5 against a local Gemini endpoint.
fn error_payload(error: &str) -> Vec<u8> {
    let mut payload = vec![0x0a, 0x24];
    payload.extend_from_slice(
        format!(
            "Agent execution terminated due to error.\u{12}agent executor error: {error}: {error}\n(1) attached stack trace\n  -- stack trace:"
        )
        .as_bytes(),
    );
    payload
}

// An unparsable reset timestamp must not hide the reset delay, nor a retry delay outrank it.
fn quota_error() -> Vec<u8> {
    error_payload(
        "Error 429, Message: Quota exhausted for test model., Status: RESOURCE_EXHAUSTED, Details: [map[@type:type.googleapis.com/google.rpc.RetryInfo retryDelay:42s] map[@type:type.googleapis.com/google.rpc.ErrorInfo domain:googleapis.com metadata:map[quotaResetDelay:3600s quotaResetTimeStamp:soon] reason:QUOTA_EXHAUSTED]]",
    )
}

fn rate_limit_error() -> Vec<u8> {
    error_payload(
        "Error 429, Message: Resource has been exhausted (e.g. check quota)., Status: RESOURCE_EXHAUSTED, Details: [map[@type:type.googleapis.com/google.rpc.ErrorInfo domain:cloudcode-pa.googleapis.com reason:RATE_LIMIT_EXCEEDED] map[@type:type.googleapis.com/google.rpc.RetryInfo retryDelay:42s]]",
    )
}

fn retired_quota_error() -> Vec<u8> {
    error_payload(
        "Error 429, Message: Quota exhausted for test model., Status: RESOURCE_EXHAUSTED, Details: [map[@type:type.googleapis.com/google.rpc.ErrorInfo domain:googleapis.com metadata:map[quotaResetDelay:3600s quotaResetTimeStamp:2026-11-09T01:05:00Z] reason:QUOTA_EXHAUSTED]]",
    )
}

fn invalid_argument_error() -> Vec<u8> {
    error_payload(
        "Error 400, Message: Request contains an invalid argument., Status: INVALID_ARGUMENT, Details: []",
    )
}

// The harness renders a gateway failure with its HTTP status line in place of a gRPC status.
fn bad_gateway_error() -> Vec<u8> {
    let mut payload = error_payload(
        "Error 502, Message: Bad Gateway: Failed to connect to backend API, Status: 502 Bad Gateway, Details: []",
    );
    payload.extend_from_slice(b"\nThe model is currently unreachable.");
    payload
}

fn verification_error(url: Option<&str>, compact: bool) -> Vec<u8> {
    let metadata = match url {
        Some(url) => json!({ "validation_url": url }),
        None => json!({}),
    };
    let response = json!({
        "error": {
            "code": 403,
            "details": [
                { "@type": "type.googleapis.com/google.rpc.Help", "links": [] },
                {
                    "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                    "domain": "cloudcode-pa.googleapis.com",
                    "metadata": metadata,
                    "reason": "VALIDATION_REQUIRED",
                },
            ],
            "message": "Verify your account to continue.",
            "status": "PERMISSION_DENIED",
        },
    });
    let body = if compact {
        response.to_string()
    } else {
        serde_json::to_string_pretty(&response).unwrap()
    };
    error_payload(&format!(
        "Verification Required\u{12}PERMISSION_DENIED (code 403): Verify your account to continue.\u{1a}HTTP 403 Forbidden\n\n{body}\n"
    ))
}

// Vertex Claude rejects a resumed history whose saved thinking block lost its signature.
fn missing_signature_error() -> Vec<u8> {
    error_payload(
        r#"Error 400, Message: {"type":"error","error":{"type":"invalid_request_error","message":"messages.1.content.0.thinking.signature: Field required"},"request_id":"req_vrtx_test"}, Status: INVALID_ARGUMENT, Details: []"#,
    )
}

fn invalid_signature_error() -> Vec<u8> {
    error_payload(
        r#"Error 400, Message: {"type":"error","error":{"type":"invalid_request_error","message":"messages.3.content.0: Invalid `signature` in `thinking` block"}}, Status: INVALID_ARGUMENT, Details: []"#,
    )
}

fn not_found_error() -> Vec<u8> {
    error_payload(
        "Error 404, Message: Requested entity was not found., Status: NOT_FOUND, Details: []",
    )
}

// Antigravity 1.5 with a Google account writes "STATUS (code NNN): message", then the HTTP body.
fn status_not_found_error() -> Vec<u8> {
    let mut payload = vec![0x12, 0x37];
    payload.extend_from_slice(
        "NOT_FOUND (code 404): Requested entity was not found.\u{1a}\u{80}\u{1}HTTP 404 Not Found\n\n{\"error\":{\"code\":404,\"message\":\"Requested entity was not found.\",\"status\":\"NOT_FOUND\"}}"
            .as_bytes(),
    );
    payload
}

// Antigravity 1.5 states the quota reset only as a Go duration in its message.
fn status_quota_error() -> Vec<u8> {
    let mut payload = vec![0x12, 0x6e];
    payload.extend_from_slice(
        b"RESOURCE_EXHAUSTED (code 429): Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 4m42s.",
    );
    payload
}

fn reusable(failure: Value) -> Option<PromptOutcome> {
    Some(PromptOutcome::Failed {
        failure,
        thread_disposition: "reusable".to_owned(),
        resume_with: None,
    })
}

fn failure_of(outcome: Option<PromptOutcome>) -> Value {
    match outcome {
        Some(PromptOutcome::Failed { failure, .. }) => failure,
        other => panic!("expected a failure, got {other:?}"),
    }
}

fn end_turn() -> Value {
    json!({ "stopReason": "end_turn" })
}

/// A session's log, written as agy writes steps.
struct Log {
    profile: tempfile::TempDir,
    app_data: AppDataDir,
    next_index: i64,
}

impl Log {
    fn new(app_data: AppDataDir) -> Self {
        let profile = tempfile::tempdir().unwrap();
        fs::create_dir_all(profile.path().join(app_data.name()).join("conversations")).unwrap();
        Self {
            profile,
            app_data,
            next_index: 0,
        }
    }

    fn conversations(&self) -> PathBuf {
        self.profile
            .path()
            .join(self.app_data.name())
            .join("conversations")
    }

    fn append(&mut self, steps: &[(i64, Vec<u8>)]) {
        append_steps(
            &self.conversations().join(format!("{SESSION}.db")),
            steps,
            Some(&mut self.next_index),
        );
    }

    /// Arms the check, writes the prompt's steps, and checks its answer.
    fn turn(
        &mut self,
        steps: &[(i64, Vec<u8>)],
        result: Value,
        retired: bool,
    ) -> Option<PromptOutcome> {
        let check = watch_prompt_outcome(self.profile.path(), self.app_data, SESSION, epoch());
        self.append(steps);
        check.check(&result, retired)
    }
}

fn append_steps(database: &Path, steps: &[(i64, Vec<u8>)], next_index: Option<&mut i64>) {
    let database = Connection::open(database).unwrap();
    database
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS steps (idx INTEGER PRIMARY KEY, step_type INTEGER, step_payload BLOB)",
        )
        .unwrap();
    match next_index {
        Some(next_index) => {
            for (step_type, payload) in steps {
                database
                    .execute(
                        "INSERT INTO steps VALUES (?, ?, ?)",
                        params![*next_index, step_type, payload],
                    )
                    .unwrap();
                *next_index += 1;
            }
        }
        None => {
            for (step_type, payload) in steps {
                database
                    .execute(
                        "INSERT INTO steps (step_type, step_payload) VALUES (?, ?)",
                        params![step_type, payload],
                    )
                    .unwrap();
            }
        }
    }
}

fn input() -> Vec<u8> {
    b"Run the fixture.".to_vec()
}

fn reply() -> Vec<u8> {
    b"FIXTURE_OK".to_vec()
}

#[test]
fn fails_only_turns_whose_own_steps_end_in_an_upstream_error() {
    let mut log = Log::new(AppDataDir::Managed);
    let errored = |error: Vec<u8>| vec![(USER_INPUT, input()), (ERROR_MESSAGE, error)];

    // The first prompt creates the session log.
    assert_eq!(
        log.turn(
            &[(USER_INPUT, input()), (PLANNER_RESPONSE, reply())],
            end_turn(),
            false
        ),
        None
    );
    assert_eq!(
        log.turn(&errored(quota_error()), end_turn(), false),
        reusable(json!({
            "class": "usage_limit",
            "message": QUOTA_MESSAGE,
            "code": "RESOURCE_EXHAUSTED",
            "retryable": true,
            "resetAt": "1970-01-01T01:00:00.000Z",
        }))
    );
    let failure = failure_of(log.turn(&errored(status_quota_error()), end_turn(), false));
    assert_eq!(
        (&failure["class"], &failure["resetAt"]),
        (&json!("usage_limit"), &json!("1970-01-01T00:04:42.000Z"))
    );
    // The earlier error step is outside this turn.
    let quoted_notice = b"Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 1 hour.".to_vec();
    assert_eq!(
        log.turn(
            &[(USER_INPUT, input()), (PLANNER_RESPONSE, quoted_notice)],
            json!({ "stopReason": "end_turn", "usage": { "inputTokens": 42, "outputTokens": 3, "totalTokens": 54 } }),
            false,
        ),
        None
    );
    assert_eq!(
        log.turn(&errored(rate_limit_error()), end_turn(), false),
        reusable(json!({
            "class": "usage_limit",
            "message": "Resource has been exhausted (e.g. check quota).",
            "code": "RESOURCE_EXHAUSTED",
            "retryable": true,
            "resetAt": "1970-01-01T00:00:42.000Z",
        }))
    );
    assert_eq!(
        log.turn(&errored(invalid_argument_error()), end_turn(), false),
        reusable(json!({
            "class": "provider_error",
            "message": "Request contains an invalid argument.",
            "code": "INVALID_ARGUMENT",
            "retryable": false,
        }))
    );
    let failure = failure_of(log.turn(&errored(bad_gateway_error()), end_turn(), false));
    assert_eq!(failure["class"], "provider_error");
    assert_eq!(
        failure["message"],
        "Bad Gateway: Failed to connect to backend API"
    );
    assert_eq!(failure["retryable"], true);
    // A prompt the watchdog retired keeps an absolute reset time but drops a relative one.
    let failure = failure_of(log.turn(&errored(rate_limit_error()), end_turn(), true));
    assert_eq!(failure.get("resetAt"), None);
    let failure = failure_of(log.turn(&errored(retired_quota_error()), end_turn(), true));
    assert_eq!(failure["resetAt"], "2026-11-09T01:05:00.000Z");
    // A 404 after the turn already reached the model is a transient edge error, not a bad model.
    for error in [not_found_error(), status_not_found_error()] {
        assert_eq!(
            log.turn(
                &[
                    (USER_INPUT, input()),
                    (PLANNER_RESPONSE, reply()),
                    (TOOL, reply()),
                    (ERROR_MESSAGE, error)
                ],
                end_turn(),
                false,
            ),
            Some(PromptOutcome::Failed {
                failure: json!({
                    "class": "provider_error",
                    "message": "Requested entity was not found.",
                    "code": "NOT_FOUND",
                    "retryable": true,
                }),
                thread_disposition: "reusable".to_owned(),
                resume_with: Some("continue".to_owned()),
            })
        );
    }
    // A 404 before the model answered is an unknown or unentitled model.
    let failure = failure_of(log.turn(&errored(status_not_found_error()), end_turn(), false));
    assert_eq!(failure["retryable"], false);
    // Google account verification errors carry the verified continuation link on pretty and
    // compact HTTP bodies, and leave out untrusted or malformed URLs.
    for (url, compact, accepted) in [
        (Some(VERIFICATION_URL), false, true),
        (Some(CLASSIC_VERIFICATION_URL), true, true),
        (None, false, false),
        (
            Some("https://accounts.google.com.example.invalid/v3/signin/continue?plt=fixture"),
            false,
            false,
        ),
        (
            Some("https://accounts.google.com/v3/signin/continue?plt=fixture\u{7}"),
            false,
            false,
        ),
    ] {
        let mut expected = json!({
            "class": "permission_error",
            "message": "Verify your Google account, then retry this turn.",
            "code": "VALIDATION_REQUIRED",
            "retryable": false,
        });
        if accepted && let Some(url) = url {
            expected["verificationUrl"] = json!(url);
        }
        assert_eq!(
            log.turn(
                &errored(verification_error(url, compact)),
                end_turn(),
                false
            ),
            reusable(expected),
            "{url:?}"
        );
    }
    assert_eq!(
        log.turn(
            &[(
                PLANNER_RESPONSE,
                verification_error(Some(VERIFICATION_URL), false)
            )],
            end_turn(),
            false
        ),
        None
    );
    // A saved thinking block without a valid signature fails every later prompt.
    for error in [missing_signature_error(), invalid_signature_error()] {
        match log.turn(&errored(error), end_turn(), false) {
            Some(PromptOutcome::Failed {
                failure,
                thread_disposition,
                ..
            }) => {
                assert_eq!(failure["code"], "INVALID_THINKING_SIGNATURE");
                assert_eq!(thread_disposition, "broken");
            }
            other => panic!("expected a failure, got {other:?}"),
        }
    }
    // A completed tool keeps its usage, and the turn still fails.
    let failure = failure_of(log.turn(
        &[(USER_INPUT, input()), (PLANNER_RESPONSE, reply()), (TOOL, reply()), (ERROR_MESSAGE, quota_error())],
        json!({ "stopReason": "end_turn", "usage": { "inputTokens": 40, "outputTokens": 5, "totalTokens": 45 } }),
        false,
    ));
    assert_eq!(failure["class"], "usage_limit");
    assert_eq!(
        log.turn(
            &[(USER_INPUT, input()), (PLANNER_RESPONSE, reply())],
            end_turn(),
            false
        ),
        None
    );
    // The agent maps the SDK's QUOTA_EXHAUSTED stop reason to `refusal`.
    assert_eq!(
        log.turn(&[], json!({ "stopReason": "refusal" }), false),
        reusable(json!({
            "class": "usage_limit",
            "message": QUOTA_MESSAGE,
            "code": "QUOTA_EXHAUSTED",
            "retryable": true,
        }))
    );
}

#[test]
fn reads_only_this_sessions_own_unlinked_log_and_keeps_a_typed_refusal() {
    let profile = tempfile::tempdir().unwrap();
    let conversations = profile.path().join("antigravity-acp").join("conversations");
    fs::create_dir_all(&conversations).unwrap();
    let peer = conversations.join("0d9c2b4e-1111-4222-8333-944455556666.db");
    let own = conversations.join(format!("{SESSION}.db"));
    let watch = || watch_prompt_outcome(profile.path(), AppDataDir::Managed, SESSION, epoch());
    let refusal = json!({ "stopReason": "refusal" });

    // The session's log links to a peer session; the peer's new error step is not this turn's.
    append_steps(&peer, &[(USER_INPUT, b"peer".to_vec())], None);
    symlink(&peer, &own).unwrap();
    let linked = watch();
    append_steps(&peer, &[(ERROR_MESSAGE, quota_error())], None);
    assert_eq!(linked.check(&end_turn(), false), None);
    assert_eq!(
        failure_of(linked.check(&refusal, false))["class"],
        "usage_limit"
    );

    // An unreadable log gives no evidence, but the agent's typed refusal still fails the turn.
    fs::remove_file(&own).unwrap();
    fs::write(&own, "not a database").unwrap();
    let corrupt = watch();
    assert_eq!(corrupt.check(&end_turn(), false), None);
    assert_eq!(
        corrupt.check(&refusal, false),
        reusable(json!({
            "class": "usage_limit",
            "message": QUOTA_MESSAGE,
            "code": "QUOTA_EXHAUSTED",
            "retryable": true,
        }))
    );
}

#[test]
fn a_json_quota_body_is_a_usage_limit_in_either_agys_log() {
    // The user's own agy may not have written its first conversation yet.
    let profile = tempfile::tempdir().unwrap();
    let check = watch_prompt_outcome(profile.path(), AppDataDir::Local, SESSION, epoch());
    let conversations = profile.path().join("antigravity-cli").join("conversations");
    fs::create_dir_all(&conversations).unwrap();
    let json_quota = error_payload(
        r#"Error 400 {"error":{"code":429,"details":[{"reason": "QUOTA_EXHAUSTED","metadata":{"quotaResetDelay":"0s","retryDelay":"90s"}}]}}"#,
    );
    append_steps(
        &conversations.join(format!("{SESSION}.db")),
        &[(USER_INPUT, input()), (ERROR_MESSAGE, json_quota.clone())],
        None,
    );
    // A zero delay gives way to the next one.
    let limited = reusable(json!({
        "class": "usage_limit",
        "message": QUOTA_MESSAGE,
        "code": "QUOTA_EXHAUSTED",
        "retryable": true,
        "resetAt": "1970-01-01T00:01:30.000Z",
    }));
    assert_eq!(check.check(&end_turn(), false), limited);
    // A managed agy without the folder proves nothing.
    let managed = tempfile::tempdir().unwrap();
    let check = watch_prompt_outcome(managed.path(), AppDataDir::Managed, SESSION, epoch());
    let conversations = managed.path().join("antigravity-acp").join("conversations");
    fs::create_dir_all(&conversations).unwrap();
    append_steps(
        &conversations.join(format!("{SESSION}.db")),
        &[(USER_INPUT, input()), (ERROR_MESSAGE, json_quota.clone())],
        None,
    );
    assert_eq!(check.check(&end_turn(), false), None);
    let mut log = Log::new(AppDataDir::Managed);
    assert_eq!(
        log.turn(
            &[(USER_INPUT, input()), (ERROR_MESSAGE, json_quota)],
            end_turn(),
            false
        ),
        limited
    );

    // A linked folder on the way refuses the log either way.
    let linked = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    symlink(elsewhere.path(), linked.path().join("antigravity-cli")).unwrap();
    let check = watch_prompt_outcome(linked.path(), AppDataDir::Local, SESSION, epoch());
    fs::create_dir(elsewhere.path().join("conversations")).unwrap();
    append_steps(
        &elsewhere
            .path()
            .join("conversations")
            .join(format!("{SESSION}.db")),
        &[(ERROR_MESSAGE, quota_error())],
        None,
    );
    assert_eq!(check.check(&end_turn(), false), None);
}

#[test]
fn every_form_of_a_reached_quota_is_a_usage_limit() {
    for (text, reset_at) in [
        (
            "You have exhausted your capacity on this model. Your quota will reset after 4h32m10s.",
            Some("1970-01-01T04:32:10.000Z"),
        ),
        (
            "Individual quota reached. Resets in 4m42s.",
            Some("1970-01-01T00:04:42.000Z"),
        ),
        (
            "Quota exceeded for quota metric 'Requests' of service 'cloudcode-pa.googleapis.com'.",
            None,
        ),
        (
            "You have exceeded your current quota, please check your plan.",
            None,
        ),
        ("HTTP 429 Too Many Requests", None),
        (
            "rpc error: code = ResourceExhausted, RESOURCE_EXHAUSTED",
            None,
        ),
        (
            r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","details":[{"retryDelay":"42s"}]}}"#,
            Some("1970-01-01T00:00:42.000Z"),
        ),
        (
            r#"{"reason": "RATE_LIMIT_EXCEEDED", "metadata": {"quotaResetTimeStamp": "2026-11-09T01:05:00Z"}}"#,
            Some("2026-11-09T01:05:00.000Z"),
        ),
    ] {
        let failure = usage_limit(text, 0).unwrap_or_else(|| panic!("a usage limit: {text}"));
        assert_eq!(failure["class"], "usage_limit", "{text}");
        assert_eq!(
            failure.get("resetAt").and_then(Value::as_str),
            reset_at,
            "{text}"
        );
        // agy's log says it the same way.
        let mut log = Log::new(AppDataDir::Managed);
        let logged = log.turn(&[(ERROR_MESSAGE, error_payload(text))], end_turn(), false);
        assert_eq!(failure_of(logged)["class"], "usage_limit", "{text}");
    }
    for text in [
        "Authentication required",
        "Error 503, Message: The service is overloaded., Status: UNAVAILABLE, Details: []",
        "The request took 429 ms.",
        "Resets in 5m.",
    ] {
        assert_eq!(usage_limit(text, 0), None, "{text}");
    }
}

#[test]
fn completes_a_retired_prompt_whose_reply_finished() {
    let profile = tempfile::tempdir().unwrap();
    let conversations = profile.path().join("antigravity-acp").join("conversations");
    fs::create_dir_all(&conversations).unwrap();
    let database = Connection::open(conversations.join(format!("{SESSION}.db"))).unwrap();
    database
        .execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, step_payload BLOB)")
        .unwrap();
    let check = watch_prompt_outcome(profile.path(), AppDataDir::Managed, SESSION, epoch());
    database
        .execute(
            "INSERT INTO steps VALUES (0, ?, NULL, ?), (1, ?, 3, ?)",
            params![USER_INPUT, input(), PLANNER_RESPONSE, reply()],
        )
        .unwrap();
    assert_eq!(
        check.check(&json!({}), true),
        Some(PromptOutcome::Completed)
    );
    // Only a retired prompt's silence counts as an answer.
    assert_eq!(check.check(&end_turn(), false), None);
}
