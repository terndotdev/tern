//! How wide the sidebar is, as the user drags its edge.
//!
//! Follows `upstream/apps/web/src/components/threadSidebarWidth.ts`: a
//! default, a minimum, and never so wide that the main area has less than
//! 40rem, at upstream's 16px rem. Upstream's sidebar is 16rem by default and
//! at least 13rem. The footer has more buttons here, so both are what those
//! take.

/// The width a new install starts with, and a double-click on the edge
/// goes back to. Upstream's 256 is less than the minimum here.
pub const DEFAULT: f32 = MIN;
/// The width of the footer's row of buttons, which keep their size and places:
/// the pages' six, 32 wide and 4 apart, from 8 in, then an update's after the
/// same gap, 4 from the sidebar's border of 1.
///
/// The tabs over the list need less: 235 in English and 213 in Korean on macOS,
/// with both labels whole beside two counts of 99+ at the default text size.
pub const MIN: f32 = 8. + 6. * (32. + 4.) + 32. + 4. + 1.;
/// The room the main area keeps beside the sidebar.
pub const MAIN_MIN: f32 = 640.;

/// The widest the sidebar grows in a window `window` wide. A narrow window
/// still allows the minimum.
pub fn max(window: f32) -> f32 {
    MIN.max(window.floor() - MAIN_MIN)
}

/// `width` held between the minimum and the widest a window `window` wide
/// allows, in whole pixels.
pub fn clamp(width: f32, window: f32) -> f32 {
    width.round().clamp(MIN, max(window))
}

/// The width kept in settings, `None` while it is the default so a later
/// default reaches it, as upstream drops its stored width on reset.
pub fn stored(width: f32) -> Option<f32> {
    (width.round() != DEFAULT).then(|| width.round())
}

/// The width a stored value gives: the default when there is none, and
/// never below the minimum.
pub fn restored(stored: Option<f32>) -> f32 {
    stored
        .filter(|width| width.is_finite())
        .map_or(DEFAULT, |width| width.round().max(MIN))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_width_stays_between_the_minimum_and_what_the_window_allows() {
        assert_eq!(clamp(100., 1600.), MIN);
        assert_eq!(clamp(300.4, 1600.), 300.);
        // The main area keeps 640 pixels.
        assert_eq!(clamp(2000., 1600.), 960.);
        assert_eq!(clamp(2000., 1000.5), 360.);
        // A window too narrow for both still allows the minimum.
        assert_eq!(clamp(500., 700.), MIN);
    }

    #[test]
    fn a_reset_goes_back_to_the_default_and_stores_nothing() {
        assert_eq!(stored(DEFAULT), None);
        assert_eq!(restored(stored(DEFAULT)), DEFAULT);
        assert_eq!(stored(320.), Some(320.));
        assert_eq!(restored(Some(320.)), 320.);
        // A stored width below the minimum, or not a number, does not hold.
        assert_eq!(restored(Some(50.)), MIN);
        // Nor one from when the minimum was less.
        assert_eq!(restored(Some(208.)), MIN);
        assert_eq!(restored(Some(f32::NAN)), DEFAULT);
    }
}
