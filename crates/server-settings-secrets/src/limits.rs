//! Reading and checking the numbers a user can set (`tern_protocol::limits`). In an edited file one
//! over the range counts as the most there is, and one that cannot be read or is under it as the
//! default. A client is refused both.

use serde_json::{Value, json};
use tern_protocol::limits::{Limit, SETTLE_AFTER_DAYS};

pub const SETTLE: &str = "sidebarAutoSettleAfterDays";

/// After how many days a thread settles as `settings` have it, or `null` for never.
///
/// The server once took any number from the file. Of more days than it takes now, the default would
/// settle at once what was to stay for long, and close its terminals, so the most days stand for
/// them, and part of a day counts as a whole one.
pub fn settle_after(settings: &Value) -> Value {
    let days = &settings[SETTLE];
    if days.is_null() {
        return Value::Null;
    }
    let (least, most) = SETTLE_AFTER_DAYS.range.into_inner();
    let days = days.as_f64().filter(|days| *days >= f64::from(least));
    json!(days.map_or(SETTLE_AFTER_DAYS.default, |days| {
        days.ceil().min(f64::from(most)) as u32
    }))
}

/// The days a client asks for, `null` for never, or why it cannot be that.
pub fn checked_settle_after(days: &Value) -> Result<Value, String> {
    if days.is_null() || read(days, &SETTLE_AFTER_DAYS).is_some() {
        return Ok(days.clone());
    }
    let (least, most) = SETTLE_AFTER_DAYS.range.into_inner();
    Err(format!(
        "{SETTLE} must be a whole number from {least} to {most}, or null to turn it off"
    ))
}

fn read(value: &Value, limit: &Limit) -> Option<u32> {
    let number = u32::try_from(value.as_u64()?).ok()?;
    limit.range.contains(&number).then_some(number)
}
