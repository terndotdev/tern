//! The errors of ChatGPT sharing, which managed Codex runs on (`CodexManagedErrors.ts`).
//!
//! Upstream also lists `invalid_encrypted_content`, whose text promises a fresh session on the
//! next message. tern does not recover that way yet, so the error keeps Codex's own text.

use std::borrow::Cow;

use serde_json::Value;

pub(super) struct Managed {
    pub code: &'static str,
    pub message: &'static str,
    /// The sharing allowance ran out.
    pub usage_limit: bool,
}

const USAGE_LIMIT: &str = "subscription_sharing_usage_limit_exceeded";
const WORKSPACE_LIMIT: &str = "subscription_sharing_workplace_individual_usage_limit_exceeded";
const UNSUPPORTED: &str = "subscription_sharing_unsupported_capability";

const NOT_ELIGIBLE: &str = "ChatGPT sharing is unavailable for this account or workspace. Use another provider or check its sharing policy.";
const ROUTE: &str = "ChatGPT does not support this request route.";
const INVALID_USER: &str = "ChatGPT could not validate this connection. Check the selected account and sharing permissions.";
const USER_UNAVAILABLE: &str = "ChatGPT is temporarily unavailable. Try again shortly.";

const FAILURES: &[(&str, &str)] = &[
    (
        USAGE_LIMIT,
        "Your ChatGPT usage limit was reached. Check ChatGPT Usage settings for your available allowance.",
    ),
    (
        WORKSPACE_LIMIT,
        "You reached your workspace's limit for using ChatGPT in other apps. Ask your workspace admin to increase it.",
    ),
    (
        "subscription_sharing_usage_unavailable",
        "ChatGPT usage is temporarily unavailable. Try again shortly.",
    ),
    (
        UNSUPPORTED,
        "Codex used a feature that ChatGPT sharing does not support. Use another provider for this request.",
    ),
    (
        "subscription_sharing_v2_client_not_enabled",
        "This app is not enabled for this ChatGPT connection. Use your existing CLI or another provider.",
    ),
    ("subscription_sharing_v2_user_not_eligible", NOT_ELIGIBLE),
    ("subscription_sharing_user_not_eligible", NOT_ELIGIBLE),
    ("subscription_sharing_v2_route_not_supported", ROUTE),
    ("subscription_sharing_route_not_supported", ROUTE),
    ("subscription_sharing_v2_invalid_user", INVALID_USER),
    ("subscription_sharing_invalid_user", INVALID_USER),
    ("subscription_sharing_v2_user_unavailable", USER_UNAVAILABLE),
    ("subscription_sharing_user_unavailable", USER_UNAVAILABLE),
    (
        "chatpass_v2_scope_not_authorized",
        "This ChatGPT grant does not authorize the request. Check the connection's sharing permissions.",
    ),
    (
        "chatpass_v2_invalid_authorization_context",
        "ChatGPT could not authorize this connection. Check the client and sharing permissions.",
    ),
];

/// `classifyCodexManagedError`: the sharing error `value` is or wraps, by its code, or by the
/// sentence ChatGPT streams for a reached limit without its code.
pub(super) fn classify(value: &Value) -> Option<Managed> {
    let error = unwrap(value);
    let messages: Vec<&str> = match &*error {
        Value::String(text) => vec![text],
        Value::Object(_) => ["message", "additionalDetails"]
            .iter()
            .filter_map(|key| error[*key].as_str())
            .collect(),
        _ => Vec::new(),
    };
    let (code, message) = known(&error)
        .or_else(|| {
            messages
                .iter()
                .find_map(|message| known(&unwrap(&Value::from(*message))))
        })
        .or_else(|| {
            messages
                .iter()
                .any(|message| {
                    message.contains("has reached their Subscription Sharing usage limit")
                })
                .then(|| FAILURES[0])
        })?;
    let mentions = |sign: &str| messages.iter().any(|message| message.contains(sign));
    let message = match code {
        UNSUPPORTED if mentions("tool 'namespace'") => {
            "Codex sent a tool namespace that ChatGPT sharing does not support. Use another provider for this request."
        }
        UNSUPPORTED if mentions("additional_tools") => {
            "Codex sent an input item that ChatGPT sharing does not support. Use another provider for this request."
        }
        _ => message,
    };
    Some(Managed {
        code,
        message,
        usage_limit: matches!(code, USAGE_LIMIT | WORKSPACE_LIMIT),
    })
}

/// The error inside a JSON text or an `{error}` body, or the value itself.
fn unwrap(value: &Value) -> Cow<'_, Value> {
    let parsed = value
        .as_str()
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    match parsed {
        Some(mut parsed) => match parsed.get_mut("error").map(Value::take) {
            Some(error) => Cow::Owned(error),
            None => Cow::Owned(parsed),
        },
        None => Cow::Borrowed(value.get("error").unwrap_or(value)),
    }
}

/// The sharing error an unwrapped error's code names.
fn known(error: &Value) -> Option<(&'static str, &'static str)> {
    let code = error.get("code").unwrap_or(error).as_str()?;
    FAILURES.iter().find(|(known, _)| *known == code).copied()
}
