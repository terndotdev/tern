//! A usage limit's reset time as `DateTime.formatIso(DateTime.makeUnsafe(text))` writes it,
//! when `Date.parse(text)` reads one.
//!
//! This reads the ECMAScript date time string format with V8's leniencies (a space or a lower
//! case `t` for `T`, a lower case `z`, `+HHmm` offsets, any number of fraction digits, a day of
//! month up to 31 that rolls into the next month), and RFC 2822 dates such as HTTP's
//! `Tue, 08 Dec 2026 10:00:00 GMT`. A text without an offset is UTC, as `makeUnsafe` reads it.
//! V8's other legacy forms, such as `Dec 8 2026`, are not read, so their reset time is left out.

/// Days from 1970-01-01 to the first of the month (proleptic Gregorian).
fn days_from_civil(year: i64, month: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// `(year, month, day)` of a day count from 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn digits(&mut self, count: usize) -> Option<i64> {
        let digits = self.bytes.get(self.at..self.at + count)?;
        if !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        self.at += count;
        Some(
            digits
                .iter()
                .fold(0, |value, digit| value * 10 + i64::from(digit - b'0')),
        )
    }

    fn eat(&mut self, byte: u8) -> bool {
        let found = self.bytes.get(self.at) == Some(&byte);
        if found {
            self.at += 1;
        }
        found
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }
}

const MAX_EPOCH_MILLIS: i64 = 8_640_000_000_000_000;

/// The epoch milliseconds `text` names.
fn epoch_millis(text: &str) -> Option<i64> {
    let mut reader = Reader {
        bytes: text.as_bytes(),
        at: 0,
    };
    let year = match reader.peek()? {
        sign @ (b'+' | b'-') => {
            reader.at += 1;
            let year = reader.digits(6)?;
            if sign == b'-' && year == 0 {
                return None;
            }
            if sign == b'-' { -year } else { year }
        }
        _ => reader.digits(4)?,
    };
    let (mut month, mut day) = (1, 1);
    let mut full_date = false;
    if reader.eat(b'-') {
        month = reader.digits(2)?;
        if reader.eat(b'-') {
            day = reader.digits(2)?;
            full_date = true;
        }
    }
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (mut hour, mut minute, mut second, mut millis) = (0, 0, 0, 0);
    let mut offset_minutes = 0;
    if matches!(reader.peek(), Some(b'T' | b't' | b' ')) {
        if !full_date {
            return None;
        }
        reader.at += 1;
        hour = reader.digits(2)?;
        if !reader.eat(b':') {
            return None;
        }
        minute = reader.digits(2)?;
        if reader.eat(b':') {
            second = reader.digits(2)?;
            if reader.eat(b'.') {
                let start = reader.at;
                while reader.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                    reader.at += 1;
                }
                let fraction = &text[start..reader.at];
                if fraction.is_empty() {
                    return None;
                }
                millis = format!("{fraction:0<3}")[..3].parse().ok()?;
            }
        }
        if hour > 24 || minute > 59 || second > 59 {
            return None;
        }
        if hour == 24 && (minute, second, millis) != (0, 0, 0) {
            return None;
        }
        match reader.peek() {
            Some(b'Z' | b'z') => reader.at += 1,
            Some(sign @ (b'+' | b'-')) => {
                reader.at += 1;
                let hours = reader.digits(2)?;
                reader.eat(b':');
                let minutes = reader.digits(2)?;
                if hours > 23 || minutes > 59 {
                    return None;
                }
                let offset = hours * 60 + minutes;
                offset_minutes = if sign == b'+' { offset } else { -offset };
            }
            _ => {}
        }
    }
    if reader.at != text.len() {
        return None;
    }
    let days = days_from_civil(year, month) + day - 1;
    let millis =
        ((days * 24 + hour) * 60 + minute - offset_minutes) * 60_000 + second * 1000 + millis;
    (millis.abs() <= MAX_EPOCH_MILLIS).then_some(millis)
}

