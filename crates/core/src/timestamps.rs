//! Times as the conversation and the lists show them.
//!
//! Ported from `formatDayAwareTimestamp` in
//! `upstream/apps/web/src/timestampFormat.ts`, in its en-US form and a
//! Korean one.

use std::time::Duration;

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};

use tern_l10n::Locale;

/// The time of day on a 12-hour clock: "2:04 PM", or "오후 2:04".
pub fn clock(at: &ZonedDateTime, locale: Locale) -> String {
    match locale {
        Locale::English => at.strftime("%-I:%M %p").to_string(),
        Locale::Korean => {
            let half = if at.hour() < 12 { "오전" } else { "오후" };
            format!("{half} {}", at.strftime("%-I:%M"))
        }
    }
}

/// `at`, an ISO 8601 time, as the time of day when it is today in `zone`,
/// "yesterday at" that time, or the date and time before that. The year shows
/// only when it is not this year's. `None` when `at` does not parse.
pub fn day_aware(at: &str, now: Timestamp, zone: &TimeZone, locale: Locale) -> Option<String> {
    let at = at.parse::<Timestamp>().ok()?;
    let [at, now] = [at, now].map(|time| time.to_zoned_datetime(zone.clone()));
    Some(day_aware_at(&at, &now, locale))
}

/// The same of two times by the clocks of where they show. A page has the offset of each from
/// its browser, which knows the time zones, so the module goes without their table.
pub fn day_aware_at(at: &ZonedDateTime, now: &ZonedDateTime, locale: Locale) -> String {
    let time = clock(at, locale);
    let days = (now.date() - at.date()).get_days();
    let (month, day, year) = (at.month(), at.day(), at.year());
    match locale {
        Locale::English if days <= 0 => time,
        Locale::English if days == 1 => format!("yesterday at {time}"),
        Locale::English if year == now.year() => format!("{month}/{day} {time}"),
        Locale::English => format!("{month}/{day}/{year} {time}"),
        Locale::Korean if days <= 0 => time,
        Locale::Korean if days == 1 => format!("어제 {time}"),
        Locale::Korean if year == now.year() => format!("{month}월 {day}일 {time}"),
        Locale::Korean => format!("{year}년 {month}월 {day}일 {time}"),
    }
}

/// `at`, a time to come, as a sentence says when something happens then:
/// "at 4:49 AM" today in `zone`, "tomorrow at 4:49 AM", or "on 12/5 at
/// 4:49 AM" after that. In Korean, "오전 4:49", "내일 오전 4:49" or
/// "12월 5일 오전 4:49", which the sentence follows with "에".
pub fn ahead(at: Timestamp, now: Timestamp, zone: &TimeZone, locale: Locale) -> String {
    let at = at.to_zoned_datetime(zone.clone());
    let now = now.to_zoned_datetime(zone.clone());
    let time = clock(&at, locale);
    let days = (at.date() - now.date()).get_days();
    let (month, day, year) = (at.month(), at.day(), at.year());
    match locale {
        Locale::English if days <= 0 => format!("at {time}"),
        Locale::English if days == 1 => format!("tomorrow at {time}"),
        Locale::English if year == now.year() => format!("on {month}/{day} at {time}"),
        Locale::English => format!("on {month}/{day}/{year} at {time}"),
        Locale::Korean if days <= 0 => time,
        Locale::Korean if days == 1 => format!("내일 {time}"),
        Locale::Korean if year == now.year() => format!("{month}월 {day}일 {time}"),
        Locale::Korean => format!("{year}년 {month}월 {day}일 {time}"),
    }
}

/// `at`, an ISO 8601 time, as a label shows a time to come: the time of
/// day when it is today in `zone`, "tomorrow at" that time, or the date and
/// time after that. A time already past reads as [`day_aware`] does. `None`
/// when `at` does not parse.
///
/// Ported from `formatUpcomingTimestamp` in
/// `upstream/apps/web/src/timestampFormat.ts`.
pub fn upcoming(at: &str, now: Timestamp, zone: &TimeZone, locale: Locale) -> Option<String> {
    let parsed = at
        .parse::<Timestamp>()
        .ok()?
        .to_zoned_datetime(zone.clone());
    let today = now.to_zoned_datetime(zone.clone());
    let days = (parsed.date() - today.date()).get_days();
    if days < 0 {
        return day_aware(at, now, zone, locale);
    }
    let time = clock(&parsed, locale);
    let (month, day, year) = (parsed.month(), parsed.day(), parsed.year());
    Some(match locale {
        _ if days == 0 => time,
        Locale::English if days == 1 => format!("tomorrow at {time}"),
        Locale::English if year == today.year() => format!("{month}/{day} {time}"),
        Locale::English => format!("{month}/{day}/{year} {time}"),
        Locale::Korean if days == 1 => format!("내일 {time}"),
        Locale::Korean if year == today.year() => format!("{month}월 {day}일 {time}"),
        Locale::Korean => format!("{year}년 {month}월 {day}일 {time}"),
    })
}

