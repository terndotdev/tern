//! App-server account and rate limit records. Tokens never enter these records.

use serde_json::{Map, Value, json};

pub(crate) fn status(response: &Value) -> Option<Value> {
    if response["requiresOpenaiAuth"] == false && response["account"].is_null() {
        return None;
    }
    if response.get("account")?.is_null() {
        return Some(json!({"status": "unauthenticated"}));
    }
    let account = &response["account"];
    match account["type"].as_str()? {
        "apiKey" => Some(json!({"status": "authenticated", "type": "apiKey", "label": "API key"})),
        "amazonBedrock" => Some(json!({
            "status": "authenticated", "type": "amazonBedrock", "label": "Amazon Bedrock"
        })),
        "chatgpt" => {
            let mut status =
                json!({"status": "authenticated", "type": "chatgpt", "label": "ChatGPT"});
            if let Some(email) = account["email"].as_str().filter(|email| !email.is_empty()) {
                status["email"] = json!(email);
            }
            Some(status)
        }
        _ => None,
    }
}

pub(crate) fn usage(response: &Value, previous: Option<&Value>) -> Option<(Value, Value)> {
    let snapshot = response["rateLimitsByLimitId"]
        .get("codex")
        .or_else(|| response.get("rateLimits"))?;
    snapshot.as_object()?;
    if snapshot["limitId"].as_str().is_some_and(|id| id != "codex") {
        return None;
    }
    let mut merged = previous
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for key in [
        "limitId",
        "planType",
        "primary",
        "secondary",
        "individualLimit",
    ] {
        if let Some(value) = snapshot.get(key) {
            if matches!(key, "primary" | "secondary" | "individualLimit")
                && let Some(next) = value.as_object()
                && let Some(old) = merged.get_mut(key).and_then(Value::as_object_mut)
            {
                old.extend(next.clone());
            } else {
                merged.insert(key.to_owned(), value.clone());
            }
        }
    }
    let mut windows = windows(&merged);
    windows.sort_by_key(|window| {
        (
            match window["kind"].as_str() {
                Some("session") => 0,
                Some("weekly") => 1,
                _ => 2,
            },
            window["id"].as_str().unwrap_or_default().to_owned(),
        )
    });
    let mut usage = json!({
        "checkedAt": format!("{:.3}", jiff::Timestamp::now()),
        "windows": windows,
    });
    if let Some(count) = response["rateLimitResetCredits"]["availableCount"].as_i64() {
        let summary = &response["rateLimitResetCredits"];
        let earliest = summary["credits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|credit| credit["status"] == "available")
            .filter_map(|credit| credit["expiresAt"].as_i64().filter(|epoch| *epoch > 0))
            .min();
        usage["resetCredits"] = json!({"availableCount": count.max(0)});
        if let Some(expires) = earliest.and_then(time) {
            usage["resetCredits"]["nextExpiresAt"] = json!(expires);
        }
    }
    Some((Value::Object(merged), usage))
}

/// The allowance windows of a merged snapshot (`codexRateLimitsToWindows`).
pub(crate) fn windows(snapshot: &Map<String, Value>) -> Vec<Value> {
    const MONTH: u64 = 30 * 24 * 60;
    const WEEK: u64 = 7 * 24 * 60;
    let primary = if matches!(
        snapshot.get("planType").and_then(Value::as_str),
        Some("free" | "go")
    ) {
        MONTH
    } else {
        5 * 60
    };
    let mut windows = Vec::new();
    for (id, fallback) in [("primary", primary), ("secondary", WEEK)] {
        let Some(window) = snapshot.get(id) else {
            continue;
        };
        let Some(used) = window["usedPercent"].as_f64() else {
            continue;
        };
        let duration = window["windowDurationMins"].as_u64().unwrap_or(fallback);
        let (kind, label) = match duration {
            MONTH.. => ("monthly", "Monthly"),
            WEEK.. => ("weekly", "Weekly"),
            _ => ("session", "Session"),
        };
        let mut out = json!({
            "id": id, "kind": kind, "label": label,
            "usedPercent": used.clamp(0.0, 100.0), "windowDurationMins": duration,
        });
        set_reset(&mut out, window);
        windows.push(out);
    }
    if let Some(individual) = snapshot.get("individualLimit")
        && let Some(remaining) = individual["remainingPercent"].as_f64()
    {
        let mut out = json!({"id": "individual", "kind": "monthly", "label": "Monthly credit limit",
            "usedPercent": (100.0 - remaining).clamp(0.0, 100.0)});
        set_reset(&mut out, individual);
        windows.push(out);
    }
    windows
}

fn set_reset(out: &mut Value, window: &Value) {
    if let Some(reset) = window["resetsAt"].as_i64().and_then(time) {
        out["resetsAt"] = json!(reset);
    }
}

fn time(epoch: i64) -> Option<String> {
    (epoch > 0)
        .then_some(epoch)
        .and_then(|epoch| jiff::Timestamp::from_second(epoch).ok())
        .map(|timestamp| format!("{timestamp:.3}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_limits_win_over_specific_models_and_partial_ticks_keep_the_week() {
        let (snapshot, limits) = usage(&json!({
            "rateLimits": {"limitId": "a-model", "primary": {"usedPercent": 2}},
            "rateLimitsByLimitId": {"codex": {"limitId": "codex", "primary": {"usedPercent": 60},
                "secondary": {"usedPercent": 40, "resetsAt": 1800000000}}},
        }), None).unwrap();
        assert_eq!(limits["windows"][0]["usedPercent"], 60.0);
        let (_, limits) = usage(
            &json!({
                "rateLimits": {"primary": {"usedPercent": 115}},
            }),
            Some(&snapshot),
        )
        .unwrap();
        assert_eq!(limits["windows"][0]["usedPercent"], 100.0);
        assert_eq!(limits["windows"][1]["kind"], "weekly");
        assert!(limits["windows"][1]["resetsAt"].is_string());
        assert!(
            usage(
                &json!({"rateLimits": {"limitId": "model"}}),
                Some(&snapshot)
            )
            .is_none()
        );
    }

    #[test]
    fn status_never_projects_an_access_token() {
        let result = status(
            &json!({"account": {"type": "chatgpt", "email": "fake@example.test",
            "token": "fixture-secret"}, "requiresOpenaiAuth": true}),
        )
        .unwrap();
        assert_eq!(
            result,
            json!({"status": "authenticated", "type": "chatgpt", "label": "ChatGPT", "email": "fake@example.test"})
        );
    }
}
