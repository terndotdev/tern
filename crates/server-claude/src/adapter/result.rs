//! What a turn's `result` says: how the turn ended and, when it failed, the failure the user sees
//! (`terminalStatusFromResult`, `providerFailureFromResult` and their helpers in
//! `ClaudeAdapterV2.ts`). Results are the SDK's `SDKResultMessage` frames as JSON.

use std::cmp::Ordering;
use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::Value;
use tern_server_provider::failure::{ProviderFailureInput, make_provider_failure};
use tern_server_provider::js::utf16_prefix;
use tern_server_provider::semver;

/// How a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminal {
    Completed,
    Interrupted,
    Failed,
    Cancelled,
}

impl Terminal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

const CONTEXT_WINDOW_FULL_ERROR: &str = "Claude stopped: the prompt exceeds the model's context window. Run /compact or start a new thread.";

fn is_success(result: &Value) -> bool {
    result["subtype"] == "success"
}

fn is_error(result: &Value) -> bool {
    result["is_error"] == true
}

fn api_error_status(result: &Value) -> Option<f64> {
    result["api_error_status"].as_f64()
}

fn terminal_reason(result: &Value) -> Option<&str> {
    result["terminal_reason"].as_str()
}

fn result_text(result: &Value) -> &str {
    result["result"].as_str().unwrap_or_default()
}

/// `terminalResultError`: what a terminal reason means, or `None` when it names no failure.
pub fn terminal_result_error(reason: Option<&str>, failure_hint: Option<&str>) -> Option<String> {
    let text = match reason? {
        "api_error" => {
            return Some(
                failure_hint
                    .unwrap_or("Claude gave up after repeated API errors.")
                    .to_owned(),
            );
        }
        "malformed_tool_use_exhausted" => "Claude gave up after repeated malformed tool calls.",
        "budget_exhausted" => "Claude stopped: the turn's token budget was exhausted.",
        "structured_output_retry_exhausted" => {
            "Claude could not produce the requested structured output."
        }
        "tool_deferred_unavailable" => {
            "Claude could not resume a deferred tool call: the tool is no longer available."
        }
        "turn_setup_failed" => "Claude could not start the turn.",
        // `blocking_limit` also means the context ran out; only rate-limit evidence sets the hint.
        "blocking_limit" => {
            return Some(failure_hint.unwrap_or(CONTEXT_WINDOW_FULL_ERROR).to_owned());
        }
        "rapid_refill_breaker" => {
            "Claude stopped: the context refilled too quickly after compaction."
        }
        "prompt_too_long" => CONTEXT_WINDOW_FULL_ERROR,
        "image_error" => "Claude stopped: an image in the conversation could not be processed.",
        "model_error" => "Claude stopped: the model returned an error.",
        _ => return None,
    };
    Some(text.to_owned())
}

/// `isOverloadedResult`.
fn is_overloaded(result: &Value) -> bool {
    is_success(result) && api_error_status(result) == Some(529.0)
}

/// `terminalStatusFromResult`. The SDK can report an API failure as a `success` with `is_error`
/// set, and an explicit abort reason beats a success envelope.
pub fn terminal_status(result: &Value, failure_hint: Option<&str>) -> Terminal {
    if matches!(
        terminal_reason(result),
        Some("aborted_tools" | "aborted_streaming")
    ) {
        return Terminal::Interrupted;
    }
    if is_success(result) {
        let failed = is_overloaded(result)
            || api_error_status(result) == Some(429.0)
            || terminal_result_error(terminal_reason(result), failure_hint).is_some()
            || (is_error(result) && failure_hint.is_some());
        return if failed {
            Terminal::Failed
        } else {
            Terminal::Completed
        };
    }
    let errors = result["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    if errors.contains("interrupt") {
        Terminal::Interrupted
    } else if errors.contains("cancel") {
        Terminal::Cancelled
    } else {
        Terminal::Failed
    }
}

