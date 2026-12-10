//! A Codex login's usage limits (`codexUsageLimits.ts`) and whether its quota is in play at all
//! (the routing checks of `CodexProvider.ts`).

use serde_json::{Value, json};

const SESSION_MINS: f64 = 5.0 * 60.0;
const WEEK_MINS: f64 = 7.0 * 24.0 * 60.0;
const MONTH_MINS: f64 = 30.0 * 24.0 * 60.0;

/// The base URL Codex sends model requests to: `Some(None)` for Codex's own OpenAI default,
/// `None` when the route cannot be read (`codexRouteBaseUrl`).
fn route_base_url(config: &Value) -> Option<Option<String>> {
    if !config.is_object() {
        return None;
    }
    let text = |value: &Value| -> Option<Option<String>> {
        match value {
            Value::Null => Some(None),
            Value::String(text) => Some(Some(text.clone())),
            _ => None,
        }
    };
    let provider = match config.get("model_provider") {
        None => "openai".to_owned(),
        Some(value) => text(value)?.unwrap_or_else(|| "openai".to_owned()),
    };
    let base = match config.get("openai_base_url") {
        None => None,
        Some(value) => text(value)?,
    };
    let providers = match config.get("model_providers") {
        None | Some(Value::Null) => None,
        Some(Value::Object(providers)) => Some(providers),
        Some(_) => return None,
    };
    for entry in providers
        .into_iter()
        .flat_map(|providers| providers.values())
    {
        match entry.get("base_url") {
            None | Some(Value::Null | Value::String(_)) if entry.is_object() => {}
            _ => return None,
        }
    }
    if provider == "openai" {
        return Some(base.filter(|base| !base.is_empty()));
    }
    let entry = providers?.get(&provider)?;
    Some(entry["base_url"].as_str().map(str::to_owned))
}

fn parse_url(url: &str) -> Option<url::Url> {
    url::Url::parse(url).ok()
}

/// `routesToNativeOpenai`.
fn routes_to_native_openai(config: &Value) -> bool {
    match route_base_url(config) {
        None => false,
        Some(None) => true,
        Some(Some(base)) => parse_url(&base).is_some_and(|url| {
            url.scheme() == "https"
                && matches!(url.host_str(), Some("api.openai.com" | "chatgpt.com"))
        }),
    }
}

