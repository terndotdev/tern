//! Why a Codex turn failed, ported from the failure classification of upstream's
//! `CodexAdapterV2.ts`: the class of the app-server's error, which tells a usage limit from other
//! provider errors, and when that limit resets.
//!
//! - this module: the class of an error, and the failure a turn reports for it.
//! - `managed`: the ChatGPT sharing service's own errors (`CodexManagedErrors.ts`).
//! - `reset`: a usage limit's reset time (`codexUsageLimits.ts`).

mod managed;
mod reset;
#[cfg(test)]
mod tests;

use serde_json::{Map, Value, json};
use tern_server_bridge::codec::RpcError;
use tern_server_provider::failure::{
    ProviderFailureInput, make_provider_failure, terminal_failure,
};

pub(crate) use reset::{set_reset_at, time_zone};

/// An error as the app-server reported it, and the failure it makes.
#[derive(Debug, Clone)]
pub(crate) struct Reported {
    message: Option<String>,
    /// Its details, else its message: the text a later error repeats.
    details: Option<String>,
    info: Value,
    pub failure: Value,
}

impl Reported {
    /// An `error` notification's error. One Codex retries is still retryable, and its transport
    /// errors are told by their code alone.
    pub(crate) fn notice(error: &Value, will_retry: bool) -> Self {
        let message = text(&error["message"]);
        let details = text(&error["additionalDetails"]).or_else(|| message.clone());
        let info = error["codexErrorInfo"].clone();
        let code = info_code(&info);
        let class = if !will_retry {
            terminal_class(&info, message.as_deref())
        } else if usage_limited(&info, message.as_deref()) {
            "usage_limit"
        } else if code
            .is_some_and(|code| code.starts_with("http") || code.starts_with("responseStream"))
        {
            "transport_error"
        } else {
            "provider_error"
        };
        let failure = make_provider_failure(&ProviderFailureInput {
            message: details.as_deref(),
            code,
            class: Some(class),
            retryable: will_retry.then_some(true),
            ..ProviderFailureInput::default()
        });
        let failure = with_managed_failure(failure, error);
        Self {
            message,
            details,
            info,
            failure,
        }
    }

    fn code(&self) -> Option<&str> {
        info_code(&self.info)
    }

    fn class(&self) -> &str {
        self.failure["class"].as_str().unwrap_or_default()
    }
}

/// The failure of a turn that ended with `error`, from the turn itself and what Codex notified
/// before: `noticed`, its last error it did not retry, and `retried`, the last one it did.
pub(crate) fn turn_failure(
    error: &Value,
    noticed: Option<&Reported>,
    retried: Option<&Reported>,
) -> Value {
    let message = text(&error["message"]);
    let info = &error["codexErrorInfo"];
    let code = info_code(info);
    let class = terminal_class(info, message.as_deref());
    // Retry exhaustion without a status cannot replace the notification's evidence.
    let has_class = code.is_some() && !needs_evidence(info, code);
    let previous = noticed.or(retried).filter(|previous| {
        (message.is_none() || message == previous.message)
            && (code.is_none() || code == previous.code())
            && (!has_class || previous.class() == class)
    });
    let mut failure = match previous {
        Some(previous) => previous.failure.clone(),
        None if message.is_none() && code.is_none() => {
            return terminal_failure(&Value::Null).into_owned();
        }
        None => with_managed_failure(
            make_provider_failure(&ProviderFailureInput {
                message: message.as_deref(),
                code,
                class: Some(class),
                ..ProviderFailureInput::default()
            }),
            error,
        ),
    };
    // Codex 0.164 reports an exhausted stream error as `other` with the same details.
    let transport = |reported: &Reported| reported.class() == "transport_error";
    if needs_evidence(info, failure["code"].as_str())
        && failure["class"] == "provider_error"
        && noticed.is_none_or(|noticed| {
            transport(noticed) || needs_evidence(&noticed.info, noticed.code())
        })
        && (retried.is_some_and(|retried| {
            message.is_some()
                && message == retried.details
                && terminal_class(&retried.info, None) == "transport_error"
        }) || noticed.is_some_and(|noticed| transport(noticed) && message == noticed.message))
    {
        failure["class"] = json!("transport_error");
    }
    failure
}

