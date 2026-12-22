//! Which rows the list lays out again once they changed.

use std::ops::Range;

use super::Row;

#[cfg(test)]
mod tests;

/// How the rows of the list differ from the ones it knows.
#[derive(Debug, PartialEq, Eq)]
pub struct Relayout {
    /// The old rows that went and how many new ones took their place, when
    /// any did.
    pub spliced: Option<(Range<usize>, usize)>,
    /// The new rows that kept their place and may have another height, when
    /// any did.
    pub resized: Option<Range<usize>>,
}

/// What the list lays out again as `new` takes the place of `old`.
pub fn relayout(old: &[Row], new: &[Row]) -> Relayout {
    let unchanged = old
        .iter()
        .zip(new.iter())
        .take_while(|(old, new)| old == new)
        .count();
    // The rows at the end that are still there, and of those the ones
    // that did not change. Older rows that land before them are then a
    // splice at the top, which keeps the rows on screen in place.
    let kept: Vec<bool> = old[unchanged..]
        .iter()
        .rev()
        .zip(new[unchanged..].iter().rev())
        .map_while(|(old, new)| (old.id() == new.id()).then_some(old == new))
        .collect();
    let kept_tail = kept.len();
    let same_tail = kept.iter().take_while(|same| **same).count();
    let (old, new) = (old.len(), new.len());
    Relayout {
        spliced: (old != new || kept_tail != new - unchanged)
            .then(|| (unchanged..old - kept_tail, new - unchanged - kept_tail)),
        resized: (same_tail < kept_tail).then(|| new - kept_tail..new - same_tail),
    }
}
