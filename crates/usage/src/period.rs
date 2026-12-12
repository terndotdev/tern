//! The periods the page offers and the window each asks the server for, as
//! upstream's `makeWindow`, `enumerateDays` and `enumerateHourStarts`.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan as _};
use tern_protocol::usage::{UsageResolution, UsageSummaryInput};

const HOUR: SignedDuration = SignedDuration::from_hours(1);

/// A period the page shows: the past 24 hours, by hour, or the last 7, 30
/// or 90 days, by day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Period {
    Day,
    #[default]
    Week,
    Month,
    Quarter,
}

impl Period {
    /// In the order the picker lists them.
    pub const ALL: [Self; 4] = [Self::Day, Self::Week, Self::Month, Self::Quarter];

    pub fn days(self) -> i64 {
        match self {
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
            Self::Quarter => 90,
        }
    }

    /// Whether the period is read by hour rather than by day.
    pub fn hourly(self) -> bool {
        self == Self::Day
    }
}

/// The zone the page cuts days in, and the IANA name the server takes for
/// it: the system's, or UTC when the system's has no IANA name.
pub fn zone() -> (TimeZone, String) {
    let system = TimeZone::system();
    match system.iana_name().map(str::to_owned) {
        Some(name) => (system, name),
        None => (TimeZone::UTC, "UTC".to_owned()),
    }
}

/// An instant as upstream's `toISOString` writes it, which the server's
/// hour starts also are.
pub fn iso(at: Timestamp) -> String {
    at.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// The window `period` asks for at `now` in `zone` (named `name`): the past
/// 24 hours up to the current minute, by hour, or the calendar days ending
/// today, by day. Days are counted on the calendar, so a day that daylight
/// saving shortens still counts once.
pub fn window(period: Period, now: Timestamp, zone: &TimeZone, name: &str) -> UsageSummaryInput {
    let day = |at: Timestamp| at.to_zoned_datetime(zone.clone()).date();
    let mut input = UsageSummaryInput {
        since_day: String::new(),
        until_day: day(now).to_string(),
        time_zone: name.to_owned(),
        resolution: Some(UsageResolution::Day),
        since_time: None,
        until_time: None,
        await_refresh: None,
        provisional: None,
        model_filter: None,
    };
    if period.hourly() {
        let until = Timestamp::from_second(now.as_second().div_euclid(60) * 60)
            .unwrap_or(Timestamp::UNIX_EPOCH);
        let since = until - SignedDuration::from_hours(24);
        input.since_day = day(since).to_string();
        input.until_day = day(until).to_string();
        input.resolution = Some(UsageResolution::Hour);
        input.since_time = Some(iso(since));
        input.until_time = Some(iso(until));
    } else {
        let until = day(now);
        let since = until
            .checked_sub((period.days() - 1).days())
            .unwrap_or(until);
        input.since_day = since.to_string();
    }
    input
}

/// A day or an hour of a window: a column of the chart and a row of the day
/// table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Slot {
    Day(Date),
    /// The hour's start.
    Hour(Timestamp),
}

/// Whether `input` asks by hour.
pub fn is_hourly(input: &UsageSummaryInput) -> bool {
    input.resolution == Some(UsageResolution::Hour)
}

/// Every day of `input`, or every hour of an hourly one, oldest first. A
/// window that does not parse or runs backwards has none.
pub fn slots(input: &UsageSummaryInput) -> Vec<Slot> {
    if is_hourly(input) {
        let parse = |at: &Option<String>| at.as_deref()?.parse::<Timestamp>().ok();
        let (Some(since), Some(until)) = (parse(&input.since_time), parse(&input.until_time))
        else {
            return Vec::new();
        };
        let mut slots = Vec::new();
        let mut cursor = since;
        while cursor < until {
            slots.push(Slot::Hour(cursor));
            cursor += HOUR;
        }
        return slots;
    }
    let (Ok(since), Ok(until)) = (
        input.since_day.parse::<Date>(),
        input.until_day.parse::<Date>(),
    ) else {
        return Vec::new();
    };
    let mut slots = Vec::new();
    let mut cursor = since;
    while cursor <= until {
        slots.push(Slot::Day(cursor));
        match cursor.tomorrow() {
            Ok(next) => cursor = next,
            Err(_) => break,
        }
    }
    slots
}