/// `isClaudeActiveSteeringAbortResult`: a steer cut the native turn short.
pub fn is_steering_abort(result: &Value) -> bool {
    matches!(
        terminal_reason(result),
        Some("aborted_streaming" | "aborted_tools")
    )
}

/// `resultUserFacingError`: the first listed error, without the CLI's own diagnostics.
fn user_facing_error(result: &Value) -> Option<&str> {
    if is_success(result) && !is_error(result) {
        return None;
    }
    result["errors"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find(|error| !error.starts_with("[ede_diagnostic]"))
}

/// The reset a gateway's cooldown text names, counted from `completed_at_ms`
/// (`gatewayCooldownResetAt`).
fn gateway_cooldown_reset_at(
    cooldown: Option<Captures<'_>>,
    completed_at_ms: i64,
) -> Option<String> {
    let cooldown = cooldown?;
    let part = |index: usize| {
        cooldown
            .get(index)
            .and_then(|value| value.as_str().parse::<i64>().ok())
            .unwrap_or(0)
    };
    let seconds = part(1) * 3_600 + part(2) * 60 + part(3);
    let reset_ms = completed_at_ms + seconds * 1_000;
    (seconds > 0 && (reset_ms as f64) < 8.64e15).then(|| tern_server_wire::time::iso(reset_ms))
}

#[expect(
    clippy::expect_used,
    reason = "the fixed short regex uses supported syntax"
)]
static GATEWAY_503: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^API Error: 503 \[[^\]\r\n]+\] \[429\]: \{"type":"error","error":\{"type":"rate_limit_error",[^\r\n]*\} \(reset after (?:(\d+)h ?)?(?:(\d+)m ?)?(?:(\d+)s)?\)"#)
        .expect("the pattern builds")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed short regex uses supported syntax"
)]
static CLI_PROXY_COOLDOWN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^API Error: Request rejected \(429\) · All credentials for model [^\s()]+ are cooling down(?: via provider [^\s()]+)? \(reset after (?:(\d+)h ?)?(?:(\d+)m ?)?(?:(\d+)s)?\)")
        .expect("the pattern builds")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed short regex uses supported syntax"
)]
static CLI_PROXY_COOLDOWN_WITH_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^API Error: Request rejected \(429\) · All credentials for model [^\s()]+ are cooling down(?: via provider [^\s()]+)? \(last error: [\s\S]*\) \(reset after (?:(\d+)h ?)?(?:(\d+)m ?)?(?:(\d+)s)?\)$")
        .expect("the pattern builds")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed short regex uses supported syntax"
)]
static RESET_AFTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\(reset after (?:(\d+)h ?)?(?:(\d+)m ?)?(?:(\d+)s)?\)")
        .expect("the pattern builds")
});

/// A number as JavaScript prints it in a code (`api_error_${status}`).
fn status_code(status: f64) -> String {
    if status.fract() == 0.0 {
        format!("{}", status as i64)
    } else {
        format!("{status}")
    }
}

