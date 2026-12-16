//! How a turn's provider failure reads, ported from
//! `packages/provider-core/src/server/failure.ts`: the `OrchestrationV2ProviderFailure` an
//! adapter reports, with its text redacted and bounded, and the `error` turn items that carry it.
//!
//! - this module: `makeProviderFailure` and the failure and retry turn items.
//! - `cause`: the curated text a cause chain allows.
//! - `redact`: credentials and URL secrets out of the text.
//! - `iso_date`: a usage limit's reset time.
//!
//! A cause is the JSON of the error an Effect failed with (`Cause.squash`), as its schema encodes
//! it: `{_tag, message?, code?, cause?, ...}`.

mod cause;
mod iso_date;
mod redact;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};
use tern_server_wire::{MISSING_TURN_FAILURE_MESSAGE, unknown_turn_failure};

/// `DateTime.make(text)` and `DateTime.formatIso`, for other dates upstream reads as it reads a
/// reset time.
pub use iso_date::{date_millis, iso_string};

/// Credentials and URL secrets out of a provider's text, as a failure's message is, for logs
/// that keep a provider's own output (`redactProviderFailureText`).
pub fn redact_text(value: &str) -> String {
    redact::redact_provider_failure_text(value)
}

pub use cause::{
    CONTEXT_HANDOFF_BACKGROUND_WORK_MESSAGE, CONTEXT_HANDOFF_BUDGET_MESSAGE,
    provider_process_exit_guidance,
};

use crate::ids;
use crate::js::{SPACE_CLASS, utf16_len};

/// `MAX_PROVIDER_FAILURE_MESSAGE_LENGTH`.
pub const MAX_PROVIDER_FAILURE_MESSAGE_LENGTH: usize = 4_096;
const MAX_PROVIDER_FAILURE_CODE_LENGTH: usize = 128;
const DEFAULT_PROVIDER_FAILURE_MESSAGE: &str = "Provider turn failed.";
/// `PROVIDER_RETRY_BUDGET_MS`: the longest a turn may stay in provider retries before the
/// adapter stops it as failed.
pub const PROVIDER_RETRY_BUDGET_MS: u64 = 10 * 60 * 1000;

// Gateways answer an oversized body with a 413 page; resending the same history fails
// identically.
#[expect(
    clippy::expect_used,
    reason = "the fixed 413 expression uses a checked-in whitespace class, literal alternatives and an ASCII word boundary"
)]
static REQUEST_TOO_LARGE_STATUS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)^[{SPACE_CLASS}]*(?:(?:API Error|Error|HTTP|status)(?:[{SPACE_CLASS}]*:)?[{SPACE_CLASS}]*)?413(?-u:\b)"
    ))
    .expect("the pattern compiles")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed expression uses literal error phrases and ASCII word boundaries"
)]
static REQUEST_TOO_LARGE_REASON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)(?:Request Entity|Payload|Content) Too Large(?-u:\b)")
        .expect("the pattern compiles")
});
const REQUEST_TOO_LARGE_MESSAGE: &str = "This thread's request is too large for the provider (HTTP 413), so retrying fails the same way. Start a fresh session with /clear, or continue in a new thread.";

// `GoogleAccountVerificationUrl`: `^https://accounts\.google\.com/(?:v3/)?signin/continue\?[^\s\p{Cc}\\#]+$`.
#[expect(
    clippy::expect_used,
    reason = "the fixed Google URL expression uses escaped URL punctuation and excludes the checked-in whitespace class and control characters"
)]
static GOOGLE_ACCOUNT_VERIFICATION_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^https://accounts\.google\.com/(?:v3/)?signin/continue\?[^{SPACE_CLASS}\p{{Cc}}\\#]+$"
    ))
    .expect("the pattern compiles")
});

/// `knownProviderFailureMessage`: the curated message of a domain error in a failure's cause
/// chain, if any. Callers that pass their own `message` to [`make_provider_failure`] check it
/// first, so a known reason is not hidden behind a wrapper's text.
pub fn known_provider_failure_message(cause: Option<&Value>) -> Option<String> {
    cause::curated_cause_messages(cause).known
}

/// The input of [`make_provider_failure`]. `None` is a key left out or `null`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProviderFailureInput<'a> {
    pub cause: Option<&'a Value>,
    pub message: Option<&'a str>,
    pub code: Option<&'a str>,
    /// `OrchestrationV2ProviderFailureClass`; `None` is `"unknown"`.
    pub class: Option<&'a str>,
    pub retryable: Option<bool>,
    pub reset_at: Option<&'a str>,
    pub verification_url: Option<&'a Value>,
}

