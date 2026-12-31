//! What the window needs GPUI for, apart from what it knows
//! (docs/state.md, "Views and the window").

mod chrome;
mod terminals;

pub(super) use chrome::Chrome;
pub(super) use terminals::{Refocus, Terminals};

pub(super) struct Stage {
    pub(super) chrome: Chrome,
    pub(super) terminals: Terminals,
}
