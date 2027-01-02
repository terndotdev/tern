//! How far through its time a provider's usage window is, and how its use
//! runs against spending it evenly over that time. The thread panel's limit
//! bars mark it and the Usage page's account cards and pools say it, all
//! from here, so they agree on whether a window has a pace and on which side
//! of it the user is. The rules follow upstream's `paceOf` and
//! `paceRemainingPercent` in `packages/shared/src/usageLimits.ts`, with a
//! weekly window's usual length added for providers that leave it out.
//!
//! How near its limit a window is comes from here too: from the share it
//! would reach at its reset at the rate so far, which upstream leaves to a
//! separate pace icon, or from the share used where there is no such rate.

use jiff::Timestamp;
use tern_protocol::usage_limits::{UsageWindow, WindowKind};

/// How many points use may run from the pace either way and still count as
/// on pace, as upstream's `LimitPace` judges it.
pub const ON_PACE_POINTS: f64 = 5.;

/// The share used from which a window without a projection warns, as Orca
/// has it.
pub const WARNING_PERCENT: u8 = 80;
/// The share used from which a window without a projection is urgent, as
/// Orca has it.
pub const URGENT_PERCENT: u8 = 90;
/// The use projected at the reset from which a window warns: at the rate so
/// far it runs out before it resets.
pub const RUNS_OUT_PERCENT: f64 = 100.;
/// The use projected at the reset from which a window is urgent: at the rate
/// so far it runs out with a third of its time still to go.
pub const RUNS_OUT_FAST_PERCENT: f64 = 150.;
/// How much of a window's time must have passed before its use is
/// projected, as a projection made early jumps with every request.
pub const MIN_PROJECTION_PERCENT: f64 = 10.;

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

    /// The share the window would have used at its reset if use went on at
    /// its rate so far: the share used over the share of time passed. `None`
    /// until [`MIN_PROJECTION_PERCENT`] of the time has passed.
    pub fn projected_percent(&self) -> Option<f64> {
        (self.percent >= MIN_PROJECTION_PERCENT).then(|| self.used_percent / (self.percent / 100.))
    }
}

/// How near its limit a window is, which colors its bar and its share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Ok,
    Warning,
    Urgent,
}

/// The share used as it shows: to one decimal place, with 100 kept for an
/// exhausted window.
pub fn shown_percent(used_percent: f64) -> f64 {
    if used_percent.is_nan() {
        return 0.;
    }
    if 100. <= used_percent {
        return 100.;
    }
    (used_percent.max(0.) * 10.).round().min(999.) / 10.
}

/// How near its limit a window used `used_percent` is, with `pace` when it
/// has one. An exhausted window is urgent whatever its pace, as requests are
/// blocked. Any other goes by its use projected at the reset
/// ([`RUNS_OUT_PERCENT`], [`RUNS_OUT_FAST_PERCENT`]), which counts only while
/// use runs [`Standing::Ahead`] of the pace: one on pace or behind it lasts
/// until about its reset, so it is fine even when nearly spent. Without a
/// pace, or early in the window, the share used decides instead
/// ([`WARNING_PERCENT`], [`URGENT_PERCENT`]). The share used goes by
/// [`shown_percent`], so the color and the number agree.
pub fn status(used_percent: f64, pace: Option<&Pace>) -> Status {
    if is_exhausted(used_percent) {
        return Status::Urgent;
    }
    projected_status(pace).unwrap_or_else(|| used_status(used_percent))
}

/// Whether a window has its color from [`status`] because at the rate so far
/// it runs out before its reset. An exhausted window has run out already, so
/// it does not count.
pub fn runs_out_early(used_percent: f64, pace: Option<&Pace>) -> bool {
    !is_exhausted(used_percent) && projected_status(pace).is_some_and(|status| status > Status::Ok)
}

fn is_exhausted(used_percent: f64) -> bool {
    shown_percent(used_percent) >= 100.
}

fn used_status(used_percent: f64) -> Status {
    let used_percent = shown_percent(used_percent);
    if used_percent >= f64::from(URGENT_PERCENT) {
        Status::Urgent
    } else if used_percent >= f64::from(WARNING_PERCENT) {
        Status::Warning
    } else {
        Status::Ok
    }
}

