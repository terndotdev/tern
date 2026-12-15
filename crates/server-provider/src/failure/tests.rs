//! `packages/provider-core/src/server/failure.test.ts`. Effect errors appear as the JSON their
//! schemas encode; the cyclic and throwing-accessor causes have no JSON form.

use serde_json::{Value, json};

use super::*;

fn message_of(cause: Value) -> String {
    let failure = make_provider_failure(&ProviderFailureInput {
        cause: Some(&cause),
        ..Default::default()
    });
    failure["message"].as_str().unwrap().to_owned()
}

#[test]
fn terminal_failure_keeps_limit_metadata_when_the_message_is_blank() {
    let partial = json!({
        "class": "usage_limit",
        "message": "\u{feff} ",
        "code": "untrusted-provider-detail",
        "retryable": true,
        "resetAt": "2099-01-01T00:00:00Z",
        "verificationUrl": "https://accounts.google.com/signin/continue?token=synthetic",
        "stderr": "untrusted provider output",
    });
    assert_eq!(
        terminal_failure(&partial).into_owned(),
        json!({
            "class": "usage_limit",
            "message": MISSING_TURN_FAILURE_MESSAGE,
            "code": null,
            "retryable": true,
            "resetAt": "2099-01-01T00:00:00.000Z",
        }),
    );
}

#[test]
fn redacts_credentials_and_url_secrets_from_provider_failures() {
    let failure = make_provider_failure(&ProviderFailureInput {
        message: Some(
            r#"request failed: Authorization: Bearer bearer-secret https://user:pass@example.test/path?access_token=url-secret#fragment {"token":"json-secret"} api_key=key-secret sk-abcdefghijklmnop"#,
        ),
        code: Some("provider_rejected"),
        class: Some("provider_error"),
        ..Default::default()
    });
    assert_eq!(failure["class"], "provider_error");
    assert_eq!(failure["code"], "provider_rejected");
    let message = failure["message"].as_str().unwrap();
    assert!(message.contains("[REDACTED]"));
    assert!(message.contains("https://example.test/path"));
    for secret in [
        "bearer-secret",
        "user:pass",
        "url-secret",
        "json-secret",
        "key-secret",
        "sk-abcdefghijklmnop",
    ] {
        assert!(!message.contains(secret), "{message}");
    }
}

