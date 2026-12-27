//! The curated text a failure's cause chain allows (`curatedCauseMessages`): the message of a
//! domain error the server raised itself, and the generic message of the innermost provider wrapper.
//! Arbitrary provider or defect text never comes through.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::error::PREVIOUS_TURN_ACTIVE;
use crate::js::safe_integer;

/// `ContextHandoffBudgetError`'s message.
pub const CONTEXT_HANDOFF_BUDGET_MESSAGE: &str = "The request leaves too little context for a provider handoff. Shorten the request or use a larger-context model; the current request has not been truncated.";
/// `ContextHandoffBackgroundWorkError`'s message.
pub const CONTEXT_HANDOFF_BACKGROUND_WORK_MESSAGE: &str = "The target provider still has background work running. Wait for it to finish or stop it before retrying the handoff.";

/// `PROVIDER_FAILURE_CATEGORIES`: `(summary, guidance)` for each provider wrapper.
fn category_of(tag: &str) -> Option<(&'static str, &'static str)> {
    match tag {
        "ProviderAdapterTurnStartError" => Some((
            "The provider could not start this turn",
            "Retry the turn; if it keeps failing, check the provider setup and server logs.",
        )),
        "ProviderAdapterEventStreamError" => Some((
            "The provider event stream closed unexpectedly",
            "Retry the turn; if it keeps failing, check the provider and server logs.",
        )),
        "ProviderAdapterOpenSessionError" => Some((
            "The provider session could not be opened",
            "Check that the provider is installed and signed in, then retry the turn.",
        )),
        "ProviderAdapterResumeThreadError" => Some((
            "The provider conversation could not be resumed",
            "Retry the turn; if it keeps failing, check the provider and server logs.",
        )),
        _ => None,
    }
}

/// `PROVIDER_FAILURE_REASONS`.
fn reason_of(reason: &str) -> Option<&'static str> {
    match reason {
        PREVIOUS_TURN_ACTIVE => Some("the previous turn is still running"),
        "attachment_unreadable" => Some("an attachment could not be read"),
        _ => None,
    }
}

// macOS privacy protection (TCC) refuses a CLI the project folder with EPERM.
#[expect(
    clippy::expect_used,
    reason = "the fixed expression uses literal alternatives and ASCII word boundaries"
)]
static PERMISSION_DENIED_OUTPUT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)EPERM(?-u:\b)|Operation not permitted").expect("the pattern compiles")
});
// codex_protocol::protocol::validate_thread_goal_objective
#[expect(
    clippy::expect_used,
    reason = "the fixed expression uses anchored literal alternatives and a bounded ASCII digit class"
)]
static CODEX_GOAL_VALIDATION_MESSAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^goal objective must (?:not be empty|be at most [0-9]{1,6} characters)$")
        .expect("the pattern compiles")
});
// OpenCode's /goal command rejecting an objective longer than it accepts.
#[expect(
    clippy::expect_used,
    reason = "the fixed expression uses anchored literals, escaped parentheses and bounded ASCII digit classes"
)]
static OPENCODE_GOAL_LENGTH_REJECTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^A goal objective is limited to [0-9]{1,6} characters \(got [0-9]{1,9}\)\.$")
        .expect("the pattern compiles")
});
// codex_config::ConstraintError::InvalidValue for a managed requirements.toml or cloud policy.
#[expect(
    clippy::expect_used,
    reason = "the fixed expression captures two literal keys and an ASCII letter class with a bounded repeat"
)]
static CODEX_ACCESS_REQUIREMENT_REJECTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"invalid value for `(approval_policy|sandbox_mode)`: `([A-Za-z]{1,32})` is not in the allowed set ",
    )
    .expect("the pattern compiles")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed expression anchors the literal SIG and a bounded ASCII alphanumeric class"
)]
static SIGNAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^SIG[A-Z0-9]{1,16}$").expect("the pattern compiles"));

/// `providerProcessExitGuidance`: what to do after a provider CLI exits on its own. Only
/// recognises the output; the output itself stays out of the message.
pub fn provider_process_exit_guidance(output: Option<&Value>) -> &'static str {
    if output
        .and_then(Value::as_str)
        .is_some_and(|output| PERMISSION_DENIED_OUTPUT.is_match(output))
    {
        "It was denied access to a file or folder (EPERM). On macOS, allow tern under System Settings > Privacy & Security > Files and Folders, or move the project out of Desktop, Documents, or Downloads, then retry the turn."
    } else {
        "Check the server logs for the provider's output, then retry the turn."
    }
}

/// `processExitStatus`: only the structured status, since stderr and the spawner's cause can
/// carry provider output.
fn process_exit_status(exited: &Value) -> String {
    if let Some(signal) = exited["signal"].as_str()
        && SIGNAL.is_match(signal)
    {
        return format!(" after signal {signal}");
    }
    exited
        .get("code")
        .and_then(safe_integer)
        .map(|code| format!(" with code {code}"))
        .unwrap_or_default()
}

/// `stringField`.
pub(super) fn string_field<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a str> {
    value?.as_object()?.get(key)?.as_str()
}

/// What [`curated_cause_messages`] found.
pub(super) struct Curated {
    pub known: Option<String>,
    pub category: Option<String>,
}

