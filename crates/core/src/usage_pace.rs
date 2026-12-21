//! How far through its time a provider's usage window is, and how its use
//! runs against spending it evenly over that time. The thread panel's limit
//! bars mark it and the Usage page's account cards and pools say it, all
//! from here, so they agree on whether a window has a pace and on which side
//! of it the user is. The rules follow upstream's `paceOf` and
//! `paceRemainingPercent` in `packages/shared/src/usageLimits.ts`, with a
//! weekly window's usual length added for providers that leave it out.

use jiff::Timestamp;
use tern_protocol::usage_limits::{UsageWindow, WindowKind};

/// How many points use may run from the pace either way and still count as
/// on pace, as upstream's `LimitPace` judges it.
pub const ON_PACE_POINTS: f64 = 5.;

const WEEK_SECONDS: i64 = 7 * 24 * 60 * 60;

/// How long `window` lasts, in seconds: the length the provider gave, else
/// the kind's usual length where it is certain, a week for a weekly window.
/// A session or a month varies by provider and by month, so it has none
/// unless the provider gives one.
pub fn window_length(window: &UsageWindow) -> Option<i64> {
    match window.window_duration_mins {
        Some(minutes) => i64::try_from(minutes)
            .ok()?
            .checked_mul(60)
            .filter(|length| *length > 0),
        None => (window.kind == WindowKind::Weekly).then_some(WEEK_SECONDS),
    }
}

/// Where a window stands against even use at a moment: the share of its
/// time that has passed, which is the share a user spending it evenly would
/// have used by then.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    /// The share of the window's time that has passed, from 0 to 100.
    pub percent: f64,
    /// The share used, from 0 to 100.
    used_percent: f64,
}

impl Pace {
    /// The pace as a whole percent.
    pub fn rounded(&self) -> u32 {
        self.percent.round() as u32
    }

    /// The share of the window's time left, a whole percent: where even
    /// use would leave a bar that shows what is left.
    pub fn remaining_percent(&self) -> u32 {
        (100. - self.percent).round() as u32
    }

    /// How far the share used runs from the pace.
    pub fn standing(&self) -> Standing {
        standing(self.used_percent, self.percent)
    }
}

/// How far use runs from the pace, outside [`ON_PACE_POINTS`], in whole
/// points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Used more than even use would have by now.
    Ahead(u32),
    On,
    /// Used less than even use would have by now.
    Behind(u32),
}

/// How a share used stands against a pace, both from 0 to 100: on pace
/// within [`ON_PACE_POINTS`] either way, else the points ahead or behind.
pub fn standing(used_percent: f64, pace_percent: f64) -> Standing {
    let gap = used_percent - pace_percent;
    if gap > ON_PACE_POINTS {
        Standing::Ahead(gap.round() as u32)
    } else if gap < -ON_PACE_POINTS {
        Standing::Behind((-gap).round() as u32)
    } else {
        Standing::On
    }
}

/// `window`'s pace at `now`: `1 - (resets_at - now) / length`, clamped to
/// 0 to 100. `None` without a reset time or a [`window_length`], and once
/// the reset has passed, as the share used is then the old window's.
pub fn pace(window: &UsageWindow, now: Timestamp) -> Option<Pace> {
    let length = window_length(window)? as f64 * 1000.;
    let resets = window.resets_at.as_deref()?.parse::<Timestamp>().ok()?;
    let left = resets.as_millisecond() - now.as_millisecond();
    if left <= 0 {
        return None;
    }
    let passed = (1. - left as f64 / length).clamp(0., 1.);
    let used_percent = if window.used_percent.is_nan() {
        0.
    } else {
        window.used_percent.clamp(0., 100.)
    };
    Some(Pace {
        percent: passed * 100.,
        used_percent,
    })
}

