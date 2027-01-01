//! Opening and renaming what is selected from the keyboard: the thread in the
//! sidebar, or the workflow run that is open.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use tern_protocol::ids::WorkflowRunId;
use tern_scheduled_view::workflows as workflows_view;

use super::*;

/// The key contexts that the rename key works in: the sidebar's and the
/// Workflows page's.
pub(crate) const RENAME_CONTEXT: &str = "Sidebar || WorkflowsPage";

/// What the rename key is for where the focus is.
enum Selected<'a> {
    Thread(&'a ThreadShell),
    Run(WorkflowRunId),
}

impl Workspace {
    /// The one thread the sidebar shows as selected. There is none while
    /// several are picked, a search or folded group hides the row, or the
    /// workflows have the threads' place.
    fn selected_sidebar_thread(&self) -> Option<&ThreadShell> {
        if self.sidebar_tab() != Tab::Threads {
            return None;
        }
        let thread = match self.state.picked().threads() {
            [] => self.state.selected()?,
            [picked] => picked,
            _ => return None,
        };
        let mut threads = self.shell().threads.iter();
        threads.find(|row| &row.id == thread && self.stage.chrome.sidebar.list.lists(thread))
    }

    /// What is selected while the sidebar itself has the focus, or the
    /// Workflows page: a click on a run leaves it there. In the sidebar the open
    /// run shows as the selected one, as an open thread does.
    fn selected_for_rename(&self, window: &Window, cx: &App) -> Option<Selected<'_>> {
        let workflows = self.state.workflows()?;
        let page = self.open_workflows_page();
        let page = page.filter(|_| self.shown() == Shown::Workflows);
        if !self.stage.chrome.sidebar.focus.is_focused(window) {
            let run = page?.read(cx).selected_run(workflows, window)?;
            return Some(Selected::Run(run));
        }
        match self.sidebar_tab() {
            Tab::Threads => self.selected_sidebar_thread().map(Selected::Thread),
            Tab::Workflows => {
                let open = page.and(workflows.open_run())?;
                Some(Selected::Run(open.id().clone()))
            }
        }
    }

    /// Takes a press of the rename shortcut while the sidebar itself has
    /// focus, as after a click on a thread, or the Workflows page, as after one
    /// on a run. Their fields and buttons are inside them and keep the key,
    /// whether Return ends a composition, searches or presses the button.
    ///
    /// As with [`Self::press_close_tab`], the shortcut comes before the key
    /// event that says whether the key repeats, so it waits for that event.
    pub(in crate::workspace) fn press_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.propagate();
        if self.selected_for_rename(window, cx).is_none() {
            return;
        }
        let mut press = self.state.rename_press();
        press.press();
        self.take_quietly(Input::Sidebar(SidebarChange::RenamePress(press)), cx);
        // Dispatched without a key event, it renames as its turn ends.
        cx.defer_in(window, |this, window, cx| {
            let mut press = this.state.rename_press();
            let renames = press.settle();
            this.take_quietly(Input::Sidebar(SidebarChange::RenamePress(press)), cx);
            if renames {
                this.rename_selected(window, cx);
            }
        });
    }

    /// Whether the key `event` was the rename shortcut's. Its repeats, as of a
    /// Return still held after it saved a title, are ignored.
    pub(in crate::workspace) fn rename_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut press = self.state.rename_press();
        let Some(renames) = press.key_down(event.is_held) else {
            return false;
        };
        self.take_quietly(Input::Sidebar(SidebarChange::RenamePress(press)), cx);
        cx.stop_propagation();
        if renames {
            self.rename_selected(window, cx);
        }
        true
    }

    /// A rename binding (including a remapped one) gets first choice. Where
    /// Return isn't the desktop's rename key, it opens the row like a click.
    pub(super) fn sidebar_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.rename_key_down(event, window, cx)
            && crate::keymap::RENAME_KEY != "enter"
            && event.keystroke.key == "enter"
            && !event.keystroke.modifiers.modified()
            && !event.is_held
            && self.stage.chrome.sidebar.focus.is_focused(window)
            && let Some(thread) = self.selected_sidebar_thread()
        {
            self.click_thread(thread.id.clone(), Modifiers::default(), window, cx);
            cx.stop_propagation();
        }
    }

    fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self.selected_for_rename(window, cx) else {
            return;
        };
        match selected {
            Selected::Thread(thread) => {
                let Some(server) = self.servers().active_key().cloned() else {
                    return;
                };
                let title = thread.title.clone().into();
                let thread = ServerThread::new(server, thread.id.clone());
                // The pointer often still rests on the row that was clicked.
                tern_ui::hover_card::dismiss_window(window, cx);
                rename_thread_dialog(thread, title, cx.weak_entity(), window, cx);
            }
            Selected::Run(run) => {
                if let Some(link) = self.stage.pages.workflows_link.clone() {
                    workflows_view::rename(link, run, window, cx);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
