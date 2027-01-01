//! The dialogs that the window has to find again.

use std::rc::Weak;

use gpui_kit::WeakEntity;
use tern_connections::servers::ServerKey;
use tern_core::panel::owners::Owner;
use tern_search_view::palette::{CommandPalette, FilePicker};

pub(in crate::workspace) struct Modals {
    /// The question whether to install the Claude Agent SDK, for as long as it is open:
    /// one covers every message that waits.
    pub(in crate::workspace) sdk_question: Weak<()>,
    /// The command palette, which draws again with the window while it is open.
    pub(in crate::workspace) palette: WeakEntity<CommandPalette>,
    /// The file picker that opened last.
    pub(in crate::workspace) files: Option<Files>,
}

/// A file picker with what it was opened for, where the user may be no longer by the time
/// they pick one.
pub(in crate::workspace) struct Files {
    /// It is gone once it closed.
    pub(in crate::workspace) picker: WeakEntity<FilePicker>,
    /// Whose files it lists.
    pub(in crate::workspace) server: ServerKey,
    /// The folder they are in, if there is one.
    pub(in crate::workspace) folder: Option<String>,
    /// Whose panel the file opens in.
    pub(in crate::workspace) owner: Owner,
    /// What the thread goes by, where the lists leave it out.
    pub(in crate::workspace) title: Option<String>,
}

impl Modals {
    pub(in crate::workspace) fn new() -> Self {
        Self {
            sdk_question: Weak::new(),
            palette: WeakEntity::new_invalid(),
            files: None,
        }
    }
}