/// `decodeVerificationUrl`: a Google account verification URL, trimmed, or none.
fn verification_url(value: Option<&Value>) -> Option<String> {
    let url = crate::js::js_trim(value?.as_str()?);
    (!url.is_empty() && utf16_len(url) <= 4_096 && GOOGLE_ACCOUNT_VERIFICATION_URL.is_match(url))
        .then(|| url.to_owned())
}

/// `makeProviderFailure`: `{class, message, code, retryable, resetAt?, verificationUrl?}`.
///
/// The message is the caller's (or, for an oversized request, the 413 guidance), else the
/// curated text of the cause chain, else `"Provider turn failed."`; an unknown cause never lends
/// its own text. Message and code are redacted and bounded.
pub fn make_provider_failure(input: &ProviderFailureInput<'_>) -> Value {
    let curated = cause::curated_cause_messages(input.cause);
    let request_too_large = input.message.is_some_and(|message| {
        REQUEST_TOO_LARGE_STATUS.is_match(message) || REQUEST_TOO_LARGE_REASON.is_match(message)
    });
    let raw_message = if request_too_large {
        REQUEST_TOO_LARGE_MESSAGE.to_owned()
    } else {
        input
            .message
            .map(str::to_owned)
            .or(curated.known)
            .or(curated.category)
            .unwrap_or_else(|| DEFAULT_PROVIDER_FAILURE_MESSAGE.to_owned())
    };
    let message = redact::bounded_text(&raw_message, MAX_PROVIDER_FAILURE_MESSAGE_LENGTH);
    let code = input
        .code
        .or_else(|| cause::string_field(input.cause, "code"))
        .map(|code| redact::bounded_text(code, MAX_PROVIDER_FAILURE_CODE_LENGTH))
        .filter(|code| !code.is_empty());

    let mut failure = Map::new();
    failure.insert("class".to_owned(), input.class.unwrap_or("unknown").into());
    failure.insert(
        "message".to_owned(),
        if message.is_empty() {
            DEFAULT_PROVIDER_FAILURE_MESSAGE.to_owned()
        } else {
            message
        }
        .into(),
    );
    failure.insert("code".to_owned(), code.map_or(Value::Null, Value::String));
    failure.insert(
        "retryable".to_owned(),
        if request_too_large {
            Value::Bool(false)
        } else {
            input.retryable.map_or(Value::Null, Value::Bool)
        },
    );
    if input.class == Some("usage_limit")
        && let Some(reset_at) = input.reset_at.and_then(iso_date::format_reset_at)
    {
        failure.insert("resetAt".to_owned(), reset_at.into());
    }
    if let Some(url) = verification_url(input.verification_url) {
        failure.insert("verificationUrl".to_owned(), url.into());
    }
    Value::Object(failure)
}

/// Give a failed turn the standard failure shape even when its adapter omitted the details.
pub fn terminal_failure(failure: &Value) -> Cow<'_, Value> {
    let Some(fields) = failure.as_object() else {
        return Cow::Owned(unknown_turn_failure());
    };
    let class = failure["class"].as_str().filter(|class| {
        matches!(
            *class,
            "usage_limit"
                | "provider_error"
                | "transport_error"
                | "permission_error"
                | "validation_error"
                | "unknown"
        )
    });
    let message = failure["message"]
        .as_str()
        .filter(|message| !crate::js::js_trim(message).is_empty());
    let code = failure.get("code");
    let retryable = failure.get("retryable");
    if class.is_some()
        && message.is_some()
        && code.is_some_and(|code| code.is_null() || code.is_string())
        && retryable.is_some_and(|retry| retry.is_null() || retry.is_boolean())
        && fields.keys().all(|key| {
            matches!(
                key.as_str(),
                "class" | "message" | "code" | "retryable" | "resetAt" | "verificationUrl"
            )
        })
    {
        return Cow::Borrowed(failure);
    }
    // With no message, only keep the known class and typed retry/limit data. An arbitrary code,
    // URL or other provider field is not a substitute for a diagnostic.
    Cow::Owned(make_provider_failure(&ProviderFailureInput {
        class,
        message: message.or(Some(MISSING_TURN_FAILURE_MESSAGE)),
        code: message.and_then(|_| code.and_then(Value::as_str)),
        retryable: retryable.and_then(Value::as_bool),
        reset_at: failure["resetAt"].as_str(),
        ..ProviderFailureInput::default()
    }))
}

