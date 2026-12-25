//! Renaming the thread selected in the sidebar from the keyboard, as the
//! desktop's file manager renames what is selected. The key is
//! `crate::keymap`'s, and the dialog is the one the thread's menu opens.

use super::*;

impl Workspace {
    /// The thread the rename shortcut is for: the one the sidebar shows as
    /// selected. There is none while several are picked, or while a search or
    /// a folded group leaves it out of the list.
    fn thread_to_rename(&self) -> Option<&ThreadShell> {
        let thread = match self.picked.threads() {
            [] => self.selected.as_ref()?,
            [picked] => picked,
            _ => return None,
        };
        let mut threads = self.shell().threads.iter();
        threads.find(|row| &row.id == thread && self.sidebar.lists(thread))
    }

    /// Takes a press of the rename shortcut while the sidebar itself has
    /// focus, as after a click on a thread. Its search field and its buttons
    /// are inside it and keep the key, whether Return ends a composition,
    /// searches or presses the button.
    ///
    /// As with [`Self::press_close_tab`], the shortcut comes before the key
    /// event that says whether the key repeats, so it waits for that event.
    pub(super) fn press_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.propagate();
        if !self.sidebar_focus.is_focused(window) || self.thread_to_rename().is_none() {
            return;
        }
        self.rename_press.press();
        // Dispatched without a key event, it renames as its turn ends.
        cx.defer_in(window, |this, window, cx| {
            if this.rename_press.settle() {
                this.rename_selected(window, cx);
            }
        });
    }

    /// Takes the key event of a press of the rename shortcut. Only a fresh
    /// press renames: the Return that saved a title may still be held as focus
    /// comes back to the sidebar.
    pub(super) fn rename_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(renames) = self.rename_press.key_down(event.is_held) else {
            return;
        };
        cx.stop_propagation();
        if renames {
            self.rename_selected(window, cx);
        }
    }

    fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_to_rename() else {
            return;
        };
        let (id, title) = (thread.id.clone(), thread.title.clone().into());
        // The pointer often still rests on the row that was clicked.
        tern_ui::hover_card::dismiss_window(window, cx);
        rename_thread_dialog(id, title, cx.weak_entity(), window, cx);
    }
}

#[cfg(test)]
mod tests;