/// The slot a bucket of an answer to `input` falls in: its hour in an
/// hourly answer, else its day.
pub fn slot_of(input: &UsageSummaryInput, day: &str, hour_start: Option<&str>) -> Option<Slot> {
    if is_hourly(input) {
        return hour_start?.parse::<Timestamp>().ok().map(Slot::Hour);
    }
    day.parse::<Date>().ok().map(Slot::Day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seoul() -> TimeZone {
        TimeZone::get("Asia/Seoul").expect("the zone database has Seoul")
    }

    #[test]
    fn the_default_window_counts_seven_calendar_days_ending_today_in_the_zone() {
        // 23:30 UTC on Dec 11 is Dec 12 in Seoul.
        let now: Timestamp = "2026-12-11T23:30:00Z".parse().unwrap();
        assert_eq!(Period::default(), Period::Week);
        let input = window(Period::default(), now, &seoul(), "Asia/Seoul");
        assert_eq!(input.since_day, "2026-12-06");
        assert_eq!(input.until_day, "2026-12-12");
        assert_eq!(input.time_zone, "Asia/Seoul");
        assert_eq!(input.resolution, Some(UsageResolution::Day));
        assert_eq!(input.since_time, None);
        assert_eq!(slots(&input).len(), 7);

        let month = window(Period::Month, now, &seoul(), "Asia/Seoul");
        assert_eq!(month.since_day, "2026-11-13");
        assert_eq!(slots(&month).len(), 30);

        let quarter = window(Period::Quarter, now, &seoul(), "Asia/Seoul");
        assert_eq!(quarter.since_day, "2026-09-14");
        assert_eq!(slots(&quarter).len(), 90);
    }

    #[test]
    fn a_daily_window_across_daylight_saving_keeps_every_day() {
        let zone = TimeZone::get("America/New_York").unwrap();
        // Nov 1 2026 is 25 hours long in New York.
        let now: Timestamp = "2026-11-03T15:00:00Z".parse().unwrap();
        let input = window(Period::Week, now, &zone, "America/New_York");
        assert_eq!(input.since_day, "2026-10-28");
        assert_eq!(input.until_day, "2026-11-03");
        assert_eq!(slots(&input).len(), 7);
    }

    #[test]
    fn the_past_day_is_24_hours_up_to_the_minute_by_hour() {
        let now: Timestamp = "2026-12-12T03:04:59.700Z".parse().unwrap();
        let input = window(Period::Day, now, &seoul(), "Asia/Seoul");
        assert_eq!(input.resolution, Some(UsageResolution::Hour));
        assert_eq!(
            input.since_time.as_deref(),
            Some("2026-12-11T03:04:00.000Z")
        );
        assert_eq!(
            input.until_time.as_deref(),
            Some("2026-12-12T03:04:00.000Z")
        );
        assert_eq!(input.since_day, "2026-12-11");
        assert_eq!(input.until_day, "2026-12-12");

        let hours = slots(&input);
        assert_eq!(hours.len(), 24);
        assert_eq!(
            hours[1],
            Slot::Hour("2026-12-11T04:04:00Z".parse().unwrap())
        );
        // The server's hour starts land on the same slots.
        assert_eq!(
            slot_of(&input, "2026-12-11", Some("2026-12-11T04:04:00.000Z")),
            Some(hours[1])
        );
    }

    #[test]
    fn a_window_that_does_not_parse_has_no_slots() {
        let now: Timestamp = "2026-12-12T03:04:00Z".parse().unwrap();
        let mut input = window(Period::Week, now, &TimeZone::UTC, "UTC");
        input.since_day = "2026-12-13".into();
        assert!(slots(&input).is_empty());
        input.since_day = "soon".into();
        assert!(slots(&input).is_empty());
        assert_eq!(slot_of(&input, "not a day", None), None);
    }
}