#[test]
fn redacts_credentials_whose_key_names_end_in_a_credential_word() {
    let failure = make_provider_failure(&ProviderFailureInput {
        code: Some(r#"{"refresh_token":"code value"}"#),
        message: Some(
            r#"oauth refresh failed: client_secret=client-value refresh_token=refresh-value {"client_secret":"json-value"} clientSecret: camel-value X-Auth-Token: header-value max_tokens=4096"#,
        ),
        ..Default::default()
    });
    assert_eq!(failure["code"], r#"{"refresh_token":"[REDACTED]"}"#);
    assert_eq!(
        failure["message"],
        r#"oauth refresh failed: client_secret=[REDACTED] refresh_token=[REDACTED] {"client_secret":"[REDACTED]"} clientSecret: [REDACTED] X-Auth-Token: [REDACTED] max_tokens=4096"#
    );
}

#[test]
fn reports_an_oversized_provider_request_as_not_retryable_instead_of_the_gateways_error_page() {
    for message in [
        "413 <html>\n<head><title>413 Request Entity Too Large</title></head>\n<body>\n<center><h1>413 Request Entity Too Large</h1></center>\n<hr><center>nginx</center>\n</body>\n</html>",
        "unexpected status 413 Payload Too Large: request body exceeds the limit",
        r#"API Error: 413 {"type":"error","error":{"type":"request_too_large"}}"#,
    ] {
        let failure = make_provider_failure(&ProviderFailureInput {
            message: Some(message),
            class: Some("provider_error"),
            retryable: Some(true),
            ..Default::default()
        });
        assert_eq!(failure["class"], "provider_error");
        assert_eq!(failure["retryable"], false);
        assert_eq!(failure["message"], REQUEST_TOO_LARGE_MESSAGE);
    }
    for message in [
        "Request too large for gpt-4o on tokens per min (TPM): Limit 30000, Requested 41300.",
        "Rate limited after 413 requests.",
        "Tool result content too large to return.",
    ] {
        let failure = make_provider_failure(&ProviderFailureInput {
            message: Some(message),
            retryable: Some(true),
            ..Default::default()
        });
        assert_eq!(failure["message"], message);
        assert_eq!(failure["retryable"], true);
    }
}

#[test]
fn does_not_split_a_surrogate_pair_at_the_truncation_boundary() {
    let long = format!(
        "{}\u{1F680}tail",
        "a".repeat(MAX_PROVIDER_FAILURE_MESSAGE_LENGTH - 2)
    );
    let failure = make_provider_failure(&ProviderFailureInput {
        message: Some(&long),
        ..Default::default()
    });
    let message = failure["message"].as_str().unwrap();
    assert_eq!(utf16_len(message), MAX_PROVIDER_FAILURE_MESSAGE_LENGTH - 1);
    assert!(message.ends_with('\u{2026}'));
    assert!(!message.contains('\u{1F680}'));
}

#[test]
fn does_not_expose_arbitrary_cause_messages_and_preserves_explicit_messages() {
    let cause = json!({
        "message": "Adapter failed",
        "cause": { "message": "Session expired. Sign in again." },
    });
    for value in [
        cause,
        json!("Session expired. Sign in again."),
        json!({ "message": "Session expired. Sign in again." }),
    ] {
        assert_eq!(message_of(value.clone()), "Provider turn failed.");
        let failure = make_provider_failure(&ProviderFailureInput {
            cause: Some(&value),
            message: Some("Provider connection closed."),
            ..Default::default()
        });
        assert_eq!(failure["message"], "Provider connection closed.");
    }
}

#[test]
fn preserves_actionable_tern_errors_wrapped_by_turn_startup() {
    for (error, message) in [
        (
            json!({ "_tag": "ContextHandoffBudgetError" }),
            CONTEXT_HANDOFF_BUDGET_MESSAGE,
        ),
        (
            json!({ "_tag": "ContextHandoffBackgroundWorkError" }),
            CONTEXT_HANDOFF_BACKGROUND_WORK_MESSAGE,
        ),
        (
            json!({
                "_tag": "ProviderSetupError",
                "instanceId": "codex",
                "operation": "runtime",
                "detail": "Codex 0.144.3 does not work with this tern release.",
                "message": "Codex 0.144.3 does not work with this tern release.",
            }),
            "Codex 0.144.3 does not work with this tern release.",
        ),
    ] {
        let cause = json!({
            "_tag": "ProviderAdapterTurnStartError",
            "driver": "codex",
            "threadId": "thread:handoff-error",
            "cause": error,
        });
        assert_eq!(message_of(cause), message);
    }
    let unanswered = "Codex app-server did not answer turn/start within 2 minutes.";
    assert_eq!(
        message_of(json!({
            "_tag": "ProviderAdapterEventStreamError",
            "cause": { "_tag": "CodexAppServerUnresponsiveError", "message": unanswered },
        })),
        unanswered
    );
}

#[test]
fn names_how_the_provider_process_exited_and_the_stage_it_failed_in_without_its_output() {
    for (exit, status) in [
        (json!({ "signal": "SIGILL" }), " after signal SIGILL"),
        (json!({ "code": 134 }), " with code 134"),
        (json!({}), ""),
        (json!({ "signal": "SIGILL Bearer signal-secret" }), ""),
    ] {
        let mut exited = json!({
            "_tag": "AcpProcessExitedError",
            "pid": 4242,
            "stderr": "*** SIGILL *** token=stderr-secret",
            "cause": { "message": "Process interrupted with private-detail" },
        });
        exited
            .as_object_mut()
            .unwrap()
            .extend(exit.as_object().unwrap().clone());
        let session_open_failure = json!({
            "_tag": "ProviderSessionOpenError",
            "cause": {
                "_tag": "ProviderAdapterOpenSessionError",
                "driver": "antigravity",
                "providerSessionId": "provider-session:private-id",
                "cause": exited,
            },
        });
        let expected = format!(
            "The provider session could not be opened: the provider process exited{status}. Check the server logs for the provider's output, then retry the turn."
        );
        assert_eq!(
            known_provider_failure_message(Some(&session_open_failure)).as_deref(),
            Some(expected.as_str())
        );
        assert_eq!(message_of(session_open_failure), expected);
    }
    assert_eq!(
        message_of(json!({ "_tag": "AcpProcessExitedError", "code": 1 })),
        "The provider process exited with code 1. Check the server logs for the provider's output, then retry the turn."
    );
    let denied = message_of(json!({
        "_tag": "CodexAppServerProcessExitedError",
        "code": 1,
        "stderr": "Error: Operation not permitted (os error 1) at /Users/private/Desktop",
    }));
    assert!(denied.contains("The provider process exited with code 1. It was denied access"));
    assert!(denied.contains("Files and Folders"));
    assert!(!denied.contains("/Users/private"));
}

#[test]
fn tells_the_user_to_sign_in_only_when_an_acp_agent_answers_auth_required() {
    let session_open_failure = |code: i64| {
        json!({
            "_tag": "ProviderSessionOpenError",
            "cause": {
                "_tag": "ProviderAdapterOpenSessionError",
                "driver": "acpRegistry",
                "providerSessionId": "provider-session:private-id",
                "cause": { "_tag": "AcpRequestError", "code": code, "errorMessage": "Private agent text" },
            },
        })
    };
    assert_eq!(
        message_of(session_open_failure(-32000)),
        "The provider needs you to sign in. Sign in from its provider settings or with its own CLI or app, then retry the turn."
    );
    assert_eq!(
        known_provider_failure_message(Some(&session_open_failure(-32603))),
        None
    );
}

#[test]
fn keeps_unrecognized_reasons_and_provider_text_out_of_category_messages() {
    for cause in [
        json!("Private launch command"),
        json!({ "_tag": "ProviderAdapterProtocolError", "detail": "Pi model 'private-config' is invalid" }),
        json!({ "_tag": "ProviderAdapterProtocolError", "reason": "private-config" }),
        json!({ "_tag": "ProviderAdapterProtocolError", "reason": "constructor" }),
        json!({ "_tag": "constructor", "cause": "private-config" }),
        json!({
            "_tag": "CodexAppServerRequestError",
            "method": "thread/goal/set",
            "message": "thread not found: private-thread",
        }),
        json!({
            "_tag": "CodexAppServerRequestError",
            "method": "turn/start",
            "message": "goal objective must be at most 4000 characters",
        }),
        json!({ "_tag": "CommandExecutionError", "command": "goal", "message": "private-goal-output" }),
        json!({
            "_tag": "CommandExecutionError",
            "command": "review",
            "message": "A goal objective is limited to 4000 characters (got 4001).",
        }),
    ] {
        assert_eq!(
            message_of(json!({ "_tag": "ProviderAdapterTurnStartError", "cause": cause })),
            "The provider could not start this turn. Retry the turn; if it keeps failing, check the provider setup and server logs."
        );
    }
    assert_eq!(
        message_of(
            json!({ "_tag": "ProviderAdapterProtocolError", "reason": "previous_turn_active" })
        ),
        "Provider turn failed."
    );
}

#[test]
fn names_the_reason_a_turn_could_not_start_and_the_goals_codex_and_opencode_reject() {
    assert_eq!(
        message_of(json!({
            "_tag": "ProviderAdapterTurnStartError",
            "cause": { "_tag": "ProviderAdapterProtocolError", "reason": "previous_turn_active" },
        })),
        "The provider could not start this turn: the previous turn is still running. Retry the turn; if it keeps failing, check the provider setup and server logs."
    );
    assert_eq!(
        message_of(json!({
            "_tag": "CodexAppServerRequestError",
            "method": "thread/goal/set",
            "message": "goal objective must not be empty",
        })),
        "Codex rejected the goal: goal objective must not be empty."
    );
    assert_eq!(
        message_of(json!({
            "_tag": "CommandExecutionError",
            "command": "goal",
            "message": "A goal objective is limited to 4000 characters (got 4001).",
        })),
        "OpenCode rejected the goal: A goal objective is limited to 4000 characters (got 4001). Shorten it and send /goal again."
    );
    assert_eq!(
        message_of(json!({
            "_tag": "CommandExecutionError",
            "command": "goal",
            "message": "No paused goal to resume.",
        })),
        "OpenCode has no paused goal to resume."
    );
}

#[test]
fn names_a_managed_codex_policy_that_refuses_the_threads_access_mode() {
    let message = message_of(json!({
        "_tag": "ProviderAdapterTurnStartError",
        "cause": {
            "_tag": "CodexAppServerRequestError",
            "method": "turn/start",
            "code": -32600,
            "message": "invalid thread settings override: invalid value for `sandbox_mode`: `DangerFullAccess` is not in the allowed set [ReadOnly, WorkspaceWrite] (set by /etc/codex/requirements.toml)",
        },
    }));
    assert_eq!(
        message,
        "Codex's managed requirements do not allow `sandbox_mode` `DangerFullAccess`, which this thread's access mode uses. Switch the thread to an access mode the policy allows."
    );
}

#[test]
fn uses_the_innermost_category_without_carrying_an_outer_reason_into_it() {
    assert_eq!(
        message_of(json!({
            "_tag": "ProviderAdapterTurnStartError",
            "cause": {
                "_tag": "ProviderAdapterProtocolError",
                "reason": "previous_turn_active",
                "cause": { "_tag": "ProviderAdapterOpenSessionError" },
            },
        })),
        "The provider session could not be opened. Check that the provider is installed and signed in, then retry the turn."
    );
}

#[test]
fn explains_a_native_thread_another_client_is_writing_to() {
    let in_use = "This conversation is open in another Codex client.";
    assert_eq!(
        message_of(json!({
            "_tag": "ProviderAdapterTurnStartError",
            "cause": {
                "_tag": "ProviderAdapterThreadInUseError",
                "detail": in_use,
                "message": in_use,
                "cause": { "message": "thread provider-thread:in-use already has an active writer" },
            },
        })),
        in_use
    );
}

#[test]
fn does_not_expose_defect_text_nested_inside_a_known_error_category() {
    let message = message_of(json!({
        "_tag": "ProviderAdapterEventStreamError",
        "cause": {
            "message": format!(
                "Session rejected: Bearer nested-secret https://user:pass@example.test/path?token=secret {}",
                "x".repeat(5000)
            ),
        },
    }));
    assert!(message.contains("provider event stream closed unexpectedly"));
    for secret in [
        "Session rejected:",
        "nested-secret",
        "user:pass",
        "token=secret",
    ] {
        assert!(!message.contains(secret));
    }
    assert!(utf16_len(&message) < MAX_PROVIDER_FAILURE_MESSAGE_LENGTH);
}

#[test]
fn does_not_serialize_arbitrary_provider_causes() {
    let cause = json!({
        "payload": { "authorization": "Bearer nested-secret" },
        "stack": "private provider stack",
    });
    let failure = make_provider_failure(&ProviderFailureInput {
        cause: Some(&cause),
        class: Some("transport_error"),
        ..Default::default()
    });
    assert_eq!(
        failure.to_string(),
        r#"{"class":"transport_error","message":"Provider turn failed.","code":null,"retryable":null}"#
    );
}

#[test]
fn takes_the_code_from_the_cause_and_the_reset_time_only_for_usage_limits() {
    let cause = json!({ "_tag": "ProviderAdapterRequestError", "code": "rate_limited" });
    let failure = make_provider_failure(&ProviderFailureInput {
        cause: Some(&cause),
        class: Some("usage_limit"),
        reset_at: Some("2026-12-08T10:00:00+09:00"),
        ..Default::default()
    });
    assert_eq!(
        failure.to_string(),
        r#"{"class":"usage_limit","message":"Provider turn failed.","code":"rate_limited","retryable":null,"resetAt":"2026-12-08T01:00:00.000Z"}"#
    );
    let failure = make_provider_failure(&ProviderFailureInput {
        class: Some("provider_error"),
        reset_at: Some("2026-12-08T10:00:00Z"),
        code: Some(" \u{7} "),
        ..Default::default()
    });
    assert_eq!(failure.get("resetAt"), None);
    assert_eq!(failure["code"], Value::Null);
}

#[test]
fn keeps_only_trusted_google_account_verification_urls_on_provider_failures() {
    for url in [
        "https://accounts.google.com/v3/signin/continue?plt=fixture&flowName=GlifWebSignIn",
        "https://accounts.google.com/signin/continue?sarp=1&scc=1&plt=fixture",
    ] {
        let value = json!(url);
        let failure = make_provider_failure(&ProviderFailureInput {
            verification_url: Some(&value),
            ..Default::default()
        });
        assert_eq!(failure["verificationUrl"], url);
    }
    for invalid in [
        "",
        "http://accounts.google.com/v3/signin/continue?plt=fixture",
        "https://accounts.google.com/v3/signin/continue?",
        "https://accounts.google.com/logout?continue=https://example.invalid",
        "https://accounts.google.com.example.invalid/v3/signin/continue?plt=fixture",
        "https://accounts.google.com/v3/signin/continue?plt=fixture#frag",
        "https://accounts.google.com/v3/signin/continue?plt=fixture\u{7}",
    ] {
        let value = json!(invalid);
        let failure = make_provider_failure(&ProviderFailureInput {
            verification_url: Some(&value),
            ..Default::default()
        });
        assert_eq!(failure.get("verificationUrl"), None, "{invalid}");
    }
}

fn context<'a>(
    failure: &'a Value,
    provider_turn_id: &'a str,
    run: bool,
) -> ProviderFailureItemContext<'a> {
    ProviderFailureItemContext {
        id: None,
        driver: "codex",
        thread_id: "thread:provider-failure-id",
        run_id: run.then_some("run:provider-failure-id"),
        node_id: run.then_some("node:provider-failure-id"),
        provider_thread_id: "provider-thread:provider-failure-id",
        provider_turn_id,
        item_ordinal: 101,
        failure,
    }
}