/// `providerFailureFromResult`: the failure a result reports, or `None` for one that did not
/// fail. `received_at_ms` is when the result arrived, which a gateway's relative reset counts
/// from.
pub fn provider_failure(
    result: &Value,
    received_at_ms: i64,
    failure_hint: Option<&str>,
    usage_limited: bool,
) -> Option<Value> {
    let text = result_text(result);
    let gateway_reset = (failure_hint.is_none()
        && is_success(result)
        && is_error(result)
        && terminal_reason(result) == Some("api_error")
        && api_error_status(result) == Some(503.0))
    .then(|| gateway_cooldown_reset_at(GATEWAY_503.captures(text), received_at_ms))
    .flatten();
    if let Some(reset_at) = gateway_reset {
        return Some(make_provider_failure(&ProviderFailureInput {
            class: Some("usage_limit"),
            message: Some("Claude API rate limit reached. Try again later."),
            code: Some("api_error_429"),
            retryable: Some(true),
            reset_at: Some(&reset_at),
            ..ProviderFailureInput::default()
        }));
    }
    let class = if (is_success(result) && api_error_status(result) == Some(429.0)) || usage_limited
    {
        "usage_limit"
    } else {
        "provider_error"
    };
    let listed = user_facing_error(result);
    let api_error_message = (is_success(result)
        && terminal_reason(result) == Some("api_error")
        && text.trim().starts_with("API Error:"))
    .then(|| {
        let failure = make_provider_failure(&ProviderFailureInput {
            message: Some(text),
            ..ProviderFailureInput::default()
        });
        utf16_prefix(failure["message"].as_str().unwrap_or_default(), 500).to_owned()
    });
    let structured = if is_overloaded(result) {
        Some("Claude API is overloaded (529). Try again shortly.".to_owned())
    } else if is_success(result) && api_error_status(result) == Some(429.0) {
        Some("Claude API rate limit reached. Try again later.".to_owned())
    } else {
        terminal_result_error(
            terminal_reason(result),
            failure_hint.or(api_error_message.as_deref()),
        )
    };
    if !is_success(result) {
        let joined;
        let message = match (listed, &structured) {
            (Some(listed), _) => listed,
            (None, Some(structured)) => structured.as_str(),
            (None, None) => {
                joined = result["errors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                joined.as_str()
            }
        };
        return Some(make_provider_failure(&ProviderFailureInput {
            message: Some(message),
            code: result["subtype"].as_str(),
            class: Some(class),
            ..ProviderFailureInput::default()
        }));
    }
    if !is_error(result) && structured.is_none() {
        return None;
    }
    let status = api_error_status(result);
    // API-key sessions get no `rate_limit_info`, so a gateway's 429 carries its reset only as
    // text.
    let reset_at = (status == Some(429.0) && text.starts_with("API Error:"))
        .then(|| {
            let captures = if text
                .starts_with("API Error: Request rejected (429) · All credentials for model ")
            {
                CLI_PROXY_COOLDOWN
                    .captures(text)
                    .or_else(|| CLI_PROXY_COOLDOWN_WITH_ERROR.captures(text))
            } else {
                RESET_AFTER.captures(text)
            };
            gateway_cooldown_reset_at(captures, received_at_ms)
        })
        .flatten();
    let message = listed
        .map(str::to_owned)
        .or(structured)
        .or_else(|| failure_hint.map(str::to_owned))
        .unwrap_or_else(|| text.to_owned());
    let code = match status {
        None => terminal_reason(result)
            .unwrap_or("sdk_result_error")
            .to_owned(),
        Some(status) => format!("api_error_{}", status_code(status)),
    };
    Some(make_provider_failure(&ProviderFailureInput {
        message: Some(&message),
        code: Some(&code),
        class: Some(class),
        retryable: matches!(status, Some(429.0 | 529.0)).then_some(true),
        reset_at: reset_at.as_deref(),
        ..ProviderFailureInput::default()
    }))
}

/// `providerFailureFromApiRetry`: an API error Claude Code is retrying.
pub fn api_retry_failure(message: &Value) -> Value {
    let error = message["error"].as_str().unwrap_or_default();
    let status = message["error_status"].as_f64();
    let text = format!("Claude API {}.", error.replace('_', " "));
    let code = match status {
        None => error.to_owned(),
        Some(status) => format!("api_error_{}", status.trunc() as i64),
    };
    let class = match status {
        Some(429.0) => "usage_limit",
        None => "transport_error",
        Some(_) => "provider_error",
    };
    make_provider_failure(&ProviderFailureInput {
        message: Some(&text),
        code: Some(&code),
        class: Some(class),
        retryable: Some(true),
        ..ProviderFailureInput::default()
    })
}

/// From this Claude Code version on, a resumed session restores its model ledger; earlier ones
/// restart it at zero for each process.
const RESUME_RESTORES_MODEL_LEDGER_VERSION: &str = "2.1.280";

/// `claudeResumeRestoresModelLedger`.
pub fn resume_restores_model_ledger(version: Option<&str>) -> bool {
    version.is_some_and(|version| {
        semver::compare(version, RESUME_RESTORES_MODEL_LEDGER_VERSION) != Ordering::Less
    })
}

#[expect(
    clippy::expect_used,
    reason = "the fixed short regex uses supported syntax"
)]
static UNSUPPORTED_VERSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^API Error: 400 Claude Code (\d+\.\d+\.\d+) does not support this model; version (\d+\.\d+\.\d+) or newer is required\.")
        .expect("the pattern builds")
});

