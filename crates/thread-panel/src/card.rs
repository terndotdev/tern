//! Where the thread panel's card shows: as a popover under the top bar's
//! button, or pinned in the conversation's top right corner where there is
//! room for both.

use crate::sections::Section;

/// How wide the card is, a little wider than upstream's 280px.
pub const CARD_WIDTH: f32 = 300.;
/// The room around the pinned card, upstream's `THREAD_DETAILS_CARD_GAP`.
pub const GAP: f32 = 12.;
/// The narrowest the conversation gets beside the pinned card. Narrower,
/// the card opens as a popover instead.
pub const MIN_CHAT_WIDTH: f32 = 480.;

/// Whether a conversation `width` wide has room for the pinned card beside
/// it. Before the conversation is first laid out, it is taken to have room.
pub fn has_room(width: f32) -> bool {
    width == 0. || width >= CARD_WIDTH + 2. * GAP + MIN_CHAT_WIDTH
}

/// What decides where the card shows, apart from the workspace so its
/// rules can be checked on their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelFlags {
    /// Whether the user opened the panel.
    pub open: bool,
    /// Whether the pin is on, as the prefs keep it.
    pub pinned: bool,
    /// Whether the screen shows a thread the panel can be about.
    pub available: bool,
    /// Whether the conversation has room for the pinned card beside it.
    pub room: bool,
}

impl PanelFlags {
    /// With no thread on screen and the panel closed.
    pub const NOTHING: Self = Self {
        open: false,
        pinned: false,
        available: false,
        room: false,
    };

    /// Whether the card shows pinned beside the conversation.
    pub fn pinned_here(self) -> bool {
        self.open && self.pinned && self.available && self.room
    }

    /// Whether the card shows as a popover under the top bar's button.
    pub fn popover_open(self) -> bool {
        self.open && self.available && !self.pinned_here()
    }

    /// Whether the card is a popover that closes as the pointer leaves it.
    pub fn transient(self) -> bool {
        self.open && self.available && !self.pinned
    }

    /// The flags once the pin turns `pinned`. Pinning keeps the card open,
    /// beside the conversation where there is room. Unpinning closes it at
    /// once: left open, it would show again as a popover under the button
    /// that waits for the pointer to move before it closes.
    pub fn pin(self, pinned: bool) -> Self {
        Self {
            open: pinned,
            pinned,
            ..self
        }
    }
}

/// The summary a section's heading shows: none for the usage limits, whose
/// rows show every agent's windows, and only while folded for a section whose
/// rows say the same.
pub fn heading_summary(section: Section, summary: Option<String>, folded: bool) -> Option<String> {
    summary.filter(|summary| {
        !summary.is_empty()
            && section != Section::Limits
            && (folded
                || !matches!(
                    section,
                    Section::Workspace | Section::Resources | Section::Workflows
                ))
    })
}

#[cfg(test)]
mod tests;
