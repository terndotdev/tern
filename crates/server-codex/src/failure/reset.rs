//! When a usage limit resets (`codexUsageLimitResetAt` and `codexMessageResetAt` of
//! `codexUsageLimits.ts`).

use std::collections::HashMap;
use std::sync::LazyLock;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::account;

/// `failureResetAt`: puts the reset of a usage limit on `failure`, from the account's rate limit
/// snapshot, else from the failure's text, read against when Codex reported it.
pub(crate) fn set_reset_at(
    failure: &mut Map<String, Value>,
    snapshot: Option<&Value>,
    failed_at: Timestamp,
    zone: &TimeZone,
) {
    if !super::awaits_reset(failure) {
        return;
    }
    let told = snapshot.and_then(|snapshot| snapshot_reset_at(snapshot, failed_at));
    let reset_at = told.or_else(|| {
        let message = failure.get("message")?.as_str()?;
        message_reset_at(message, failed_at, zone)
    });
    if let Some(reset_at) = reset_at {
        failure.insert("resetAt".to_owned(), json!(reset_at));
    }
}

/// All exhausted windows must reset before the turn can go on. A reset already past is of an
/// earlier limit, so the snapshot does not tell this one's.
fn snapshot_reset_at(snapshot: &Value, failed_at: Timestamp) -> Option<String> {
    let mut latest: Option<(Timestamp, String)> = None;
    for window in account::windows(snapshot.as_object()?) {
        if window["usedPercent"]
            .as_f64()
            .is_none_or(|used| used < 100.0)
        {
            continue;
        }
        let text = window["resetsAt"].as_str()?;
        let resets: Timestamp = text.parse().ok()?;
        if latest.as_ref().is_none_or(|(known, _)| resets > *known) {
            latest = Some((resets, text.to_owned()));
        }
    }
    latest
        .filter(|(resets, _)| *resets > failed_at)
        .map(|(_, text)| text)
}

#[expect(
    clippy::expect_used,
    reason = "the fixed short regex uses supported syntax"
)]
static RESET_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"[Tt]ry again at (?:([A-Z][a-z]{2}) ([0-9]{1,2})(?:st|nd|rd|th), ([0-9]{4}) )?([0-9]{1,2}):([0-9]{2}) ([AP]M)\.",
    )
    .expect("the pattern compiles")
});
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Codex writes the reset into its text in its own local time: "Try again at 3:37 PM." for today,
/// else "try again at Nov 11th, 2026 3:37 PM.". It is the only reset left when a proxy strips the
/// rate limit snapshot.
fn message_reset_at(message: &str, failed_at: Timestamp, zone: &TimeZone) -> Option<String> {
    let found = RESET_TEXT.captures(message)?;
    let part = |index: usize| found.get(index).map(|part| part.as_str());
    let date = match part(1) {
        Some(month) => {
            let month = MONTHS.iter().position(|known| *known == month)? + 1;
            Date::new(
                part(3)?.parse().ok()?,
                i8::try_from(month).ok()?,
                part(2)?.parse().ok()?,
            )
            .ok()?
        }
        None => failed_at.to_zoned_datetime(zone.clone()).date(),
    };
    let afternoon = if part(6)? == "PM" { 12 } else { 0 };
    let hour = part(4)?.parse::<i8>().ok()? % 12 + afternoon;
    let local = date.to_datetime(jiff::civil::Time::new(hour, part(5)?.parse().ok()?, 0, 0).ok()?);
    // The hour a clock change repeats takes its later instant, so a resume never fires early.
    let reset = zone.to_ambiguous_zoned_datetime(local).later().ok()?;
    // Codex drops the seconds, so the next minute is the first one past the reset.
    let reset = reset.timestamp().checked_add(1.minute()).ok()?;
    (reset > failed_at).then(|| format!("{reset:.3}"))
}

/// `codexTimeZone`: the zone Codex prints reset times in, its own `TZ`, else this machine's.
pub(crate) fn time_zone(environment: &HashMap<String, String>) -> TimeZone {
    environment
        .get("TZ")
        .map(|name| name.strip_prefix(':').unwrap_or(name))
        .filter(|name| !name.is_empty())
        .and_then(|name| TimeZone::get(name).ok())
        .unwrap_or_else(TimeZone::system)
}
