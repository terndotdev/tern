//! What the page shows, as upstream's `UsageMetric`: the estimated cost or
//! the tokens processed in a period, or the agents' usage limits now.

/// The page's switch: what it leads with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Metric {
    /// The cost at API prices, as the server estimates it.
    #[default]
    Cost,
    Tokens,
    /// The agents' usage limits as they stand, which have no period.
    Limits,
}

impl Metric {
    /// In the order the switch lists them.
    pub const ALL: [Self; 3] = [Self::Cost, Self::Tokens, Self::Limits];

    /// The figure the usage answer is drawn in, or `None` for the limits,
    /// which do not come from it.
    pub fn figure(self) -> Option<Figure> {
        match self {
            Self::Cost => Some(Figure::Cost),
            Self::Tokens => Some(Figure::Tokens),
            Self::Limits => None,
        }
    }

    /// Whether the page offers a period: the limits are always current, so
    /// upstream hides the period picker for them.
    pub fn has_period(self) -> bool {
        self.figure().is_some()
    }
}

/// The figure a usage answer is summed, ranked and charted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Figure {
    /// US dollars at API prices.
    Cost,
    Tokens,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_cost_and_the_tokens_have_a_period_and_a_figure() {
        assert_eq!(Metric::Cost.figure(), Some(Figure::Cost));
        assert_eq!(Metric::Tokens.figure(), Some(Figure::Tokens));
        assert_eq!(Metric::Limits.figure(), None);
        assert!(Metric::Cost.has_period());
        assert!(!Metric::Limits.has_period());
        assert_eq!(Metric::default(), Metric::Cost);
    }
}