/// The fields of a turn's failure row both item makers share.
#[derive(Debug, Clone, Copy)]
pub struct ProviderFailureItemContext<'a> {
    /// Defaults to the turn's single failure row.
    pub id: Option<&'a str>,
    pub driver: &'a str,
    pub thread_id: &'a str,
    pub run_id: Option<&'a str>,
    pub node_id: Option<&'a str>,
    pub provider_thread_id: &'a str,
    pub provider_turn_id: &'a str,
    pub item_ordinal: i64,
    /// What [`make_provider_failure`] made.
    pub failure: &'a Value,
}

impl ProviderFailureItemContext<'_> {
    /// The id, run and native fields every failure row starts with, up to `ordinal`.
    fn head(&self) -> Map<String, Value> {
        let id = self.id.map_or_else(
            || {
                ids::provider_item(
                    self.driver,
                    &format!("terminal-failure:{}", self.provider_turn_id),
                )
            },
            str::to_owned,
        );
        let optional = |value: Option<&str>| value.map_or(Value::Null, Value::from);
        let mut item = Map::new();
        item.insert("id".to_owned(), id.into());
        item.insert("threadId".to_owned(), self.thread_id.into());
        item.insert("runId".to_owned(), optional(self.run_id));
        item.insert("nodeId".to_owned(), optional(self.node_id));
        item.insert(
            "providerThreadId".to_owned(),
            self.provider_thread_id.into(),
        );
        item.insert("providerTurnId".to_owned(), self.provider_turn_id.into());
        item.insert("nativeItemRef".to_owned(), Value::Null);
        item.insert("parentItemId".to_owned(), Value::Null);
        item.insert("ordinal".to_owned(), self.item_ordinal.into());
        item
    }

    fn failure_title(&self) -> &'static str {
        if self.failure["class"] == "usage_limit" {
            "Usage limit reached"
        } else {
            "Provider error"
        }
    }
}

/// `makeProviderFailureTurnItem`: the turn's `error` item, failed at `occurred_at`. Times are
/// ISO texts, as the item's schema encodes them.
pub fn make_provider_failure_turn_item(
    context: &ProviderFailureItemContext<'_>,
    retry: Option<&Value>,
    retry_started_at: Option<&str>,
    occurred_at: &str,
) -> Value {
    let mut item = context.head();
    item.insert("status".to_owned(), "failed".into());
    item.insert("title".to_owned(), context.failure_title().into());
    item.insert(
        "startedAt".to_owned(),
        retry_started_at.unwrap_or(occurred_at).into(),
    );
    item.insert("completedAt".to_owned(), occurred_at.into());
    item.insert("updatedAt".to_owned(), occurred_at.into());
    item.insert("type".to_owned(), "error".into());
    item.insert("failure".to_owned(), context.failure.clone());
    if let Some(retry) = retry {
        item.insert("retry".to_owned(), retry.clone());
    }
    Value::Object(item)
}

/// `makeProviderRetryTurnItem`: the turn's `error` item while the provider retries, and once it
/// recovers, fails or stops. `status` is `"running"`, `"completed"`, `"failed"`,
/// `"interrupted"` or `"cancelled"`; times are ISO texts.
pub fn make_provider_retry_turn_item(
    context: &ProviderFailureItemContext<'_>,
    retry: &Value,
    status: &str,
    started_at: &str,
    updated_at: &str,
) -> Value {
    let completed = status != "running";
    let title = match status {
        "completed" => "Provider recovered",
        "failed" => context.failure_title(),
        "interrupted" | "cancelled" => "Provider retry stopped",
        _ => "Provider retry",
    };
    let mut item = context.head();
    item.insert("status".to_owned(), status.into());
    item.insert("title".to_owned(), title.into());
    item.insert("startedAt".to_owned(), started_at.into());
    item.insert(
        "completedAt".to_owned(),
        if completed {
            updated_at.into()
        } else {
            Value::Null
        },
    );
    item.insert("updatedAt".to_owned(), updated_at.into());
    item.insert("type".to_owned(), "error".into());
    item.insert("failure".to_owned(), context.failure.clone());
    item.insert("retry".to_owned(), retry.clone());
    Value::Object(item)
}