/// [`pace`] for now.
pub fn pace_now(window: &UsageWindow) -> Option<Pace> {
    pace(window, Timestamp::now())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const NOW: &str = "2026-12-07T12:00:00Z";

    fn timed(kind: &str, used_percent: f64, resets_at: &str, minutes: Option<u64>) -> UsageWindow {
        serde_json::from_value(json!({
            "id": "w", "kind": kind, "label": "W", "usedPercent": used_percent,
            "resetsAt": resets_at, "windowDurationMins": minutes,
        }))
        .unwrap()
    }

    fn pace_at(window: &UsageWindow, now: &str) -> Option<f64> {
        pace(window, now.parse().unwrap()).map(|pace| pace.percent)
    }

    #[test]
    fn the_pace_is_the_share_of_the_window_that_has_passed() {
        // A five-hour session that resets in three hours is 40% through.
        let session = timed("session", 10., "2026-12-07T15:00:00Z", Some(300));
        assert_eq!(pace_at(&session, NOW), Some(40.));
        // It moves on with the clock, without a new reading.
        assert_eq!(pace_at(&session, "2026-12-07T13:30:00Z"), Some(70.));
        assert_eq!(pace_at(&session, "2026-12-07T10:00:00Z"), Some(0.));
        let pace = pace(&session, NOW.parse().unwrap()).unwrap();
        assert_eq!(pace.rounded(), 40);
        assert_eq!(pace.remaining_percent(), 60);
    }

    #[test]
    fn the_pace_stays_within_the_window() {
        let session = timed("session", 10., "2026-12-07T15:00:00Z", Some(300));
        // A reset further away than the window is long has not begun yet.
        assert_eq!(pace_at(&session, "2026-12-07T08:00:00Z"), Some(0.));
        // Once the reset passes, the share used is the old window's.
        assert_eq!(pace_at(&session, "2026-12-07T15:00:00Z"), None);
        assert_eq!(pace_at(&session, "2026-12-07T16:00:00Z"), None);
    }

    #[test]
    fn only_a_weekly_window_falls_back_to_its_usual_length() {
        let weekly = timed("weekly", 10., "2026-12-10T12:00:00Z", None);
        assert_eq!(window_length(&weekly), Some(WEEK_SECONDS));
        assert_eq!(pace_at(&weekly, NOW).map(f64::round), Some(57.));
        // A length the provider gives wins over the usual one.
        let short_week = timed("weekly", 10., "2026-12-10T12:00:00Z", Some(6 * 24 * 60));
        assert_eq!(pace_at(&short_week, NOW), Some(50.));
        for kind in ["session", "monthly", "other"] {
            let window = timed(kind, 10., "2026-12-07T15:00:00Z", None);
            assert_eq!(window_length(&window), None, "{kind}");
            assert_eq!(pace_at(&window, NOW), None, "{kind}");
        }
        let empty = timed("session", 10., "2026-12-07T15:00:00Z", Some(0));
        assert_eq!(pace_at(&empty, NOW), None);
        let mut no_reset = timed("weekly", 10., "2026-12-10T12:00:00Z", Some(300));
        no_reset.resets_at = None;
        assert_eq!(pace_at(&no_reset, NOW), None);
    }

    #[test]
    fn use_within_five_points_of_the_pace_is_on_pace() {
        let standing = |used| {
            pace(
                &timed("session", used, "2026-12-07T15:00:00Z", Some(300)),
                NOW.parse().unwrap(),
            )
            .unwrap()
            .standing()
        };
        // The pace is 40%.
        assert_eq!(standing(52.), Standing::Ahead(12));
        assert_eq!(standing(25.), Standing::Behind(15));
        assert_eq!(standing(45.), Standing::On);
        assert_eq!(standing(35.), Standing::On);
        assert_eq!(standing(45.4), Standing::Ahead(5));
        assert_eq!(standing(34.6), Standing::Behind(5));
        assert_eq!(standing(100.), Standing::Ahead(60));
        assert_eq!(standing(0.), Standing::Behind(40));
        // A share the provider could not give counts as nothing used.
        let mut unknown = timed("session", 0., "2026-12-07T15:00:00Z", Some(300));
        unknown.used_percent = f64::NAN;
        let unknown = pace(&unknown, NOW.parse().unwrap()).unwrap();
        assert_eq!(unknown.standing(), Standing::Behind(40));
    }
}