/// What the use projected at the reset says. `None` without a pace and until
/// there is a [`Pace::projected_percent`].
fn projected_status(pace: Option<&Pace>) -> Option<Status> {
    let pace = pace?;
    let projected = pace.projected_percent()?;
    Some(match pace.standing() {
        Standing::Ahead(_) if projected >= RUNS_OUT_FAST_PERCENT => Status::Urgent,
        Standing::Ahead(_) if projected >= RUNS_OUT_PERCENT => Status::Warning,
        _ => Status::Ok,
    })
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

    /// A window used `used` percent with `passed` percent of its five hours
    /// gone.
    fn at(used: f64, passed: f64) -> Pace {
        let left = (300. * (1. - passed / 100.) * 60.).round() as i64;
        let resets = NOW.parse::<Timestamp>().unwrap() + jiff::SignedDuration::from_secs(left);
        let window = timed("session", used, &resets.to_string(), Some(300));
        pace(&window, NOW.parse().unwrap()).unwrap()
    }

    #[test]
    fn a_window_with_a_pace_colors_by_its_use_projected_at_the_reset() {
        // (used, passed, status, whether it runs out early)
        let table = [
            // Nearly spent, but on pace or behind it: lasts until the reset.
            (96., 98., Status::Ok, false),
            (85., 86., Status::Ok, false),
            (80., 90., Status::Ok, false),
            (90., 95., Status::Ok, false),
            (85., 97., Status::Ok, false),
            (99.9, 99., Status::Ok, false),
            // Exhausted: requests are blocked, whatever the pace, and it is
            // too late to say that it runs out.
            (100., 98., Status::Urgent, false),
            (100., 50., Status::Urgent, false),
            // Nearly spent and ahead: 110% at the reset, so it only warns.
            (95., 86., Status::Warning, true),
            // 130% at the reset: runs out before it resets.
            (52., 40., Status::Warning, true),
            // 195% at the reset.
            (82., 42., Status::Urgent, true),
            // 75% at the reset: room to spare.
            (41., 55., Status::Ok, false),
            // Projected at 100% or a little over but on pace, within five
            // points of it: used about evenly, so not running out.
            (50., 50., Status::Ok, false),
            (48., 45., Status::Ok, false),
            (55., 50., Status::Ok, false),
            // Just past the band, and exactly the urgent projection.
            (56., 50., Status::Warning, true),
            (60., 40., Status::Urgent, true),
        ];
        for (used, passed, expected, projected) in table {
            let pace = at(used, passed);
            assert_eq!(status(used, Some(&pace)), expected, "{used}% at {passed}%");
            assert_eq!(
                runs_out_early(used, Some(&pace)),
                projected,
                "{used}% at {passed}%"
            );
        }
    }

    #[test]
    fn early_in_a_window_or_without_a_pace_only_the_share_used_counts() {
        // 5% used with 2% of the time gone projects 250%, but that early a
        // few requests swing it.
        let early = at(5., 2.);
        assert_eq!(early.projected_percent(), None);
        assert_eq!(status(5., Some(&early)), Status::Ok);
        assert!(!runs_out_early(5., Some(&early)));
        for (used, expected) in [(85., Status::Warning), (96., Status::Urgent)] {
            let early = at(used, 9.);
            assert_eq!(status(used, Some(&early)), expected, "{used}%");
            assert!(!runs_out_early(used, Some(&early)), "{used}%");
        }
        // Past a tenth of the time the projection decides: 155%.
        assert_eq!(status(17., Some(&at(17., 11.))), Status::Urgent);
        assert_eq!(at(11., 11.).projected_percent().map(f64::round), Some(100.));
        assert_eq!(status(50., None), Status::Ok);
        assert_eq!(status(80., None), Status::Warning);
        assert_eq!(status(90., None), Status::Urgent);
        assert!(!runs_out_early(50., None));
    }

    #[test]
    fn shares_round_to_tenths_and_reserve_one_hundred_for_exhaustion() {
        assert_eq!(shown_percent(64.90), 64.9);
        assert_eq!(shown_percent(99.39), 99.4);
        assert_eq!(shown_percent(99.99), 99.9);
        assert_eq!(shown_percent(100.), 100.);
        assert_eq!(shown_percent(-3.), 0.);
        assert_eq!(shown_percent(130.), 100.);
        assert_eq!(shown_percent(f64::NAN), 0.);
    }

    #[test]
    fn the_color_goes_by_the_percent_shown() {
        assert_eq!(status(79.94, None), Status::Ok);
        assert_eq!(status(79.96, None), Status::Warning);
        assert_eq!(status(89.94, None), Status::Warning);
        assert_eq!(status(89.96, None), Status::Urgent);
        assert_eq!(status(f64::NAN, None), Status::Ok);
        // Only a window shown at 100% counts as exhausted.
        assert_eq!(status(99.99, Some(&at(99.99, 98.))), Status::Ok);
        assert_eq!(status(130., Some(&at(130., 98.))), Status::Urgent);
    }
}