#[test]
fn keys_terminal_failure_items_by_provider_turn_across_retries_and_fallback_paths() {
    let failure = make_provider_failure(&ProviderFailureInput {
        message: Some("Provider failed"),
        ..Default::default()
    });
    let at = "2026-06-22T12:00:00.000Z";
    let first = "provider-turn:provider-failure-id:first";
    let second = "provider-turn:provider-failure-id:second";
    let first_attempt =
        make_provider_failure_turn_item(&context(&failure, first, true), None, None, at);
    let retried_attempt =
        make_provider_failure_turn_item(&context(&failure, second, true), None, None, at);
    let ingestor_fallback =
        make_provider_failure_turn_item(&context(&failure, first, false), None, None, at);
    assert_ne!(first_attempt["id"], retried_attempt["id"]);
    assert_eq!(first_attempt["id"], ingestor_fallback["id"]);
    assert_eq!(first_attempt["ordinal"], 101);
    assert_eq!(
        first_attempt.to_string(),
        json!({
            "id": "turn-item:provider:codex:native-item:terminal-failure%3Aprovider-turn%3Aprovider-failure-id%3Afirst",
            "threadId": "thread:provider-failure-id",
            "runId": "run:provider-failure-id",
            "nodeId": "node:provider-failure-id",
            "providerThreadId": "provider-thread:provider-failure-id",
            "providerTurnId": first,
            "nativeItemRef": null,
            "parentItemId": null,
            "ordinal": 101,
            "status": "failed",
            "title": "Provider error",
            "startedAt": at,
            "completedAt": at,
            "updatedAt": at,
            "type": "error",
            "failure": failure,
        })
        .to_string()
    );
}

#[test]
fn titles_a_retry_item_by_how_the_retries_ended() {
    let failure = make_provider_failure(&ProviderFailureInput {
        class: Some("usage_limit"),
        ..Default::default()
    });
    let retry = json!({ "attempt": 2, "maxAttempts": 5, "retryDelayMs": 1000 });
    let item = |status: &str| {
        make_provider_retry_turn_item(
            &context(&failure, "provider-turn:x", true),
            &retry,
            status,
            "2026-06-22T12:00:00.000Z",
            "2026-06-22T12:01:00.000Z",
        )
    };
    for (status, title, completed) in [
        ("running", "Provider retry", false),
        ("completed", "Provider recovered", true),
        ("failed", "Usage limit reached", true),
        ("interrupted", "Provider retry stopped", true),
        ("cancelled", "Provider retry stopped", true),
    ] {
        let item = item(status);
        assert_eq!(item["title"], title);
        assert_eq!(item["status"], status);
        assert_eq!(
            item["completedAt"],
            if completed {
                json!("2026-06-22T12:01:00.000Z")
            } else {
                Value::Null
            }
        );
        assert_eq!(item["retry"], retry);
    }
}
