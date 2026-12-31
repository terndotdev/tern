//! What the window needs GPUI for, apart from what it knows
//! (docs/state.md, "Views and the window").

mod chrome;

pub(super) use chrome::Chrome;

pub(super) struct Stage {
    pub(super) chrome: Chrome,
}
