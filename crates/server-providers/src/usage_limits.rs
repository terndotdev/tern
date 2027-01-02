//! A provider's usage limits (`ServerProviderUsageLimits`) as upstream builds and merges them
//! (`provider-core/src/server/usageLimits.ts`): full readings, sparse updates a session pushes,
//! and what a check keeps of the reading published before it.

use serde_json::{Value, json};

use crate::order::locale_compare;

/// The window kinds in the order a reading lists them.
fn kind_rank(kind: &Value) -> u8 {
    match kind.as_str() {
        Some("session") => 0,
        Some("weekly") => 1,
        Some("monthly") => 2,
        _ => 3,
    }
}

/// `clampPercent`: a share between 0 and 100, and 0 for anything that is not a finite number.
pub fn clamp_percent(value: &Value) -> Value {
    let percent = value
        .as_f64()
        .filter(|value| value.is_finite())
        .unwrap_or(0.0);
    number(percent.clamp(0.0, 100.0))
}

/// A number as JavaScript writes it: whole numbers without a fraction.
fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.007_199_254_740_992e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn sort_windows(windows: &mut [Value]) {
    windows.sort_by(|left, right| {
        kind_rank(&left["kind"])
            .cmp(&kind_rank(&right["kind"]))
            .then_with(|| {
                locale_compare(
                    left["id"].as_str().unwrap_or_default(),
                    right["id"].as_str().unwrap_or_default(),
                )
            })
    });
}

/// `makeUsageLimits`: a full reading, its windows in order.
pub fn make_usage_limits(checked_at: &str, windows: Vec<Value>) -> Value {
    let mut windows = windows;
    sort_windows(&mut windows);
    json!({ "checkedAt": checked_at, "windows": windows })
}

/// Why a reading has no windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// The account has no limits to read.
    Unsupported,
    /// The read failed.
    ProbeFailed,
}

impl Unavailable {
    fn reason(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::ProbeFailed => "probeFailed",
        }
    }
}

/// `makeUnavailableUsageLimits`.
pub fn make_unavailable(checked_at: &str, reason: Unavailable, message: Option<&str>) -> Value {
    let mut unavailable = json!({ "reason": reason.reason() });
    if let Some(message) = message.filter(|message| !message.is_empty()) {
        unavailable["message"] = json!(message);
    }
    json!({ "checkedAt": checked_at, "windows": [], "unavailable": unavailable })
}

/// `needsUsageAccessLimits`: limits that need the user's usage access first.
pub fn needs_usage_access(checked_at: &str) -> Value {
    json!({ "checkedAt": checked_at, "windows": [], "needsUsageAccess": true })
}

fn unavailable_reason(limits: &Value) -> Option<&str> {
    limits.get("unavailable")?.get("reason")?.as_str()
}

fn is_unavailable(limits: &Value) -> bool {
    limits
        .get("unavailable")
        .is_some_and(|unavailable| !unavailable.is_null())
}

/// `applyUsageLimitsUpdate`: a sparse update merged into `previous` window by window. `None`
/// when nothing changes, so the caller publishes nothing.
///
/// An update with no windows, or over a reading of an account without limits, changes nothing.
/// Each window keeps the previous `resetsAt` and `windowDurationMins` it leaves out. Without a
/// previous reading the result counts as a failed probe's, since a pushed partial reading is not
/// a full one.
pub fn apply_update(
    previous: Option<&Value>,
    windows: &[Value],
    checked_at: &str,
) -> Option<Value> {
    if windows.is_empty()
        || previous.is_some_and(|previous| unavailable_reason(previous) == Some("unsupported"))
    {
        return None;
    }
    let mut merged: Vec<Value> = previous
        .and_then(|previous| previous["windows"].as_array())
        .cloned()
        .unwrap_or_default();
    let mut changed = false;
    for window in windows {
        let position = merged
            .iter()
            .position(|existing| existing["id"] == window["id"]);
        let mut next = window.clone();
        next["usedPercent"] = clamp_percent(&window["usedPercent"]);
        if let Some(existing) = position.map(|index| &merged[index]) {
            for key in ["resetsAt", "windowDurationMins"] {
                if window.get(key).is_none_or(Value::is_null)
                    && let Some(kept) = existing.get(key).filter(|value| !value.is_null())
                {
                    next[key] = kept.clone();
                }
            }
        }
        match position {
            Some(index) if window_equals(&merged[index], &next) => {}
            Some(index) => {
                merged[index] = next;
                changed = true;
            }
            None => {
                merged.push(next);
                changed = true;
            }
        }
    }
    if !changed && previous.is_some() {
        return None;
    }
    let mut limits = make_usage_limits(checked_at, merged);
    if let Some(previous) = previous {
        if let Some(credits) = previous
            .get("resetCredits")
            .filter(|credits| !credits.is_null())
        {
            limits["resetCredits"] = credits.clone();
        }
        if previous["zeroSpendCap"] == true {
            limits["zeroSpendCap"] = json!(true);
        }
        if is_unavailable(previous) {
            limits["unavailable"] = previous["unavailable"].clone();
        }
    } else {
        limits["unavailable"] = json!({ "reason": "probeFailed" });
    }
    Some(limits)
}

