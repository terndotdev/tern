//! Opening and renaming the thread selected in the sidebar from the keyboard.

use super::*;

impl Workspace {
    /// The one thread the sidebar shows as selected. There is none while
    /// several are picked, a search or folded group hides the row, or the
    /// workflows have the threads' place.
    fn selected_sidebar_thread(&self, cx: &App) -> Option<&ThreadShell> {
        if self.sidebar_tab(cx) != Tab::Threads {
            return None;
        }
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
        if !self.sidebar_focus.is_focused(window) || self.selected_sidebar_thread(cx).is_none() {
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

    /// A rename binding (including a remapped one) gets first choice. Where
    /// Return isn't the desktop's rename key, it opens the row like a click.
    /// Ignore repeats, including a still-held Return after saving a title.
    pub(super) fn sidebar_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(renames) = self.rename_press.key_down(event.is_held) {
            cx.stop_propagation();
            if renames {
                self.rename_selected(window, cx);
            }
        } else if crate::keymap::RENAME_KEY != "enter"
            && event.keystroke.key == "enter"
            && !event.keystroke.modifiers.modified()
            && !event.is_held
            && self.sidebar_focus.is_focused(window)
            && let Some(thread) = self.selected_sidebar_thread(cx)
        {
            self.click_thread(thread.id.clone(), Modifiers::default(), window, cx);
            cx.stop_propagation();
        }
    }

    fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.selected_sidebar_thread(cx) else {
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