/// `Date.prototype.toISOString`, for epoch milliseconds within a JavaScript date's range.
pub fn iso_string(millis: i64) -> String {
    let days = millis.div_euclid(86_400_000);
    let in_day = millis.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{year:06}")
    };
    format!(
        "{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1000 % 60,
        in_day % 1000
    )
}

/// An RFC 2822 date's epoch milliseconds.
fn rfc2822_millis(text: &str) -> Option<i64> {
    let zoned = jiff::fmt::rfc2822::parse(text).ok()?;
    Some(zoned.timestamp().as_millisecond())
}

/// The epoch milliseconds `DateTime.make(text)` reads, when `text` reads as a date.
pub fn date_millis(text: &str) -> Option<i64> {
    epoch_millis(text).or_else(|| rfc2822_millis(text))
}

/// The reset time as ISO text, when `text` reads as a date.
pub(super) fn format_reset_at(text: &str) -> Option<String> {
    date_millis(text).map(iso_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dates_as_v8_does_and_writes_them_as_to_iso_string() {
        for (text, expected) in [
            ("2026-12-08T10:00:00Z", Some("2026-12-08T10:00:00.000Z")),
            ("2026-12-08T10:00Z", Some("2026-12-08T10:00:00.000Z")),
            (
                "2026-12-08T10:00:00.1234Z",
                Some("2026-12-08T10:00:00.123Z"),
            ),
            ("2026-12-08T10:00:00.5Z", Some("2026-12-08T10:00:00.500Z")),
            ("2026-12-08 10:00:00Z", Some("2026-12-08T10:00:00.000Z")),
            ("2026-12-08t10:00:00z", Some("2026-12-08T10:00:00.000Z")),
            ("2026-12-08T24:00:00Z", Some("2026-12-09T00:00:00.000Z")),
            ("2026-12-08T10:00:00+0900", Some("2026-12-08T01:00:00.000Z")),
            (
                "2026-12-08T10:00:00+09:00",
                Some("2026-12-08T01:00:00.000Z"),
            ),
            (
                "2026-12-08T10:00:00+23:59",
                Some("2026-12-07T10:01:00.000Z"),
            ),
            ("+002026-12-08T10:00:00Z", Some("2026-12-08T10:00:00.000Z")),
            (
                "-000001-01-01T00:00:00Z",
                Some("-000001-01-01T00:00:00.000Z"),
            ),
            (
                "+275760-09-13T00:00:00Z",
                Some("+275760-09-13T00:00:00.000Z"),
            ),
            ("0000-01-01T00:00:00Z", Some("0000-01-01T00:00:00.000Z")),
            ("2026", Some("2026-01-01T00:00:00.000Z")),
            ("2026-12", Some("2026-12-01T00:00:00.000Z")),
            ("2026-02-30", Some("2026-03-02T00:00:00.000Z")),
            ("2026-04-31", Some("2026-05-01T00:00:00.000Z")),
            ("2026-12-08T10:00", Some("2026-12-08T10:00:00.000Z")),
            (
                "Tue, 08 Dec 2026 10:00:00 GMT",
                Some("2026-12-08T10:00:00.000Z"),
            ),
            (
                "Tue, 08 Dec 2026 19:00:00 +0900",
                Some("2026-12-08T10:00:00.000Z"),
            ),
            ("2026-02-32", None),
            ("2026-00-10", None),
            ("2026-13-01T00:00:00Z", None),
            ("2026-12-08T10:00:60Z", None),
            ("2026-12-08T24:01:00Z", None),
            ("2026-12-08T10Z", None),
            ("2026-12-08T1:00Z", None),
            ("2026-12-08T10:00:00+24:00", None),
            ("2026-12-08T10:00:00 +09:00", None),
            ("2026-12-08T10:00:00.Z", None),
            ("-000000-01-01T00:00:00Z", None),
            ("+275760-09-13T00:00:00.001Z", None),
            (" 2026-12-08T10:00:00Z", None),
            ("2026-12-08T10:00:00GMT", None),
        ] {
            assert_eq!(format_reset_at(text).as_deref(), expected, "{text}");
        }
    }
}