/// `claudeRewrittenVersion`: the version a gateway sent in place of the session's own, when the
/// session itself meets the model's requirement.
pub fn rewritten_version(result: &Value, session_version: Option<&str>) -> Option<String> {
    if !is_success(result) || terminal_reason(result) != Some("api_error") {
        return None;
    }
    let captures = UNSUPPORTED_VERSION.captures(result_text(result).trim())?;
    let (reported, required) = (captures.get(1)?.as_str(), captures.get(2)?.as_str());
    let session = session_version?;
    (semver::compare(reported, session) == Ordering::Less
        && semver::compare(session, required) != Ordering::Less)
        .then(|| reported.to_owned())
}

/// `claudeUsageLimitResetAt`: an epoch-seconds reset as an ISO time.
pub fn usage_limit_reset_at(resets_at: &Value) -> Option<String> {
    let reset_ms = resets_at.as_f64()? * 1_000.0;
    (reset_ms.is_finite() && reset_ms > 0.0 && reset_ms < 8.64e15)
        .then(|| tern_server_wire::time::iso(reset_ms.trunc() as i64))
}

/// `claudeEchoedPromptUuids`: the prompts a frame says it answers.
pub fn echoed_prompt_uuids(message: &Value) -> Vec<String> {
    if let Some(uuids) = message["user_message_uuids"].as_array() {
        return uuids
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
    }
    message["user_message_uuid"]
        .as_str()
        .map(|uuid| vec![uuid.to_owned()])
        .unwrap_or_default()
}

/// `isClaudeTaskNotificationOriginResult`.
pub fn is_task_notification_result(message: &Value) -> bool {
    message["type"] == "result" && message["origin"]["kind"] == "task-notification"
}

/// `isClaudeEmptyTaskNotificationSuccess`: a session task's lifecycle result, which can precede a
/// wake's real turn and ends no turn.
pub fn is_empty_task_notification_success(message: &Value) -> bool {
    is_task_notification_result(message)
        && is_success(message)
        && !is_error(message)
        && message["num_turns"] == 0
        && result_text(message).is_empty()
        && terminal_status(message, None) == Terminal::Completed
}

/// `textFromClaudeContent`: a message's text blocks joined.
pub fn text_from_content(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect()
}

/// `normalizeClaudeResultText`.
pub fn normalize_result_text(text: &str) -> String {
    tern_server_provider::js::collapse_space(text)
        .trim()
        .to_owned()
}

