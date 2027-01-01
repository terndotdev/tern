//! The dialogs that the window has to find again.

use std::rc::Weak;

use gpui_kit::WeakEntity;
use tern_search_view::palette::{CommandPalette, FilePicker};

pub(in crate::workspace) struct Modals {
    /// The question whether to install the Claude Agent SDK, for as long as it is open:
    /// one covers every message that waits.
    pub(in crate::workspace) sdk_question: Weak<()>,
    /// The command palette, which draws again with the window while it is open.
    pub(in crate::workspace) palette: WeakEntity<CommandPalette>,
    /// The file picker, which the server's searches go to while it is open.
    pub(in crate::workspace) files: WeakEntity<FilePicker>,
}

impl Modals {
    pub(in crate::workspace) fn new() -> Self {
        Self {
            sdk_question: Weak::new(),
            palette: WeakEntity::new_invalid(),
            files: WeakEntity::new_invalid(),
        }
    }
}
