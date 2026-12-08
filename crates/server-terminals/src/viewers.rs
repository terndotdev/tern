//! Viewer ownership of a terminal's grid and replies to terminal queries.
//!
//! A connection can have several streams for a terminal. It remains a viewer until its last
//! stream detaches, and attach retries do not undo a resize already reported by that connection.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    pub cols: u16,
    pub rows: u16,
}

#[derive(Default)]
struct Viewer {
    streams: usize,
    grid: Option<Grid>,
    answers_queries: bool,
}

/// The viewers of one terminal. Access is serialized with the terminal's other operations.
#[derive(Default)]
pub struct Viewers {
    viewers: HashMap<String, Viewer>,
}

impl Viewers {
    pub fn retain(&mut self, id: &str, grid: Option<Grid>) {
        let viewer = self.viewers.entry(id.to_owned()).or_default();
        viewer.streams += 1;
        if viewer.grid.is_none() {
            viewer.grid = grid;
        }
    }

    /// Returns true when the last stream of this viewer detached.
    pub fn release(&mut self, id: &str) -> bool {
        let Some(viewer) = self.viewers.get_mut(id) else {
            return false;
        };
        viewer.streams -= 1;
        if viewer.streams != 0 {
            return false;
        }
        self.viewers.remove(id);
        true
    }

    /// The minimum along each axis, or no grid if no attached viewer reported one.
    pub fn shared_grid(&self) -> Option<Grid> {
        self.viewers
            .values()
            .filter_map(|viewer| viewer.grid)
            .reduce(|a, b| Grid {
                cols: a.cols.min(b.cols),
                rows: a.rows.min(b.rows),
            })
    }

    /// A detached caller can resize only when no attached viewer has a grid.
    pub fn resize(&mut self, id: Option<&str>, grid: Grid) -> Option<Grid> {
        if let Some(viewer) = id.and_then(|id| self.viewers.get_mut(id)) {
            viewer.grid = Some(grid);
            return self.shared_grid();
        }
        if self.shared_grid().is_none() {
            Some(grid)
        } else {
            None
        }
    }

    /// The first attached viewer to answer owns replies until its last stream detaches.
    pub fn accepts_reply(&mut self, id: Option<&str>) -> bool {
        if let Some(id) = id {
            let Some(viewer) = self.viewers.get(id) else {
                return false;
            };
            if viewer.answers_queries {
                return true;
            }
        }
        if self.viewers.values().any(|viewer| viewer.answers_queries) {
            return false;
        }
        if let Some(viewer) = id.and_then(|id| self.viewers.get_mut(id)) {
            viewer.answers_queries = true;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(cols: u16, rows: u16) -> Grid {
        Grid { cols, rows }
    }

    #[test]
    fn streams_share_a_viewer_and_retries_do_not_restore_an_old_size() {
        let mut viewers = Viewers::default();
        viewers.retain("a", Some(grid(100, 40)));
        assert_eq!(viewers.resize(Some("a"), grid(80, 30)), Some(grid(80, 30)));
        viewers.retain("a", Some(grid(100, 40)));
        viewers.retain("b", Some(grid(120, 20)));
        assert_eq!(viewers.shared_grid(), Some(grid(80, 20)));
        assert!(!viewers.release("a"));
        assert_eq!(viewers.shared_grid(), Some(grid(80, 20)));
        assert!(viewers.release("b"));
        assert_eq!(viewers.shared_grid(), Some(grid(80, 30)));
        assert!(viewers.release("a"));
        assert!(!viewers.release("a"));
        assert_eq!(viewers.shared_grid(), None);
    }

    #[test]
    fn detached_resize_cannot_override_a_sized_viewer() {
        let mut viewers = Viewers::default();
        viewers.retain("a", None);
        assert_eq!(
            viewers.resize(Some("other"), grid(80, 24)),
            Some(grid(80, 24))
        );
        assert_eq!(viewers.resize(Some("a"), grid(90, 30)), Some(grid(90, 30)));
        assert_eq!(viewers.resize(None, grid(80, 24)), None);
    }

    #[test]
    fn reply_owner_stays_until_its_last_stream_detaches() {
        let mut viewers = Viewers::default();
        viewers.retain("a", None);
        viewers.retain("a", None);
        viewers.retain("b", None);
        assert!(!viewers.accepts_reply(Some("missing")));
        assert!(viewers.accepts_reply(None));
        assert!(viewers.accepts_reply(Some("a")));
        assert!(!viewers.accepts_reply(None));
        assert!(!viewers.accepts_reply(Some("b")));
        assert!(!viewers.release("a"));
        assert!(!viewers.accepts_reply(Some("b")));
        assert!(viewers.release("a"));
        assert!(viewers.accepts_reply(Some("b")));
    }
}