/// `joinFallbackText`.
pub fn join_fallback_text(earlier: &str, current: &str) -> String {
    match (earlier.is_empty(), current.is_empty()) {
        (true, _) => current.to_owned(),
        (false, true) => earlier.to_owned(),
        (false, false) => format!("{earlier}\n\n{current}"),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_result_ends_its_turn_as_the_sdk_reports_it() {
        let status = |result: Value| terminal_status(&result, None);
        assert_eq!(
            status(json!({ "subtype": "success", "is_error": false, "result": "Done" })),
            Terminal::Completed
        );
        assert_eq!(
            status(
                json!({ "subtype": "success", "is_error": false, "terminal_reason": "aborted_streaming" })
            ),
            Terminal::Interrupted
        );
        assert_eq!(
            status(json!({ "subtype": "success", "is_error": true, "api_error_status": 529 })),
            Terminal::Failed
        );
        assert_eq!(
            status(
                json!({ "subtype": "success", "is_error": false, "terminal_reason": "prompt_too_long" })
            ),
            Terminal::Failed
        );
        // An error without a hint stays a reply the SDK flagged.
        assert_eq!(
            status(json!({ "subtype": "success", "is_error": true, "result": "x" })),
            Terminal::Completed
        );
        assert_eq!(
            terminal_status(
                &json!({ "subtype": "success", "is_error": true }),
                Some("Signed out")
            ),
            Terminal::Failed
        );
        assert_eq!(
            status(
                json!({ "subtype": "error_during_execution", "errors": ["Request was interrupted"] })
            ),
            Terminal::Interrupted
        );
        assert_eq!(
            status(json!({ "subtype": "error_max_turns", "errors": [] })),
            Terminal::Failed
        );
    }

    #[test]
    fn a_failed_result_names_what_went_wrong() {
        let overloaded = provider_failure(
            &json!({ "subtype": "success", "is_error": true, "api_error_status": 529, "result": "API Error: 529" }),
            0,
            None,
            false,
        )
        .unwrap();
        assert_eq!(
            overloaded["message"],
            "Claude API is overloaded (529). Try again shortly."
        );
        assert_eq!(overloaded["code"], "api_error_529");
        assert_eq!(overloaded["retryable"], true);
        assert_eq!(overloaded["class"], "provider_error");

        let listed = provider_failure(
            &json!({ "subtype": "error_during_execution", "errors": ["[ede_diagnostic] x", "Tool failed"] }),
            0,
            None,
            false,
        )
        .unwrap();
        assert_eq!(listed["message"], "Tool failed");
        assert_eq!(listed["code"], "error_during_execution");

        assert!(
            provider_failure(
                &json!({ "subtype": "success", "is_error": false, "result": "ok" }),
                0,
                None,
                false
            )
            .is_none()
        );

        // A gateway's cooldown counts from when the result arrived.
        let cooling = provider_failure(
            &json!({
                "subtype": "success", "is_error": true, "api_error_status": 429,
                "result": "API Error: Request rejected (429) · All credentials for model opus are cooling down (reset after 1h2m3s)",
            }),
            1_700_000_000_000,
            None,
            false,
        )
        .unwrap();
        assert_eq!(cooling["class"], "usage_limit");
        assert_eq!(
            cooling["resetAt"],
            tern_server_wire::time::iso(1_700_000_000_000 + 3_723_000)
        );
    }

    #[test]
    fn a_gateway_that_rewrote_the_version_is_told_apart_from_an_old_cli() {
        let result = json!({
            "subtype": "success", "terminal_reason": "api_error",
            "result": "API Error: 400 Claude Code 2.1.100 does not support this model; version 2.1.200 or newer is required.",
        });
        assert_eq!(
            rewritten_version(&result, Some("2.1.300")).as_deref(),
            Some("2.1.100")
        );
        assert_eq!(rewritten_version(&result, Some("2.1.150")), None);
        assert!(resume_restores_model_ledger(Some("2.1.280")));
        assert!(!resume_restores_model_ledger(Some("2.1.111")));
        assert!(!resume_restores_model_ledger(None));
    }

    #[test]
    fn a_task_notifications_empty_success_ends_no_turn() {
        let empty = json!({
            "type": "result", "subtype": "success", "is_error": false, "num_turns": 0, "result": "",
            "origin": { "kind": "task-notification" },
        });
        assert!(is_empty_task_notification_success(&empty));
        let mut real = empty.clone();
        real["num_turns"] = json!(1);
        assert!(!is_empty_task_notification_success(&real));
        assert_eq!(
            echoed_prompt_uuids(&json!({ "user_message_uuid": "u1" })),
            ["u1"]
        );
        assert_eq!(join_fallback_text("a", "b"), "a\n\nb");
        assert_eq!(normalize_result_text("  a \n b "), "a b");
    }
}