/// `usageWindowEquals`: the fields a window shows, an absent list and an absent time alike.
fn window_equals(left: &Value, right: &Value) -> bool {
    let field = |window: &Value, key: &str| window.get(key).cloned().unwrap_or(Value::Null);
    [
        "id",
        "kind",
        "label",
        "usedPercent",
        "modelIds",
        "providerIds",
        "resetsAt",
        "windowDurationMins",
    ]
    .iter()
    .all(|key| {
        let (left, right) = (field(left, key), field(right, key));
        match (left.as_f64(), right.as_f64()) {
            (Some(left), Some(right)) => left == right,
            _ => left == right,
        }
    })
}

/// `resolveUsageLimitsAfterProbe`: what a check keeps of the reading published before it.
///
/// A failed read over a good reading keeps the good one. When both are good and the published
/// one is newer (a session pushed it while the check ran), the check's other fields stay with
/// the published windows and time.
pub fn resolve_after_probe(published: Option<&Value>, probed: Option<&Value>) -> Option<Value> {
    if let (Some(published), Some(probed)) = (published, probed) {
        if unavailable_reason(probed) == Some("probeFailed") && !is_unavailable(published) {
            return Some(published.clone());
        }
        let millis = |limits: &Value| {
            limits["checkedAt"]
                .as_str()
                .and_then(tern_server_wire::time::parse_millis)
        };
        if !is_unavailable(published)
            && !is_unavailable(probed)
            && millis(published) > millis(probed)
        {
            let mut kept = probed.clone();
            kept["checkedAt"] = published["checkedAt"].clone();
            kept["windows"] = published["windows"].clone();
            if let Some(kept) = kept.as_object_mut() {
                // The newer windows can come from a session that did not identify its account.
                kept.shift_remove("accountVerified");
                if let Some(verified) = published.get("accountVerified") {
                    kept.insert("accountVerified".into(), verified.clone());
                }
            }
            return Some(kept);
        }
    }
    probed.cloned()
}

/// Whether the check that answered `checked` could not read the limits: the read failed or had no
/// window in it, or the whole check failed. An account without limits, or one whose sign-in or
/// leave to read them is missing, was not refused anything.
pub fn read_failed(checked: &Value) -> bool {
    if checked["enabled"] != true
        || checked["installed"] == false
        || checked["auth"]["status"] == "unauthenticated"
    {
        return false;
    }
    let Some(limits) = limits_of(checked) else {
        return checked["status"] != "ready";
    };
    match unavailable_reason(limits) {
        Some(reason) => reason == Unavailable::ProbeFailed.reason(),
        None => {
            limits["needsUsageAccess"] != true
                && limits["windows"].as_array().is_none_or(Vec::is_empty)
        }
    }
}

/// A usage report a session pushes (`ProviderUsageLimitsReport`): its windows, when it read
/// them, the plan it names, and whether it is a full reading.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub windows: Vec<Value>,
    pub checked_at: String,
    pub auth_label: Option<String>,
    pub complete: bool,
}

impl Report {
    /// The report as JSON carries it: `{windows, checkedAt, authLabel?, complete?}`.
    pub fn from_value(value: &Value) -> Option<Self> {
        Some(Self {
            windows: value.get("windows")?.as_array()?.clone(),
            checked_at: value.get("checkedAt")?.as_str()?.to_owned(),
            auth_label: value
                .get("authLabel")
                .and_then(Value::as_str)
                .map(str::to_owned),
            complete: value.get("complete") == Some(&Value::Bool(true)),
        })
    }
}

/// The usage limits a snapshot carries, or none.
pub fn limits_of(snapshot: &Value) -> Option<&Value> {
    snapshot
        .get("usageLimits")
        .filter(|limits| !limits.is_null())
}

/// `withUsageLimits`: the snapshot with `limits`, or without the field.
pub fn set_limits(snapshot: &mut Value, limits: Option<Value>) {
    let Some(object) = snapshot.as_object_mut() else {
        return;
    };
    match limits {
        Some(limits) => {
            object.insert("usageLimits".into(), limits);
        }
        None => {
            object.shift_remove("usageLimits");
        }
    }
}

/// The soonest `resetsAt` of `limits` that is after `now_millis`, in milliseconds.
pub fn next_reset(limits: &Value, now_millis: i64) -> Option<i64> {
    limits["windows"]
        .as_array()?
        .iter()
        .filter_map(|window| window["resetsAt"].as_str())
        .filter_map(tern_server_wire::time::parse_millis)
        .filter(|reset| *reset > now_millis)
        .min()
}

#[cfg(test)]
mod tests;
