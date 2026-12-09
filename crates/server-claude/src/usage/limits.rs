//! Claude's usage limits as its sessions stream them (`claudeRateLimitEventToUpdate` in
//! `provider/claudeUsageLimits.ts`). Reading the limits from a probe stays with the provider
//! registry (step 18o).

use serde_json::{Value, json};

const SESSION_MINS: u64 = 5 * 60;
const WEEK_MINS: u64 = 7 * 24 * 60;

/// A weekly allowance scoped to models, as a probe named it, reused so a mid-turn update targets
/// the same row (`ClaudeScopedLimitNames`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopedLimitNames {
    pub overage_included: Option<String>,
}

const OVERAGE_INCLUDED_EVENT_TYPE: &str = "seven_day_overage_included";
const SCOPED_WINDOW_PREFIX: &str = "seven_day_";

/// `clampPercent`.
fn clamp_percent(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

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

/// `windowLimitsModel`: a model-scoped weekly allowance blocks only its own model, and an
/// unknown model is not blocked.
pub fn window_limits_model(window_id: &str, model: Option<&str>) -> bool {
    match window_id.strip_prefix(SCOPED_WINDOW_PREFIX) {
        None => true,
        Some(scope) => model.is_some_and(|model| scope_token(model).contains(scope)),
    }
}

/// A percent as JavaScript writes it in JSON.
fn percent_value(percent: f64) -> Value {
    if percent.fract() == 0.0 {
        json!(percent as i64)
    } else {
        json!(percent)
    }
}

fn window(
    id: String,
    kind: &str,
    label: String,
    minutes: u64,
    used_percent: f64,
    resets_at: Option<String>,
) -> Value {
    let mut window = json!({
        "id": id,
        "kind": kind,
        "label": label,
        "windowDurationMins": minutes,
        "usedPercent": percent_value(clamp_percent(used_percent)),
    });
    if let Some(resets_at) = resets_at {
        window["resetsAt"] = json!(resets_at);
    }
    window
}

/// `isoFromEpochSeconds`.
fn iso_from_epoch_seconds(value: Option<f64>) -> Option<String> {
    let seconds = value.filter(|seconds| seconds.is_finite() && *seconds > 0.0)?;
    // `new Date(ms)` drops the fraction of a millisecond.
    let millis = (seconds * 1000.0).trunc();
    (millis.abs() <= 8.64e15).then(|| tern_server_wire::time::iso(millis as i64))
}

/// `claudeRateLimitEventToUpdate`: a `rate_limit_event`'s `rate_limit_info` as a
/// `ProviderUsageLimitsUpdate` (`{windows}`). Stream utilization is 0 to 1. An overage bucket no
/// probe named yet is dropped, since its row could not be matched later.
pub fn rate_limit_event_update(info: &Value, names: &ScopedLimitNames) -> Option<Value> {
    let kind = info["rateLimitType"]
        .as_str()
        .filter(|kind| !kind.is_empty())?;
    let utilization = info["utilization"].as_f64()?;
    let used_percent = utilization * 100.0;
    let resets_at = iso_from_epoch_seconds(info["resetsAt"].as_f64());
    let window = match kind {
        "five_hour" => window(
            kind.into(),
            "session",
            "Session".into(),
            SESSION_MINS,
            used_percent,
            resets_at,
        ),
        "seven_day" => window(
            kind.into(),
            "weekly",
            "Weekly".into(),
            WEEK_MINS,
            used_percent,
            resets_at,
        ),
        OVERAGE_INCLUDED_EVENT_TYPE => {
            let name = names.overage_included.as_deref()?;
            window(
                format!("{SCOPED_WINDOW_PREFIX}{}", scope_token(name)),
                "weekly",
                format!("Weekly · {name}"),
                WEEK_MINS,
                used_percent,
                resets_at,
            )
        }
        _ => return None,
    };
    Some(json!({ "windows": [window] }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_streamed_window_becomes_an_update_and_an_unnamed_overage_bucket_is_dropped() {
        let names = ScopedLimitNames::default();
        assert_eq!(
            rate_limit_event_update(
                &json!({ "rateLimitType": "five_hour", "utilization": 0.425, "resetsAt": 1_700_000_000.5 }),
                &names,
            ),
            Some(json!({ "windows": [{
                "id": "five_hour",
                "kind": "session",
                "label": "Session",
                "windowDurationMins": 300,
                "usedPercent": 42.5,
                "resetsAt": "2023-11-14T22:13:20.500Z",
            }] }))
        );
        let overage = json!({ "rateLimitType": "seven_day_overage_included", "utilization": 1.2 });
        assert_eq!(rate_limit_event_update(&overage, &names), None);
        let named = ScopedLimitNames {
            overage_included: Some("Opus 5.5".into()),
        };
        assert_eq!(
            rate_limit_event_update(&overage, &named),
            Some(json!({ "windows": [{
                "id": "seven_day_opus_5_5",
                "kind": "weekly",
                "label": "Weekly · Opus 5.5",
                "windowDurationMins": 10080,
                "usedPercent": 100,
            }] }))
        );
        assert_eq!(
            rate_limit_event_update(&json!({ "rateLimitType": "seven_day" }), &names),
            None
        );
    }

    #[test]
    fn a_model_scoped_window_limits_only_its_model() {
        assert!(window_limits_model("five_hour", None));
        assert!(window_limits_model(
            "seven_day_opus",
            Some("claude-opus-5-5")
        ));
        assert!(!window_limits_model(
            "seven_day_opus",
            Some("claude-sonnet-5-5")
        ));
        assert!(!window_limits_model("seven_day_opus", None));
    }
}
