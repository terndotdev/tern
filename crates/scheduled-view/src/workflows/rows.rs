//! The rows of a list under the keyboard: Tab comes to one of them, and the
//! arrows, Home and End move between them.

use std::collections::HashMap;
use std::hash::Hash;

use gpui_kit::*;

/// A list's rows in the order they were last drawn, and where it is scrolled.
pub(super) struct Rows<K> {
    rows: Vec<(K, FocusHandle)>,
    place: Place,
    pub(super) scroll: ScrollHandle,
}

/// Which child of the scrolled element a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// One of its own, after this many others.
    After(usize),
    /// All of the rows are in this one, which has them in view itself.
    In(usize),
    /// Each is one of its own, in two groups: after `before` others come the
    /// `first` rows, and after `between` more the rest.
    Groups {
        before: usize,
        first: usize,
        between: usize,
    },
}

/// How far an arrow key scrolls.
const KEY_SCROLL: Pixels = px(48.);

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

    /// Scrolls by a key, where there are no rows for it to move among.
    pub(super) fn scroll(self, scroll: &ScrollHandle) {
        let (offset, last) = (scroll.offset(), -scroll.max_offset().y);
        let y = match self {
            Self::Up => offset.y + KEY_SCROLL,
            Self::Down => offset.y - KEY_SCROLL,
            Self::First => px(0.),
            Self::Last => last,
        };
        scroll.set_offset(point(offset.x, y.max(last).min(px(0.))));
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
            place: Place::After(0),
            scroll: ScrollHandle::new(),
        }
    }
}

impl<K: Clone + Eq + Hash> Rows<K> {
    /// The focus of a row for each of `keys`, which are drawn in `place`. A row
    /// that stays keeps its focus. Tab comes to the focused row, else to
    /// `current`'s, else to the first.
    pub(super) fn draw(
        &mut self,
        keys: Vec<K>,
        place: Place,
        current: Option<&K>,
        window: &Window,
        cx: &App,
    ) -> Vec<FocusHandle> {
        let mut held: HashMap<K, FocusHandle> = self.rows.drain(..).collect();
        self.place = place;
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

    /// Has the row of `key` go by `to` from now on, with the focus it has.
    pub(super) fn rename(&mut self, key: &K, to: K) {
        if let Some(index) = self.position(key) {
            self.rows[index].0 = to;
        }
    }

    fn position(&self, key: &K) -> Option<usize> {
        self.rows.iter().position(|(row, _)| row == key)
    }

    /// The place of the row that has focus among them.
    pub(super) fn focused(&self, window: &Window) -> Option<usize> {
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

    /// Focuses the row `to` leads to and scrolls to it. With no row focused,
    /// up and down start from `current`'s.
    pub(super) fn go(&self, to: Move, current: Option<&K>, window: &mut Window, cx: &mut App) {
        let current = current.and_then(|key| self.position(key));
        if let Some(index) = to.target(self.focused(window), current, self.rows.len()) {
            self.focus_at(index, window, cx);
        }
    }

    /// Focuses `key`'s row, if there is one, and scrolls to it.
    pub(super) fn focus(&self, key: &K, window: &mut Window, cx: &mut App) {
        if let Some(index) = self.position(key) {
            self.focus_at(index, window, cx);
        }
    }

    pub(super) fn scroll_to(&self, key: &K) {
        if let Some(index) = self.position(key) {
            self.scroll_to_index(index);
        }
    }

    fn focus_at(&self, index: usize, window: &mut Window, cx: &mut App) {
        self.rows[index].1.focus(window, cx);
        self.scroll_to_index(index);
    }

    pub(super) fn scroll_to_index(&self, index: usize) {
        self.scroll.scroll_to_item(match self.place {
            Place::After(before) => before + index,
            Place::In(child) => child,
            Place::Groups {
                before,
                first,
                between,
            } => before + index + if index < first { 0 } else { between },
        });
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