/// `curatedCauseMessages`: walks the chain through `cause`, at most 16 errors deep.
///
/// Upstream also unwraps an Effect `Cause` (`Cause.squash`) and stops at a cycle or a throwing
/// accessor; a JSON cause holds none of these, so callers pass the squashed error.
pub(super) fn curated_cause_messages(cause: Option<&Value>) -> Curated {
    let mut category: Option<(&str, &str)> = None;
    let mut reason: Option<&str> = None;
    let category_message = |category: Option<(&str, &str)>, reason: Option<&str>| {
        category.map(|(summary, guidance)| match reason {
            Some(reason) => format!("{summary}: {reason}. {guidance}"),
            None => format!("{summary}. {guidance}"),
        })
    };
    let mut cause = cause;
    for _ in 0..16 {
        let Some(current) = cause.filter(|cause| !cause.is_null()) else {
            break;
        };
        // `typeof cause !== "object"` stops the walk; an array, an object without these keys,
        // ends it too, having no `cause`.
        let Some(object) = current.as_object() else {
            break;
        };
        let tag = object.get("_tag").and_then(Value::as_str);
        let known = |known: Option<String>| Curated {
            known,
            category: category_message(category, reason),
        };
        match tag {
            Some("ContextHandoffBudgetError") => {
                return known(Some(CONTEXT_HANDOFF_BUDGET_MESSAGE.to_owned()));
            }
            Some("ContextHandoffBackgroundWorkError") => {
                return known(Some(CONTEXT_HANDOFF_BACKGROUND_WORK_MESSAGE.to_owned()));
            }
            Some(
                "AcpModelSelectionError"
                | "ClaudeBackgroundWorkBlocksQueryReplacementError"
                | "ClaudeAppendSystemPromptFileError"
                | "ClaudeAppendSystemPromptMissingValueError"
                | "ClaudeSettingsLaunchArgError"
                | "ClaudeMcpRegistrationTimeoutError"
                | "ClaudeCodeRootRefusalError"
                | "ClaudeCodeStartupExitError"
                | "ClaudeConversationNotFoundError"
                | "CursorModelUnavailableError"
                | "CodexGoalObjectiveTooLongError"
                | "CodexAppServerUnresponsiveError"
                | "CodexAppServerRetiredError"
                | "ProviderSetupError"
                | "ProviderAdapterThreadInUseError"
                | "ProviderCompactionUnsupportedError",
            ) => {
                return known(string_field(Some(current), "message").map(str::to_owned));
            }
            Some("CodexAppServerRequestError") => {
                // Only Codex's fixed-shape goal validation and managed-requirements text is
                // actionable and safe to show; other request error text stays hidden.
                let rejection = string_field(Some(current), "message");
                if object.get("method").and_then(Value::as_str) == Some("thread/goal/set")
                    && let Some(rejection) = rejection
                    && CODEX_GOAL_VALIDATION_MESSAGE.is_match(rejection)
                {
                    return known(Some(format!("Codex rejected the goal: {rejection}.")));
                }
                if let Some(access) = rejection
                    .and_then(|rejection| CODEX_ACCESS_REQUIREMENT_REJECTION.captures(rejection))
                {
                    return known(Some(format!(
                        "Codex's managed requirements do not allow `{}` `{}`, which this thread's access mode uses. Switch the thread to an access mode the policy allows.",
                        &access[1], &access[2]
                    )));
                }
            }
            Some("CommandExecutionError") => {
                // Only OpenCode's fixed-shape goal text is shown; other command output stays
                // hidden.
                let rejection = string_field(Some(current), "message");
                if object.get("command").and_then(Value::as_str) == Some("goal")
                    && let Some(rejection) = rejection
                {
                    if OPENCODE_GOAL_LENGTH_REJECTION.is_match(rejection) {
                        return known(Some(format!(
                            "OpenCode rejected the goal: {rejection} Shorten it and send /goal again."
                        )));
                    }
                    if rejection == "No paused goal to resume." {
                        return known(Some("OpenCode has no paused goal to resume.".to_owned()));
                    }
                }
            }
            Some("AcpProcessExitedError" | "CodexAppServerProcessExitedError") => {
                let exit = format!("provider process exited{}", process_exit_status(current));
                let stage = match category {
                    None => format!("The {exit}"),
                    Some((summary, _)) => format!("{summary}: the {exit}"),
                };
                let guidance = provider_process_exit_guidance(object.get("stderr"));
                return known(Some(format!("{stage}. {guidance}")));
            }
            // ACP reserves -32000 for auth_required; the agent's own text is not shown.
            Some("AcpRequestError") => {
                if object.get("code").and_then(Value::as_f64) == Some(-32000.0) {
                    return known(Some(
                        "The provider needs you to sign in. Sign in from its provider settings or with its own CLI or app, then retry the turn.".to_owned(),
                    ));
                }
            }
            Some("ContextHandoffDeliveryUncertainError") => {
                return known(Some(
                    "tern could not confirm whether conversation history reached the provider. Retry the turn to recover the session.".to_owned(),
                ));
            }
            Some("ProviderAdapterProtocolError") => {
                if category.is_some()
                    && reason.is_none()
                    && let Some(typed) = object
                        .get("reason")
                        .and_then(Value::as_str)
                        .and_then(reason_of)
                {
                    reason = Some(typed);
                }
            }
            _ => {}
        }
        if let Some(found) = tag.and_then(category_of) {
            category = Some(found);
            reason = None;
        }
        cause = object.get("cause");
    }
    Curated {
        known: None,
        category: category_message(category, reason),
    }
}
