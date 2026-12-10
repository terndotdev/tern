//! Claude's usage limits from a `get_usage` read (`claudeUsageResponseToLimits` in
//! `provider/claudeUsageLimits.ts`). Its percentages are already 0 to 100.

use serde_json::{Value, json};
use tern_server_claude::usage::limits::ScopedLimitNames;

use crate::usage_limits::{self, Unavailable, clamp_percent};

const SESSION_MINS: u64 = 5 * 60;
const WEEK_MINS: u64 = 7 * 24 * 60;

/// `isoFromString`: a time Claude wrote, as an ISO string, or none when it does not read.
fn iso(value: &Value) -> Option<String> {
    let millis =
        tern_server_wire::time::parse_millis(value.as_str().filter(|text| !text.is_empty())?)?;
    Some(tern_server_wire::time::iso(millis))
}

fn window(
    id: String,
    kind: &str,
    label: String,
    minutes: Option<u64>,
    used: &Value,
    resets_at: Option<String>,
) -> Value {
    let mut window = json!({ "id": id, "kind": kind, "label": label });
    if let Some(minutes) = minutes {
        window["windowDurationMins"] = json!(minutes);
    }
    window["usedPercent"] = clamp_percent(used);
    if let Some(resets_at) = resets_at {
        window["resetsAt"] = json!(resets_at);
    }
    window
}

/// `scopeToken`.
fn scope_token(name: &str) -> String {
    let mut token = String::new();
    let mut gap = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            token.push(c);
            gap = false;
        } else if !gap {
            token.push('_');
            gap = true;
        }
    }
    token
}

/// `percentFromAmounts`.
fn percent(used: &Value, limit: &Value) -> Option<Value> {
    let (used, limit) = (used.as_f64()?, limit.as_f64()?);
    if !used.is_finite() || !limit.is_finite() || used < 0.0 || limit <= 0.0 {
        return None;
    }
    let percent = used / limit * 100.0;
    percent.is_finite().then(|| clamp_percent(&json!(percent)))
}

/// `SpendMoney`: a whole non-negative amount and exponent, and a currency.
fn money(value: &Value) -> Option<(&Value, &str, u64)> {
    let amount = &value["amount_minor"];
    amount.as_u64()?;
    let currency = value["currency"]
        .as_str()
        .filter(|currency| !currency.is_empty())?;
    Some((amount, currency, value["exponent"].as_u64()?))
}

/// `readSpendPercent`: the monthly spend budget's share, else the extra usage's.
fn spend_percent(limits: &Value) -> Option<Value> {
    let spend = &limits["spend"];
    if let (Some(enabled), Some(used), Some(limit)) = (
        spend["enabled"].as_bool(),
        money(&spend["used"]),
        money(&spend["limit"]),
    ) && enabled
        && !used.1.trim().is_empty()
        && used.1.trim() == limit.1.trim()
        && used.2 == limit.2
        && let Some(percent) = percent(used.0, limit.0)
    {
        return Some(percent);
    }
    let extra = &limits["extra_usage"];
    if extra["is_enabled"] != true {
        return None;
    }
    if let Some(percent) = percent(&extra["used_credits"], &extra["monthly_limit"]) {
        return Some(percent);
    }
    let utilization = extra["utilization"].as_f64()?;
    (utilization.is_finite() && utilization >= 0.0).then(|| clamp_percent(&json!(utilization)))
}

/// `claudeUsageResponseToLimits`: the limits a `get_usage` answer (`{rate_limits_available,
/// rate_limits}`) gives, read at `checked_at`, and the overage bucket it names.
pub fn limits(response: &Value, checked_at: &str) -> (Value, ScopedLimitNames) {
    let available = response["rate_limits_available"] == true;
    let limits = &response["rate_limits"];
    if !available || !limits.is_object() {
        let reason = if available {
            Unavailable::ProbeFailed
        } else {
            Unavailable::Unsupported
        };
        let limits = usage_limits::make_unavailable(checked_at, reason, None);
        return (limits, ScopedLimitNames::default());
    }
    let mut windows = Vec::new();
    for (id, kind, label, minutes) in [
        ("five_hour", "session", "Session", SESSION_MINS),
        ("seven_day", "weekly", "Weekly", WEEK_MINS),
    ] {
        let window_limits = &limits[id];
        if window_limits["utilization"].is_number() {
            windows.push(window(
                id.into(),
                kind,
                label.into(),
                Some(minutes),
                &window_limits["utilization"],
                iso(&window_limits["resets_at"]),
            ));
        }
    }
    // The CLI's overage allowlist has one model now; events name its first entry.
    let mut names = ScopedLimitNames::default();
    for entry in limits["model_scoped"].as_array().into_iter().flatten() {
        let Some(name) = entry["display_name"].as_str() else {
            continue;
        };
        if !entry["utilization"].is_number() {
            continue;
        }
        windows.push(window(
            format!("seven_day_{}", scope_token(name)),
            "weekly",
            format!("Weekly · {name}"),
            Some(WEEK_MINS),
            &entry["utilization"],
            iso(&entry["resets_at"]),
        ));
        names
            .overage_included
            .get_or_insert_with(|| name.to_owned());
    }
    if let Some(spend) = spend_percent(limits) {
        let label = "Monthly spend".to_owned();
        windows.push(window(
            "monthly_spend".into(),
            "monthly",
            label,
            None,
            &spend,
            None,
        ));
    }
    let mut result = usage_limits::make_usage_limits(checked_at, windows);
    let extra = &limits["extra_usage"];
    if extra["is_enabled"] == true && extra["monthly_limit"].as_f64() == Some(0.0) {
        result["zeroSpendCap"] = json!(true);
    }
    (result, names)
}
