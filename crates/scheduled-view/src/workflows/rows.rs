//! The rows of a list under the keyboard: Tab comes to one of them, and the
//! arrows, Home and End move between them.

use std::collections::HashMap;
use std::hash::Hash;

use gpui_kit::*;

/// A list's rows in the order they were last drawn, and where it is scrolled.
pub(super) struct Rows<K> {
    rows: Vec<(K, FocusHandle)>,
    /// How many children of the scrolled element come before the rows. `None`
    /// when they are not its children, and whoever draws them scrolls to them.
    before: Option<usize>,
    pub(super) scroll: ScrollHandle,
}

/// Where a key moves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Move {
    Up,
    Down,
    First,
    Last,
}

impl Move {
    pub(super) fn of(key: &str) -> Option<Self> {
        Some(match key {
            "up" => Self::Up,
            "down" => Self::Down,
            "home" => Self::First,
            "end" => Self::Last,
            _ => return None,
        })
    }

    /// The row to go to among `count`, from the row at `from`, or from
    /// `current` with no row focused.
    fn target(self, from: Option<usize>, current: Option<usize>, count: usize) -> Option<usize> {
        let last = count.checked_sub(1)?;
        Some(match (self, from) {
            (Self::First, _) => 0,
            (Self::Last, _) => last,
            (Self::Up, Some(from)) => from.saturating_sub(1),
            (Self::Down, Some(from)) => (from + 1).min(last),
            (Self::Up, None) => current.unwrap_or(last),
            (Self::Down, None) => current.unwrap_or(0),
        })
    }
}

impl<K> Default for Rows<K> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            before: None,
            scroll: ScrollHandle::new(),
        }
    }
}

impl<K: Clone + Eq + Hash> Rows<K> {
    /// The focus of a row for each of `keys`, which are drawn after `before`
    /// other children of the scrolled element, or elsewhere. A row that stays
    /// keeps its focus. Tab comes to the focused row, else to `current`'s, else
    /// to the first.
    pub(super) fn draw(
        &mut self,
        keys: Vec<K>,
        before: Option<usize>,
        current: Option<&K>,
        window: &Window,
        cx: &App,
    ) -> Vec<FocusHandle> {
        let mut held: HashMap<K, FocusHandle> = self.rows.drain(..).collect();
        self.before = before;
        self.rows = keys
            .into_iter()
            .map(|key| {
                let focus = held.remove(&key).unwrap_or_else(|| cx.focus_handle());
                (key, focus)
            })
            .collect();
        let stop = self
            .focused(window)
            .or_else(|| self.position(current?))
            .unwrap_or(0);
        self.rows
            .iter()
            .enumerate()
            .map(|(index, (_, focus))| focus.clone().tab_index(0).tab_stop(index == stop))
            .collect()
    }

    fn position(&self, key: &K) -> Option<usize> {
        self.rows.iter().position(|(row, _)| row == key)
    }

    fn focused(&self, window: &Window) -> Option<usize> {
        self.rows
            .iter()
            .position(|(_, focus)| focus.is_focused(window))
    }

    /// Whether one of the rows has focus.
    pub(super) fn has_focus(&self, window: &Window) -> bool {
        self.focused(window).is_some()
    }

    /// The row that has focus.
    pub(super) fn focused_key(&self, window: &Window) -> Option<&K> {
        let (key, _) = &self.rows[self.focused(window)?];
        Some(key)
    }

    /// Focuses the row `to` leads to, and says which it is. With no row
    /// focused, up and down start from `current`'s.
    pub(super) fn go(
        &self,
        to: Move,
        current: Option<&K>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<K> {
        let current = current.and_then(|key| self.position(key));
        let index = to.target(self.focused(window), current, self.rows.len())?;
        let (key, focus) = &self.rows[index];
        focus.focus(window, cx);
        Some(key.clone())
    }

    /// Focuses `key`'s row, if there is one.
    pub(super) fn focus(&self, key: &K, window: &mut Window, cx: &mut App) {
        if let Some(index) = self.position(key) {
            self.rows[index].1.focus(window, cx);
        }
    }

    /// Scrolls to `key`'s row, if the scrolled element has one.
    pub(super) fn scroll_to(&self, key: &K) {
        if let (Some(before), Some(index)) = (self.before, self.position(key)) {
            self.scroll.scroll_to_item(before + index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Move;

    #[test]
    fn the_arrows_stop_at_the_ends_and_start_from_the_open_row() {
        assert_eq!(Move::Down.target(None, None, 3), Some(0));
        assert_eq!(Move::Up.target(None, None, 3), Some(2));
        assert_eq!(Move::Down.target(None, Some(1), 3), Some(1));
        assert_eq!(Move::Down.target(Some(1), Some(0), 3), Some(2));
        assert_eq!(Move::Down.target(Some(2), None, 3), Some(2));
        assert_eq!(Move::Up.target(Some(0), None, 3), Some(0));
        assert_eq!(Move::Last.target(Some(0), None, 3), Some(2));
        assert_eq!(Move::First.target(None, None, 0), None);
    }
}
