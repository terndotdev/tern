//! The Usage page, as upstream's `UsagePage`: a full-window overlay over the
//! workspace with the tokens the active server's agents processed, by
//! provider, day or hour, type and model (`page`), and its chart (`chart`).
//! The app opens it, puts its functions in [`host::Host`] and binds Esc to
//! [`ClosePage`] in its key context, [`CONTEXT`].

mod chart;
pub mod host;
pub mod page;
pub mod text;

/// The page's key context, where Esc closes it and the period keys pick a
/// period.
pub const CONTEXT: &str = "UsagePage";

gpui_kit::actions!(
    usage,
    [
        /// Closes the page, back to the view it covered.
        ClosePage,
        /// Shows the past 24 hours.
        ShowPastDay,
        /// Shows the last 7 days.
        ShowWeek,
        /// Shows the last 30 days.
        ShowMonth,
        /// Shows the last 90 days.
        ShowQuarter
    ]
);
