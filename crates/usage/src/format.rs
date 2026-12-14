//! How the page writes its numbers, days and hours, as upstream's
//! `usageFormat.ts` does in en-US, with Korean dates and hours.

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use tern_l10n::Locale;
use tern_protocol::usage::UsageSummaryInput;

use crate::period::{self, Slot};

const SUFFIXES: [&str; 4] = ["K", "M", "B", "T"];

/// A token count, short: "999", "1.2K", "34.5M", "120B". The unit is chosen
/// after rounding, so 999,999 reads "1M" rather than "1000K".
pub fn tokens(value: u64) -> String {
    if value < 1_000 {
        return value.to_string();
    }
    let mut scaled = value as f64 / 1_000.0;
    let mut unit = 0;
    while trim(scaled).parse::<f64>().unwrap_or(0.0) >= 1_000.0 && unit < SUFFIXES.len() - 1 {
        scaled /= 1_000.0;
        unit += 1;
    }
    format!("{}{}", trim(scaled), SUFFIXES[unit])
}

/// Two decimals under 10, one under 100, none above, without trailing zeros.
fn trim(value: f64) -> String {
    let digits = if value >= 100.0 {
        0
    } else if value >= 10.0 {
        1
    } else {
        2
    };
    let text = format!("{value:.digits$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

/// A whole count with thousands separators: "12,345".
pub fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// US dollars to the cent with thousands separators, as upstream's
/// `formatUsd` writes them in English: "$1,234.56". Korean writes them the
/// same way.
pub fn usd(value: f64) -> String {
    let value = if value.is_finite() { value } else { 0.0 };
    let cents = (value.abs() * 100.0).round() as u64;
    let sign = if value < 0.0 && cents > 0 { "-" } else { "" };
    format!("{sign}${}.{:02}", count(cents / 100), cents % 100)
}

/// A share as a percent with one decimal, as upstream's `formatPercent`: a
/// share above zero never reads 0% and one short of the whole never 100%.
pub fn percent(share: f64) -> String {
    let percent = share * 100.0;
    if percent > 0.0 && percent < 0.1 {
        return "<0.1%".into();
    }
    if percent < 100.0 && percent > 99.9 {
        return ">99.9%".into();
    }
    format!("{percent:.1}%")
}

/// A time to wait, short, as upstream's `formatDuration`: "2d 3h", "3h 5m"
/// or "5m" in English, "2일 3시간", "3시간 5분" or "5분" in Korean.
pub fn duration(millis: i64, locale: Locale) -> String {
    let minutes = millis.max(0) / 60_000;
    let (days, hours, minutes) = (minutes / 1_440, minutes % 1_440 / 60, minutes % 60);
    match (locale, days > 0, hours > 0) {
        (Locale::English, true, _) => format!("{days}d {hours}h"),
        (Locale::English, false, true) => format!("{hours}h {minutes}m"),
        (Locale::English, false, false) => format!("{minutes}m"),
        (Locale::Korean, true, _) => format!("{days}일 {hours}시간"),
        (Locale::Korean, false, true) => format!("{hours}시간 {minutes}분"),
        (Locale::Korean, false, false) => format!("{minutes}분"),
    }
}

/// A day or an hour, short: "Dec 12" or "12월 12일", "3 PM" or "오후 3시".
pub fn slot(slot: Slot, zone: &TimeZone, locale: Locale) -> String {
    match slot {
        Slot::Day(day) => match locale {
            Locale::English => day.strftime("%b %-d").to_string(),
            Locale::Korean => format!("{}월 {}일", day.month(), day.day()),
        },
        Slot::Hour(at) => {
            let label = hour(at, zone, locale);
            match repeated_hour_zone(at, zone) {
                Some(name) => format!("{label} {name}"),
                None => label,
            }
        }
    }
}

/// Compare the rolling buckets on either side, even at the window edges.
/// A half-hour rollback can repeat the displayed hour at some start
/// minutes but not others.
fn repeated_hour_zone(at: Timestamp, zone: &TimeZone) -> Option<String> {
    let local = zone.to_datetime(at);
    for hours in [-1, 1] {
        let Ok(other) = at.checked_add(SignedDuration::from_hours(hours)) else {
            continue;
        };
        let neighbor = zone.to_datetime(other);
        if local.date() == neighbor.date() && local.hour() == neighbor.hour() {
            let info = zone.to_offset_info(at);
            let name = info.abbreviation();
            // Some zones use numeric abbreviations or keep the same
            // abbreviation on both sides of a change.
            if name.starts_with(['+', '-']) || name == zone.to_offset_info(other).abbreviation() {
                let offset = at.to_zoned_datetime(zone.clone());
                return Some(format!("UTC{}", offset.strftime("%:z")));
            }
            return Some(name.to_owned());
        }
    }
    None
}

/// The hour `at` starts, in `zone`: "3 PM" or "오후 3시". A window can
/// start between whole hours, but its labels name the hour.
fn hour(at: Timestamp, zone: &TimeZone, locale: Locale) -> String {
    let at = at.to_zoned_datetime(zone.clone());
    match locale {
        Locale::English => at.strftime("%-I %p").to_string(),
        Locale::Korean => {
            let half = if at.hour() < 12 { "오전" } else { "오후" };
            format!("{half} {}시", at.strftime("%-I"))
        }
    }
}

/// A day and hour: "Dec 11, 3 PM" or "12월 11일 오후 3시".
fn day_and_hour(at: Timestamp, zone: &TimeZone, locale: Locale) -> String {
    let day = Slot::Day(at.to_zoned_datetime(zone.clone()).date());
    let separator = match locale {
        Locale::English => ", ",
        Locale::Korean => " ",
    };
    format!(
        "{}{separator}{}",
        slot(day, zone, locale),
        hour(at, zone, locale)
    )
}

/// The window an answer covers: "Nov 13 to Dec 12", or with hours for the
/// past day; "11월 13일 ~ 12월 12일" in Korean.
pub fn window(input: &UsageSummaryInput, zone: &TimeZone, locale: Locale) -> String {
    let parse = |at: &Option<String>| at.as_deref()?.parse::<Timestamp>().ok();
    let (start, end) = match (parse(&input.since_time), parse(&input.until_time)) {
        (Some(since), Some(until)) if period::is_hourly(input) => (
            day_and_hour(since, zone, locale),
            day_and_hour(until, zone, locale),
        ),
        _ => {
            let day = |text: &str| {
                text.parse()
                    .map(|day| slot(Slot::Day(day), zone, locale))
                    .unwrap_or_else(|_| text.to_owned())
            };
            (day(&input.since_day), day(&input.until_day))
        }
    };
    match locale {
        Locale::English => format!("{start} to {end}"),
        Locale::Korean => format!("{start} ~ {end}"),
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;
    use crate::period::Period;

    #[test]
    fn token_counts_read_short_and_round_into_the_next_unit() {
        assert_eq!(tokens(0), "0");
        assert_eq!(tokens(999), "999");
        assert_eq!(tokens(1_000), "1K");
        assert_eq!(tokens(1_234), "1.23K");
        assert_eq!(tokens(45_670), "45.7K");
        assert_eq!(tokens(999_999), "1M");
        assert_eq!(tokens(34_500_000), "34.5M");
        assert_eq!(tokens(120_000_000_000), "120B");
        assert_eq!(tokens(5_000_000_000_000_000), "5000T");
    }

    #[test]
    fn counts_and_percents() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1_234_567), "1,234,567");
        assert_eq!(percent(0.0), "0.0%");
        assert_eq!(percent(0.0004), "<0.1%");
        assert_eq!(percent(0.4567), "45.7%");
        assert_eq!(percent(0.9999), ">99.9%");
        assert_eq!(percent(1.0), "100.0%");
    }

    #[test]
    fn dollars_round_to_the_cent() {
        assert_eq!(usd(0.0), "$0.00");
        assert_eq!(usd(1234.567), "$1,234.57");
        assert_eq!(usd(0.004), "$0.00");
        assert_eq!(usd(1_000_000.0), "$1,000,000.00");
        assert_eq!(usd(-2.5), "-$2.50");
        // Half a cent below zero rounds to zero, without a sign.
        assert_eq!(usd(-0.004), "$0.00");
        assert_eq!(usd(f64::NAN), "$0.00");
    }

    #[test]
    fn repeated_hours_name_the_zone_in_both_languages() {
        let zone = TimeZone::get("America/New_York").unwrap();
        for (utc, english, korean) in [
            ("04", "12 AM", "오전 12시"),
            ("05", "1 AM EDT", "오전 1시 EDT"),
            ("06", "1 AM EST", "오전 1시 EST"),
            ("07", "2 AM", "오전 2시"),
        ] {
            let hour = Slot::Hour(format!("2026-11-01T{utc}:17:00Z").parse().unwrap());
            assert_eq!(slot(hour, &zone, Locale::English), english);
            assert_eq!(slot(hour, &zone, Locale::Korean), korean);
        }
    }

    #[test]
    fn half_hour_rollback_only_marks_buckets_with_matching_wall_hours() {
        let zone = TimeZone::get("Australia/Lord_Howe").unwrap();
        for (utc, expected) in [
            ("14:13", "1 AM UTC+11:00"),
            ("15:13", "1 AM UTC+10:30"),
            ("14:43", "1 AM"),
            ("15:43", "2 AM"),
        ] {
            let hour = Slot::Hour(format!("2026-04-04T{utc}:00Z").parse().unwrap());
            assert_eq!(slot(hour, &zone, Locale::English), expected);
        }
    }

    #[test]
    fn days_and_hours_in_each_language() {
        let zone = TimeZone::get("Asia/Seoul").unwrap();
        let day = Slot::Day(date(2026, 12, 2));
        assert_eq!(slot(day, &zone, Locale::English), "Dec 2");
        assert_eq!(slot(day, &zone, Locale::Korean), "12월 2일");
        let hour = Slot::Hour("2026-12-12T06:04:00Z".parse().unwrap());
        assert_eq!(slot(hour, &zone, Locale::English), "3 PM");
        assert_eq!(slot(hour, &zone, Locale::Korean), "오후 3시");

        let now: Timestamp = "2026-12-12T06:04:00Z".parse().unwrap();
        let month = period::window(Period::Month, now, &zone, "Asia/Seoul");
        assert_eq!(window(&month, &zone, Locale::English), "Nov 13 to Dec 12");
        assert_eq!(
            window(&month, &zone, Locale::Korean),
            "11월 13일 ~ 12월 12일"
        );
        let past_day = period::window(Period::Day, now, &zone, "Asia/Seoul");
        assert_eq!(
            window(&past_day, &zone, Locale::English),
            "Dec 11, 3 PM to Dec 12, 3 PM"
        );
        assert_eq!(
            window(&past_day, &zone, Locale::Korean),
            "12월 11일 오후 3시 ~ 12월 12일 오후 3시"
        );
    }
}