/// The failure of a turn the app-server refused to start because of a usage limit. Any other
/// refusal has none: its text can echo local configuration and credentials.
pub(crate) fn refused_by_limit(reply: &RpcError) -> Option<Value> {
    let data = reply.data.as_ref().unwrap_or(&Value::Null);
    let detail = if data["error"].is_object() {
        &data["error"]
    } else {
        data
    };
    let error = json!({
        "message": reply.message,
        "code": detail["code"],
        "codexErrorInfo": detail["codexErrorInfo"],
        "additionalDetails": detail["additionalDetails"],
    });
    let failure = turn_failure(&error, None, None);
    (failure["class"] == "usage_limit").then_some(failure)
}

/// Whether an ordinary limit's reset may be read from the account's allowance. A sharing cap has
/// none there.
pub(crate) fn awaits_reset(failure: &Map<String, Value>) -> bool {
    failure.get("class").and_then(Value::as_str) == Some("usage_limit")
        && failure.get("resetAt").is_none_or(Value::is_null)
        && !is_sharing_limit(failure)
}

/// Whether the failure is a ChatGPT sharing cap, which the ordinary allowance does not count.
fn is_sharing_limit(failure: &Map<String, Value>) -> bool {
    failure
        .get("code")
        .and_then(managed::classify)
        .is_some_and(|managed| managed.usage_limit)
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned)
}

/// `codexErrorInfoCode`: a bare code, or the key of a code with details.
fn info_code(info: &Value) -> Option<&str> {
    match info {
        Value::String(code) => Some(code),
        Value::Object(detail) => detail.keys().next().map(String::as_str),
        _ => None,
    }
}

/// `codexExhaustionHttpStatus`: the last attempt's HTTP status, which is all that says why the
/// retries gave up.
fn exhaustion_status(info: &Value) -> Option<i64> {
    info["responseTooManyFailedAttempts"]["httpStatusCode"].as_i64()
}

/// `codexUsageLimitError`. An error without a code is also read by Codex's own sentence for a
/// reached limit, so none shows as a failure.
fn usage_limited(info: &Value, message: Option<&str>) -> bool {
    match info_code(info) {
        Some("usageLimitExceeded" | "rateLimitExceeded") => true,
        Some(_) => exhaustion_status(info) == Some(429),
        None => message.is_some_and(|message| message.contains("hit your usage limit")),
    }
}

/// `codexTerminalFailureClass`.
fn terminal_class(info: &Value, message: Option<&str>) -> &'static str {
    if usage_limited(info, message) {
        return "usage_limit";
    }
    let transport = [
        "responseStreamDisconnected",
        "responseStreamConnectionFailed",
        "httpConnectionFailed",
    ]
    .iter()
    .find_map(|code| info.get(*code));
    if transport.is_some_and(|detail| detail["httpStatusCode"].is_null()) {
        return "transport_error";
    }
    "provider_error"
}

/// `codexTerminalErrorNeedsEvidence`: an error whose code alone does not say what failed.
fn needs_evidence(info: &Value, code: Option<&str>) -> bool {
    match code {
        Some("other") => true,
        Some("responseTooManyFailedAttempts") => exhaustion_status(info).is_none(),
        _ => false,
    }
}

/// `withCodexManagedFailure`: Codex wraps the sharing service's errors in generic turn errors.
/// Keep the inner code and its safe message; a sharing cap is also a usage limit.
fn with_managed_failure(mut failure: Value, error: &Value) -> Value {
    if let Some(managed) = managed::classify(error) {
        failure["message"] = json!(managed.message);
        failure["code"] = json!(managed.code);
        if managed.usage_limit {
            failure["class"] = json!("usage_limit");
        }
    }
    failure
}
