//! The dialogs that the window has to find again.

use std::rc::Weak;

pub(in crate::workspace) struct Modals {
    /// The question whether to install the Claude Agent SDK, for as long as it is open:
    /// one covers every message that waits.
    pub(in crate::workspace) sdk_question: Weak<()>,
}

impl Modals {
    pub(in crate::workspace) fn new() -> Self {
        Self {
            sdk_question: Weak::new(),
        }
    }
}