/// [`upcoming`] from now, in the system's time zone.
pub fn upcoming_now(at: &str, locale: Locale) -> Option<String> {
    upcoming(at, Timestamp::now(), &TimeZone::system(), locale)
}

/// [`ahead`] from now, in the system's time zone.
pub fn ahead_now(at: Timestamp, locale: Locale) -> String {
    ahead(at, Timestamp::now(), &TimeZone::system(), locale)
}

/// [`day_aware`] for now, in the system's time zone.
pub fn day_aware_now(at: &str, locale: Locale) -> Option<String> {
    day_aware(at, Timestamp::now(), &TimeZone::system(), locale)
}

/// How long ago something happened, rounded down to the largest unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ago {
    /// Under a minute ago, or in the future, as a clock a little ahead puts it.
    Now,
    Minutes(i64),
    Hours(i64),
    Days(i64),
}

impl Ago {
    pub fn between(at: Timestamp, now: Timestamp) -> Self {
        let seconds = now.duration_since(at).as_secs();
        if seconds < 60 {
            Self::Now
        } else if seconds < 60 * 60 {
            Self::Minutes(seconds / 60)
        } else if seconds < 24 * 60 * 60 {
            Self::Hours(seconds / 3600)
        } else {
            Self::Days(seconds / 86_400)
        }
    }
}

/// How long work has gone on, in the largest unit that fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elapsed {
    Seconds(i64),
    Minutes(i64),
    HoursMinutes(i64, i64),
}

impl Elapsed {
    /// The time from `since` to `now`, never below zero.
    pub fn between(since: Timestamp, now: Timestamp) -> Self {
        let seconds = now.duration_since(since).as_secs().max(0);
        if seconds < 60 {
            Self::Seconds(seconds)
        } else if seconds < 60 * 60 {
            Self::Minutes(seconds / 60)
        } else {
            Self::HoursMinutes(seconds / 3600, seconds % 3600 / 60)
        }
    }

