//! The sidebar's list, which draws only the rows on screen.
//! `tern_sidebar::rows` works them out, and a change splices in only the rows
//! that differ, so the rows around keep their place.

use std::rc::Rc;

use gpui_kit::*;
use tern_sidebar::rows::{self, Key, Row};

/// The rows the list shows and how far it is scrolled. `S` names a server.
pub struct SidebarList<S> {
    pub state: ListState,
    pub rows: Rc<Vec<Row<S>>>,
    key: Option<Key<S>>,
}

impl<S> Default for SidebarList<S> {
    fn default() -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, px(200.)),
            rows: Rc::default(),
            key: None,
        }
    }
}

impl<S: PartialEq> SidebarList<S> {
    /// Whether the rows are those of `key`, so there is nothing to show anew.
    pub fn is_of(&self, key: &Key<S>) -> bool {
        self.key.as_ref() == Some(key)
    }

    /// Shows `rows`, worked out from `key`, splicing in only those that
    /// differ.
    pub fn show(&mut self, key: Key<S>, rows: Vec<Row<S>>) {
        if let Some(change) = rows::change(&self.rows, &rows) {
            // The list keeps the row at its top in view, so rows put in
            // above it would scroll the list down. A list at its top stays
            // there instead, as does one that was empty.
            let top = ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            };
            let at_top = self.rows.is_empty() || self.state.logical_scroll_top() == top;
            self.state.splice(change.old, change.new);
            if at_top {
                self.state.scroll_to(top);
            }
        }
        self.rows = Rc::new(rows);
        self.key = Some(key);
    }
}
