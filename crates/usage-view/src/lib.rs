//! The Usage page, as upstream's `UsagePage`: a full-window overlay over the
//! workspace with what the active server's agents cost at API prices and the
//! tokens they processed, by provider, day or hour, type and model, and
//! their usage limits (`page`), its chart (`chart`) and the limits pooled by
//! agent (`limits`).
//! The app opens it, gives it what it shows of the window ([`content::Content`]) and binds
//! Esc to [`ClosePage`] in its key context, [`CONTEXT`].

mod chart;
pub mod content;
mod limits;
pub mod page;
pub mod prices;
pub mod text;

/// The page's key context, where Esc closes it, the period keys pick a
/// period and C, T and L pick the cost, the tokens or the limits.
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
        ShowQuarter,
        /// Measures the cost.
        ShowCost,
        /// Measures the tokens.
        ShowTokens,
        /// Shows the agents' usage limits.
        ShowLimits
    ]
);