    /// How long after `now` the time from `since` reads differently: at its
    /// next second within the first minute, and at its next minute after that.
    pub fn until_next(since: Timestamp, now: Timestamp) -> Duration {
        let gone = now.duration_since(since);
        // It reads zero until a second after `since`, which a clock a little
        // ahead puts in the future.
        let Ok(gone) = Duration::try_from(gone) else {
            return gone.unsigned_abs() + Duration::from_secs(1);
        };
        let unit = if gone.as_secs() < 60 { 1 } else { 60 };
        Duration::from_secs(gone.as_secs() / unit * unit + unit) - gone
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(at: &str, now: &str) -> Option<String> {
        let zone = TimeZone::get("Asia/Seoul").unwrap();
        day_aware(at, now.parse().unwrap(), &zone, Locale::English)
    }

    #[test]
    fn today_shows_the_time_in_the_local_zone() {
        // 23:30 UTC on the 29th is 08:30 on the 30th in Seoul.
        assert_eq!(
            shown("2026-11-29T23:30:00Z", "2026-11-30T03:00:00Z"),
            Some("8:30 AM".into())
        );
    }

    #[test]
    fn a_time_to_come_names_its_day_only_after_today() {
        let zone = TimeZone::get("Asia/Seoul").unwrap();
        let now = "2026-11-30T03:00:00Z".parse().unwrap();
        let shown = |at: &str| upcoming(at, now, &zone, Locale::English);
        assert_eq!(shown("2026-11-30T05:04:00Z"), Some("2:04 PM".into()));
        assert_eq!(
            shown("2026-12-01T05:04:00Z"),
            Some("tomorrow at 2:04 PM".into())
        );
        assert_eq!(shown("2026-12-03T05:04:00Z"), Some("12/3 2:04 PM".into()));
        // One already past reads as a past time does.
        assert_eq!(
            shown("2026-11-29T05:04:00Z"),
            Some("yesterday at 2:04 PM".into())
        );
    }

    #[test]
    fn the_day_before_is_yesterday() {
        assert_eq!(
            shown("2026-11-29T05:04:00Z", "2026-11-30T03:00:00Z"),
            Some("yesterday at 2:04 PM".into())
        );
    }

    #[test]
    fn older_days_show_the_date_and_other_years_the_year() {
        assert_eq!(
            shown("2026-11-20T05:04:00Z", "2026-11-30T03:00:00Z"),
            Some("11/20 2:04 PM".into())
        );
        assert_eq!(
            shown("2025-12-31T05:04:00Z", "2026-11-30T03:00:00Z"),
            Some("12/31/2025 2:04 PM".into())
        );
    }

    #[test]
    fn korean_puts_the_half_of_the_day_first_and_names_the_units() {
        let zone = TimeZone::get("Asia/Seoul").unwrap();
        let now = "2026-11-30T03:00:00Z".parse().unwrap();
        let shown = |at| day_aware(at, now, &zone, Locale::Korean);
        assert_eq!(shown("2026-11-29T23:30:00Z"), Some("오전 8:30".into()));
        assert_eq!(shown("2026-11-29T05:04:00Z"), Some("어제 오후 2:04".into()));
        assert_eq!(
            shown("2026-11-20T05:04:00Z"),
            Some("11월 20일 오후 2:04".into())
        );
        assert_eq!(
            shown("2025-12-31T05:04:00Z"),
            Some("2025년 12월 31일 오후 2:04".into())
        );
    }

    #[test]
    fn a_time_to_come_says_today_tomorrow_or_the_date() {
        let zone = TimeZone::get("Asia/Seoul").unwrap();
        // Noon on 11/30 in Seoul.
        let now = "2026-11-30T03:00:00Z".parse().unwrap();
        let said = |at: &str, locale| ahead(at.parse().unwrap(), now, &zone, locale);
        assert_eq!(said("2026-11-30T05:49:00Z", Locale::Korean), "오후 2:49");
        assert_eq!(said("2026-11-30T05:49:00Z", Locale::English), "at 2:49 PM");
        assert_eq!(
            said("2026-11-30T19:49:00Z", Locale::Korean),
            "내일 오전 4:49"
        );
        assert_eq!(
            said("2026-11-30T19:49:00Z", Locale::English),
            "tomorrow at 4:49 AM"
        );
        assert_eq!(
            said("2026-12-04T05:04:00Z", Locale::Korean),
            "12월 4일 오후 2:04"
        );
        assert_eq!(
            said("2026-12-04T05:04:00Z", Locale::English),
            "on 12/4 at 2:04 PM"
        );
    }

    #[test]
    fn an_unreadable_time_shows_nothing() {
        assert_eq!(shown("soon", "2026-11-30T03:00:00Z"), None);
    }

    #[test]
    fn relative_time_rounds_down_to_minutes_hours_and_days() {
        let at = |text: &str| -> Timestamp { text.parse().unwrap() };
        let now = at("2026-11-30T03:00:00Z");
        let ago = |seconds: i64| Ago::between(now - jiff::SignedDuration::from_secs(seconds), now);
        assert_eq!(ago(-30), Ago::Now);
        assert_eq!(ago(59), Ago::Now);
        assert_eq!(ago(60), Ago::Minutes(1));
        assert_eq!(ago(3599), Ago::Minutes(59));
        assert_eq!(ago(3 * 3600 + 59 * 60), Ago::Hours(3));
        assert_eq!(ago(20 * 3600), Ago::Hours(20));
        assert_eq!(ago(24 * 3600), Ago::Days(1));
        assert_eq!(ago(9 * 86_400 + 3600), Ago::Days(9));
    }

    #[test]
    fn elapsed_time_reads_differently_at_its_next_unit() {
        let now: Timestamp = "2026-11-30T03:00:00Z".parse().unwrap();
        for millis in [-1500, 0, 1, 999, 58_200, 59_999, 60_000, 61_000, 3_725_400] {
            let since = now - jiff::SignedDuration::from_millis(millis);
            let shown = Elapsed::between(since, now);
            let next = now + Elapsed::until_next(since, now);
            assert_ne!(Elapsed::between(since, next), shown, "{millis}");
            let before = next - jiff::SignedDuration::from_millis(1);
            assert_eq!(Elapsed::between(since, before), shown, "{millis}");
        }
    }

    #[test]
    fn elapsed_time_counts_seconds_then_minutes_then_hours() {
        let start: Timestamp = "2026-11-30T03:00:00Z".parse().unwrap();
        let after = |seconds: i64| {
            Elapsed::between(start, start + jiff::SignedDuration::from_secs(seconds))
        };
        assert_eq!(after(0), Elapsed::Seconds(0));
        assert_eq!(after(14), Elapsed::Seconds(14));
        assert_eq!(after(59), Elapsed::Seconds(59));
        assert_eq!(after(60), Elapsed::Minutes(1));
        assert_eq!(after(3599), Elapsed::Minutes(59));
        assert_eq!(after(3600), Elapsed::HoursMinutes(1, 0));
        assert_eq!(after(2 * 3600 + 5 * 60 + 9), Elapsed::HoursMinutes(2, 5));
        // A server clock a little ahead does not count backwards.
        assert_eq!(after(-5), Elapsed::Seconds(0));
    }
}
