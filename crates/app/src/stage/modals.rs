//! The dialogs that the window has to find again.

use std::rc::Weak;

use gpui_kit::{App, AppContext as _, Entity, WeakEntity};
use tern_connections::servers::ServerKey;
use tern_conversation_view::over::Over;
use tern_core::panel::owners::Owner;
use tern_search_view::palette::{CommandPalette, FilePicker};

use crate::state::Pane;

pub(crate) struct Modals {
    /// The question whether to install the Claude Agent SDK, for as long as it is open:
    /// one covers every message that waits.
    pub(crate) sdk_question: Weak<()>,
    /// The command palette, which draws again with the window while it is open.
    pub(crate) palette: WeakEntity<CommandPalette>,
    /// The file picker that opened last.
    pub(crate) files: Option<Files>,
    /// What each conversation has open over the window, the main one's first.
    over: [Entity<Over>; 2],
}

/// A file picker with what it was opened for, where the user may be no longer by the time
/// they pick one.
pub(crate) struct Files {
    /// It is gone once it closed.
    pub(crate) picker: WeakEntity<FilePicker>,
    /// Whose files it lists.
    pub(crate) server: ServerKey,
    /// The folder they are in, if there is one.
    pub(crate) folder: Option<String>,
    /// Whose panel the file opens in.
    pub(crate) owner: Owner,
    /// What the thread goes by, where the lists leave it out.
    pub(crate) title: Option<String>,
}

impl Modals {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self {
            sdk_question: Weak::new(),
            palette: WeakEntity::new_invalid(),
            files: None,
            over: [(); 2].map(|()| cx.new(|_| Over::default())),
        }
    }

    /// What the conversation in `pane` has open over the window.
    pub(crate) fn over(&self, pane: Pane) -> &Entity<Over> {
        let [main, beside] = &self.over;
        match pane {
            Pane::Main => main,
            Pane::Beside => beside,
        }
    }
}
