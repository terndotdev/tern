//! Closing the panel's tab from the keyboard, as upstream's
//! `rightPanel.close` (`closeActiveRightPanelSurface` in
//! `apps/web/src/components/ChatView.tsx`) does: the shortcut closes the
//! tab that shows, one per press however long the key is held, and closing
//! the last one puts the panel away.
//!
//! The shortcut's binding runs before the key event that sent it reaches
//! anything that says whether the key repeats, so a press waits for that
//! event ([`Press::key_down`]). A press no key event follows, as when a
//! test dispatches the shortcut, closes as its turn ends ([`Press::settle`]).

use super::{PanelTab, Tabs};

/// A press of the shortcut, waiting for its key event.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Press {
    waiting: bool,
}

impl Press {
    /// The shortcut fired. The key event that sent it comes next.
    pub fn press(&mut self) {
        self.waiting = true;
    }

    /// A key went down: `None` when no press waits for it, else whether the
    /// press closes a tab. Only a fresh press does, not the key's repeat.
    pub fn key_down(&mut self, repeat: bool) -> Option<bool> {
        std::mem::take(&mut self.waiting).then_some(!repeat)
    }

    /// The turn of the press ended. Whether a press still waits, which no
    /// key event followed, so it closes a tab.
    pub fn settle(&mut self) -> bool {
        std::mem::take(&mut self.waiting)
    }
}

/// Where the panel is after the shortcut asked to close `closed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterClose {
    /// The last tab closed and the panel is put away, as the panel's
    /// button leaves it with no tab, so it comes back to pick what to open.
    PutAway,
    /// Another tab shows in its place.
    NextTab,
    /// The tab is still open: the user is asked first, as about a file
    /// with edits not saved, or it could not close.
    StillOpen,
}

/// Where `tabs` is after the shortcut asked to close `closed`.
pub fn after_close(tabs: &Tabs, closed: &PanelTab) -> AfterClose {
    if tabs.contains(closed) {
        AfterClose::StillOpen
    } else if tabs.is_shown() {
        AfterClose::NextTab
    } else {
        AfterClose::PutAway
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ToolLayout, ToolTab};
    use super::*;

    #[test]
    fn a_held_key_closes_one_tab() {
        let mut press = Press::default();
        press.press();
        assert_eq!(press.key_down(false), Some(true));
        // The key repeats while held: the binding fires again each time.
        for _ in 0..3 {
            press.press();
            assert_eq!(press.key_down(true), Some(false));
        }
        // Each repeat was answered as it came, so nothing closes after.
        assert!(!press.settle());
        // A new press closes the next one.
        press.press();
        assert_eq!(press.key_down(false), Some(true));
    }

    #[test]
    fn keys_the_shortcut_did_not_send_are_not_its() {
        let mut press = Press::default();
        assert_eq!(press.key_down(false), None);
        assert_eq!(press.key_down(true), None);
        assert!(!press.settle());
    }

    #[test]
    fn a_press_without_a_key_event_closes_once_as_it_settles() {
        let mut press = Press::default();
        press.press();
        assert!(press.settle());
        assert!(!press.settle());
        // The next key that goes down is not taken for it.
        assert_eq!(press.key_down(false), None);
    }

    fn open(tabs: &[PanelTab]) -> Tabs {
        let mut open = Tabs::default();
        for tab in tabs {
            open.open(tab.clone(), &ToolLayout::default());
        }
        open
    }

    #[test]
    fn the_last_tab_closing_puts_the_panel_away() {
        let file = PanelTab::File("a.rs".into());
        let device = PanelTab::Tool(ToolTab::Device);
        let mut tabs = open(&[file.clone(), device.clone()]);
        // The tab that shows closes, and the one before it shows.
        assert_eq!(tabs.active(), Some(&device));
        tabs.close(&device);
        assert_eq!(after_close(&tabs, &device), AfterClose::NextTab);
        assert_eq!(tabs.active(), Some(&file));
        tabs.close(&file);
        assert_eq!(after_close(&tabs, &file), AfterClose::PutAway);
        // The panel's button brings it back empty, to pick what to open.
        assert!(!tabs.is_collapsed());
        tabs.toggle_collapsed();
        assert!(tabs.is_shown());
        assert_eq!(tabs.active(), None);
    }

    #[test]
    fn a_tab_that_asks_first_keeps_the_panel_as_it_was() {
        let file = PanelTab::File("a.rs".into());
        let tabs = open(std::slice::from_ref(&file));
        // A file with edits not saved stays open while the user is asked,
        // and stays when they cancel.
        assert_eq!(after_close(&tabs, &file), AfterClose::StillOpen);
        assert!(tabs.is_shown());
    }
}
