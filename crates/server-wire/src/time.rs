//! Times as upstream writes and reads them.

use jiff::{SignedDuration, Timestamp, civil};

const ISO: &str = "%Y-%m-%dT%H:%M:%S%.3fZ";

/// What milliseconds count from, in UTC.
const EPOCH: civil::DateTime = civil::date(1970, 1, 1).at(0, 0, 0, 0);

/// Upstream's `DateTime.formatIso`: UTC with milliseconds.
pub fn format_iso(time: Timestamp) -> String {
    time.strftime(ISO).to_string()
}

/// `DateTime.make(text)` as milliseconds: an ISO 8601 time. Upstream also takes what
/// `new Date(text)` takes; tern sends ISO times only.
pub fn parse_millis(text: &str) -> Option<i64> {
    match text.parse::<Timestamp>() {
        Ok(time) => Some(time.as_millisecond()),
        Err(_) => last_day_millis(text),
    }
}

/// [`parse_millis`] for the last day of year 9999, which a `Timestamp` ends 26 hours short of
/// and JavaScript reads. A snooze without end wakes then, at `9999-12-31T23:59:59.000Z`.
fn last_day_millis(text: &str) -> Option<i64> {
    let time: civil::DateTime = text.strip_suffix('Z')?.parse().ok()?;
    let millis = i64::try_from(time.duration_since(EPOCH).as_millis()).ok()?;
    (millis > Timestamp::MAX.as_millisecond()).then_some(millis)
}

/// A time as `toISOString` writes it.
pub fn iso(millis: i64) -> String {
    match Timestamp::from_millisecond(millis) {
        Ok(time) => format_iso(time),
        // The last day `parse_millis` reads. Past year 9999 there is nothing to write.
        Err(_) => EPOCH
            .checked_add(SignedDuration::from_millis(millis))
            .unwrap_or(EPOCH)
            .strftime(ISO)
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_utc_with_milliseconds() {
        let time: Timestamp = "2026-12-02T01:02:03.4567Z".parse().unwrap();
        assert_eq!(format_iso(time), "2026-12-02T01:02:03.456Z");
    }

    #[test]
    fn a_time_reads_and_writes_back_unchanged_up_to_the_end_of_year_9999() {
        for (text, millis) in [
            ("1970-01-01T00:00:00.000Z", 0),
            ("2026-12-02T01:02:03.456Z", 1_796_173_323_456),
            // The last millisecond a `Timestamp` holds, and the one after it.
            ("9999-12-30T22:00:00.999Z", 253_402_207_200_999),
            ("9999-12-30T22:00:01.000Z", 253_402_207_201_000),
            // A snooze without end.
            ("9999-12-31T23:59:59.000Z", 253_402_300_799_000),
            ("9999-12-31T23:59:59.999Z", 253_402_300_799_999),
        ] {
            assert_eq!(parse_millis(text), Some(millis), "{text}");
            assert_eq!(iso(millis), text);
        }
        assert_eq!(iso(253_402_300_800_000), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn text_that_names_no_time_does_not_read() {
        for text in [
            "",
            "Z",
            "yesterday",
            "2026-12-02",
            "2026-12-02Z",
            "2026-12-02T01:02:03.456",
            "2026-12-02T01:02:03.456+09:00Z",
            "9999-12-31T23:59:59.000",
            "9999-12-32T00:00:00.000Z",
        ] {
            assert_eq!(parse_millis(text), None, "{text}");
        }
    }
}
