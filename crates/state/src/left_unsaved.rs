//! The files that servers went without the last edits of, of which the user is told.

use tern_conversation::file_save::SaveTarget;

use super::State;

/// The files whose server is gone without their last edits, which nobody chose to let go.
/// The edits are kept until tern ends, for when the server is there again. The user is told
/// of them until they put it away, or until the edits are saved or let go after all.
#[derive(Debug)]
pub struct LeftUnsaved {
    /// At least one, in the order in which their servers went.
    files: Vec<SaveTarget>,
    is_open: bool,
}

impl LeftUnsaved {
    pub fn files(&self) -> &[SaveTarget] {
        &self.files
    }

    /// Whether the files are listed, as the user asked.
    pub fn is_open(&self) -> bool {
        self.is_open
    }
}

/// What the user does with what they are told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftUnsavedChange {
    /// They have the files listed, or no longer.
    Open(bool),
    PutAway,
}

impl State {
    /// The files that servers went without the last edits of, while the user is told of any.
    pub fn left_unsaved(&self) -> Option<&LeftUnsaved> {
        self.window.left_unsaved()
    }

    /// Tells the user of `files` besides those they are told of already. It begins folded,
    /// as news does.
    pub(super) fn leave_unsaved(&mut self, files: Vec<SaveTarget>) {
        let told = self.window.left_unsaved_mut();
        let mut all = told.take().map(|told| told.files).unwrap_or_default();
        all.retain(|file| !files.contains(file));
        all.extend(files);
        if !all.is_empty() {
            *told = Some(LeftUnsaved {
                files: all,
                is_open: false,
            });
        }
    }

    pub(super) fn change_left_unsaved(&mut self, change: LeftUnsavedChange) {
        let told = self.window.left_unsaved_mut();
        match change {
            LeftUnsavedChange::Open(is_open) => {
                if let Some(told) = told {
                    told.is_open = is_open;
                }
            }
            LeftUnsavedChange::PutAway => *told = None,
        }
    }

    /// Lets go of the files whose edits are saved or let go by now, as once their server is
    /// there again.
    pub(super) fn follow_left_unsaved(&mut self) {
        let Some(mut told) = self.window.left_unsaved_mut().take() else {
            return;
        };
        let saves = self.window.file_saves();
        told.files.retain(|file| saves.pending(file));
        if !told.files.is_empty() {
            *self.window.left_unsaved_mut() = Some(told);
        }
    }
}