/// `codexCustomEndpoint`: the origin of a custom endpoint Codex sends model requests to.
pub fn custom_endpoint(config: &Value) -> Option<String> {
    let base = route_base_url(config)??;
    let url = parse_url(&base)?;
    if !matches!(url.scheme(), "http" | "https") || routes_to_native_openai(config) {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

/// `codexRoutesSpendNativeQuota`: a stored login does not mean this traffic spends its quota.
pub fn spends_native_quota(account: &Value, config: &Value) -> bool {
    account["requiresOpenaiAuth"] == true
        && account["account"]["type"] != "apiKey"
        && routes_to_native_openai(config)
}

fn iso_from_seconds(value: &Value) -> Option<String> {
    let seconds = value
        .as_f64()
        .filter(|value| value.is_finite() && *value > 0.0)?;
    let millis = (seconds * 1000.0) as i64;
    Some(tern_server_wire::time::iso(millis))
}

fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn clamp_percent(value: f64) -> Value {
    number(if value.is_finite() {
        value.clamp(0.0, 100.0)
    } else {
        0.0
    })
}

/// `codexRateLimitsToWindows`: the account's windows; a model's own limits never show as the
/// account's.
pub fn windows(snapshot: &Value) -> Vec<Value> {
    if snapshot["limitId"]
        .as_str()
        .is_some_and(|id| !id.is_empty() && id != "codex")
    {
        return Vec::new();
    }
    let monthly_plan = matches!(snapshot["planType"].as_str(), Some("free" | "go"));
    let positions = [
        (
            "primary",
            &snapshot["primary"],
            if monthly_plan {
                MONTH_MINS
            } else {
                SESSION_MINS
            },
        ),
        ("secondary", &snapshot["secondary"], WEEK_MINS),
    ];
    let mut windows = Vec::new();
    for (id, window, fallback) in positions {
        let Some(used) = window["usedPercent"]
            .as_f64()
            .filter(|used| used.is_finite())
        else {
            continue;
        };
        let duration = window["windowDurationMins"].as_f64().unwrap_or(fallback);
        let (kind, label) = if duration >= MONTH_MINS {
            ("monthly", "Monthly")
        } else if duration >= WEEK_MINS {
            ("weekly", "Weekly")
        } else {
            ("session", "Session")
        };
        let mut out = json!({
            "id": id, "kind": kind, "label": label,
            "usedPercent": clamp_percent(used), "windowDurationMins": number(duration),
        });
        if let Some(reset) = iso_from_seconds(&window["resetsAt"]) {
            out["resetsAt"] = json!(reset);
        }
        windows.push(out);
    }
    let individual = &snapshot["individualLimit"];
    if let Some(remaining) = individual["remainingPercent"]
        .as_f64()
        .filter(|remaining| remaining.is_finite())
    {
        let mut out = json!({
            "id": "individual", "kind": "monthly", "label": "Monthly credit limit",
            "usedPercent": clamp_percent(100.0 - remaining),
        });
        if let Some(reset) = iso_from_seconds(&individual["resetsAt"]) {
            out["resetsAt"] = json!(reset);
        }
        windows.push(out);
    }
    windows
}

/// `codexResetCreditsToContract`: the soonest expiry of an available credit, taken before it is
/// checked, as upstream does.
fn reset_credits(summary: &Value) -> Option<Value> {
    let count = summary["availableCount"].as_f64()?;
    let soonest = summary["credits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|credit| credit["status"] == "available")
        .filter_map(|credit| credit["expiresAt"].as_f64())
        .reduce(f64::min);
    let mut credits = json!({ "availableCount": number(count.max(0.0)) });
    if let Some(expires) = soonest.and_then(|soonest| iso_from_seconds(&json!(soonest))) {
        credits["nextExpiresAt"] = json!(expires);
    }
    Some(credits)
}

/// `codexRateLimitsToLimits`: an `account/rateLimits/read` answer as the row's usage limits.
pub fn limits(response: &Value, checked_at: &str) -> Value {
    let snapshot = response["rateLimitsByLimitId"]
        .get("codex")
        .filter(|snapshot| !snapshot.is_null())
        .unwrap_or(&response["rateLimits"]);
    let mut windows = windows(snapshot);
    sort_windows(&mut windows);
    let mut limits = json!({ "checkedAt": checked_at, "windows": windows });
    if let Some(credits) = reset_credits(&response["rateLimitResetCredits"]) {
        limits["resetCredits"] = credits;
    }
    limits
}

fn sort_windows(windows: &mut [Value]) {
    let rank = |kind: &Value| match kind.as_str() {
        Some("session") => 0,
        Some("weekly") => 1,
        Some("monthly") => 2,
        _ => 3,
    };
    windows.sort_by(|left, right| {
        rank(&left["kind"])
            .cmp(&rank(&right["kind"]))
            .then_with(|| {
                left["id"]
                    .as_str()
                    .unwrap_or_default()
                    .cmp(right["id"].as_str().unwrap_or_default())
            })
    });
}

/// `makeUnavailableUsageLimits`.
pub fn unavailable(checked_at: &str, reason: &str, message: Option<&str>) -> Value {
    let mut unavailable = json!({ "reason": reason });
    if let Some(message) = message.filter(|message| !message.is_empty()) {
        unavailable["message"] = json!(message);
    }
    json!({ "checkedAt": checked_at, "windows": [], "unavailable": unavailable })
}

/// Why a usage read failed, as `codexRateLimitsFailureMessage` tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadFailure {
    /// Codex answered with a JSON-RPC error of this code.
    Rpc(i64),
    Spawn,
    Exited,
    Other,
}

impl ReadFailure {
    pub fn message(self) -> String {
        match self {
            Self::Rpc(code) => format!("Codex could not read usage (JSON-RPC {code})."),
            Self::Spawn => "Codex could not be started to read usage.".into(),
            Self::Exited => "Codex exited before it could report usage.".into(),
            Self::Other => "Codex did not answer the usage request.".into(),
        }
    }

    pub fn of(error: &crate::Error) -> Self {
        match error {
            crate::Error::Rpc(reply) => Self::Rpc(reply.code),
            crate::Error::Spawn(_) => Self::Spawn,
            crate::Error::Closed => Self::Exited,
            _ => Self::Other,
        }
    }
}

/// `mergeCodexRateLimits`: a notification replaces the fields it carries; a model's own limits
/// never replace the account's.
pub fn merge(previous: Option<&Value>, update: &Value) -> Option<Value> {
    if update["limitId"]
        .as_str()
        .is_some_and(|id| !id.is_empty() && id != "codex")
    {
        return previous.cloned();
    }
    let Some(previous) = previous else {
        return Some(update.clone());
    };
    let mut merged = previous.clone();
    for key in [
        "limitId",
        "planType",
        "rateLimitReachedType",
        "primary",
        "secondary",
        "individualLimit",
    ] {
        if let Some(value) = update.get(key) {
            merged[key] = value.clone();
        }
    }
    Some(merged)
}

/// `codexRateLimitsToUpdate`: only the windows that changed since `previous`, which a session
/// pushes to its row.
pub fn to_update(snapshot: &Value, previous: Option<&Value>) -> Vec<Value> {
    let before = previous.map(windows).unwrap_or_default();
    windows(snapshot)
        .into_iter()
        .filter(|window| {
            before
                .iter()
                .find(|existing| existing["id"] == window["id"])
                .is_none_or(|existing| {
                    ["kind", "usedPercent", "resetsAt", "windowDurationMins"]
                        .iter()
                        .any(|key| existing.get(*key) != window.get(*key))
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_native_route_spends_the_logins_quota() {
        let chatgpt = json!({ "account": { "type": "chatgpt" }, "requiresOpenaiAuth": true });
        assert!(spends_native_quota(&chatgpt, &json!({})));
        assert!(spends_native_quota(
            &chatgpt,
            &json!({ "openai_base_url": "https://chatgpt.com/backend-api" })
        ));
        let proxy = json!({ "model_provider": "proxy",
            "model_providers": { "proxy": { "base_url": "http://127.0.0.1:8317/v1" } } });
        assert!(!spends_native_quota(&chatgpt, &proxy));
        assert_eq!(
            custom_endpoint(&proxy).as_deref(),
            Some("http://127.0.0.1:8317")
        );
        assert_eq!(custom_endpoint(&json!({})), None);
        // A provider that is not configured cannot be read.
        assert!(!spends_native_quota(
            &chatgpt,
            &json!({ "model_provider": "gone" })
        ));
        let api_key = json!({ "account": { "type": "apiKey" }, "requiresOpenaiAuth": true });
        assert!(!spends_native_quota(&api_key, &json!({})));
    }

    #[test]
    fn a_reading_maps_codexs_positions_to_windows() {
        let limits = limits(
            &json!({
                "rateLimits": { "limitId": "model", "primary": { "usedPercent": 1 } },
                "rateLimitsByLimitId": { "codex": {
                    "planType": "free",
                    "primary": { "usedPercent": 120, "resetsAt": 1_800_000_000 },
                    "secondary": { "usedPercent": 40, "windowDurationMins": 60 },
                    "individualLimit": { "remainingPercent": 75, "resetsAt": 0 },
                } },
                "rateLimitResetCredits": { "availableCount": -1, "credits": [
                    { "status": "available", "expiresAt": -5 },
                    { "status": "available", "expiresAt": 1_900_000_000 },
                ] },
            }),
            "2026-12-10T00:00:00.000Z",
        );
        let windows = limits["windows"].as_array().unwrap();
        assert_eq!(windows[0]["id"], "secondary");
        assert_eq!(windows[0]["kind"], "session");
        assert_eq!(windows[1]["id"], "individual");
        assert_eq!(windows[1]["usedPercent"], 25);
        assert_eq!(windows[2]["id"], "primary");
        assert_eq!(windows[2]["kind"], "monthly");
        assert_eq!(windows[2]["usedPercent"], 100);
        assert_eq!(windows[2]["resetsAt"], "2027-01-15T08:00:00.000Z");
        // The soonest expiry is taken first, as upstream does, and a past one has no time.
        assert_eq!(limits["resetCredits"], json!({ "availableCount": 0 }));
    }

    #[test]
    fn a_notification_replaces_whole_positions_and_updates_only_what_changed() {
        let previous = json!({ "primary": { "usedPercent": 10, "resetsAt": 1_800_000_000 },
                               "secondary": { "usedPercent": 40 } });
        let merged = merge(
            Some(&previous),
            &json!({ "primary": { "usedPercent": 20 } }),
        )
        .unwrap();
        assert!(merged["primary"].get("resetsAt").is_none());
        assert_eq!(merged["secondary"]["usedPercent"], 40);
        let changed = to_update(&merged, Some(&previous));
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0]["id"], "primary");
        assert_eq!(
            merge(
                Some(&previous),
                &json!({ "limitId": "model", "primary": {} })
            ),
            Some(previous)
        );
        assert_eq!(
            ReadFailure::Rpc(-32600).message(),
            "Codex could not read usage (JSON-RPC -32600)."
        );
    }
}
