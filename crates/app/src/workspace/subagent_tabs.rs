//! Subagents beside their thread: a row of the thread panel's Agents
//! section opens its subagent as a tab of the panel, in the same
//! conversation and composer the side chat uses, while the main view keeps
//! the thread. This departs from upstream, which opens the subagent's
//! thread in the main view (`docs/ui.md`, "Lineage").
//! `tern_thread_panel_view::subagent_tab` draws the tab's header.

use tern_core::panel::PanelTab;
use tern_providers_view::usage::provider_icon;
use tern_thread_panel_view::agents::StopSubagent;
use tern_thread_panel_view::subagent_tab::{
    self, Asks, CloseSubagent, ShowInMainView, SubagentTab,
};
use tern_ui::Sends;

use super::*;

#[cfg(test)]
mod tests;

impl Workspace {
    /// Shows `child`, a subagent of the thread on screen, in a tab of the
    /// panel, or the tab it has open already.
    pub(super) fn open_subagent_tab(&mut self, child: ThreadId, cx: &mut Context<Self>) {
        self.open_tab(self.panel().slot(), PanelTab::Subagent(child), cx);
        self.sync_beside_view(cx);
        cx.notify();
    }

    /// Opens `child`, a subagent of the thread on screen, in the main view
    /// in the thread's place, as upstream opens it.
    fn open_subagent_in_main_view(&mut self, child: ThreadId, cx: &mut Context<Self>) {
        let title = self.subagent_summary(&child, cx).title;
        let parent = self.listed_parent();
        self.select_unlisted(child, title, parent, cx);
    }

    /// The driver whose logo marks `tab` in the panel's strip: for a
    /// subagent, the provider that runs it, as its row in the Agents section
    /// picks it, and for a new one, the provider of the model its composer
    /// picked. `None` for another tab, or when the provider is not known,
    /// which keep the icon of their kind.
    pub(super) fn tab_driver(&self, tab: &PanelTab, cx: &App) -> Option<String> {
        match tab {
            PanelTab::Subagent(child) => self.subagent_summary(child, cx).driver,
            PanelTab::NewSubagent => {
                let parent = self.state.selected().cloned()?;
                let (model, _, _) = self.current_settings(&Target::NewSubagent(parent))?;
                let instance = model.0.get("instanceId")?.as_str()?;
                tern_providers_interface::instances::listed(instance, self.providers())?
                    .driver
                    .clone()
            }
            _ => None,
        }
    }

    /// The tab whose conversation the one beside the thread shows: the
    /// tab of the thread it has open, or the new subagent's while it starts
    /// one of the thread on screen.
    pub(super) fn beside_shown(&self, cx: &App) -> Option<PanelTab> {
        let view = self.stage.conversations.beside.read(cx);
        if let Some(thread) = view.open_thread() {
            return self
                .panel()
                .tabs()
                .tabs()
                .iter()
                .find(|tab| tab.thread() == Some(thread))
                .cloned();
        }
        view.subagent_draft_parent()
            .filter(|parent| self.state.selected() == Some(*parent))
            .map(|_| PanelTab::NewSubagent)
    }

    /// Points the conversation beside the thread at the tab that shows one:
    /// a side chat's or a subagent's thread, as the shell lists it and in
    /// its folder, or a new subagent of the thread on screen.
    pub(super) fn sync_beside_view(&mut self, cx: &mut Context<Self>) {
        let current = self.beside_shown(cx);
        let beside = self.panel().tabs().beside(current.as_ref());
        // A new subagent is named after the thread it starts from.
        let parent = (beside == Some(PanelTab::NewSubagent))
            .then(|| self.selected_thread())
            .flatten()
            .map(|parent| (parent.id.clone(), workflows::shown_title(parent, cx)));
        self.beside_target = match (&beside, &parent) {
            (Some(PanelTab::Subagent(child)), _) => Some(Target::Thread(child.clone())),
            (_, Some((parent, _))) => Some(Target::NewSubagent(parent.clone())),
            _ => None,
        };
        let shell = active_shell(&self.state);
        let thread = beside.as_ref().and_then(PanelTab::thread).cloned();
        let row = thread
            .as_ref()
            .and_then(|thread| shell.threads.iter().find(|row| &row.id == thread))
            .cloned();
        let folder = row
            .as_ref()
            .and_then(|row| tern_core::menus::thread_folder(row, &shell.projects))
            .map(str::to_owned)
            .or_else(|| self.thread_folder());
        let opened = self.stage.conversations.beside.update(cx, |view, cx| {
            let opened = view.open_thread() != thread.as_ref();
            match parent {
                Some((parent, title)) => view.start_subagent_draft(parent, title, cx),
                None if thread.is_none() => view.clear(cx),
                None if opened => view.open(thread.clone(), cx),
                None => {}
            }
            view.set_folder(folder, cx);
            view.set_shell_thread(row, cx);
            opened
        });
        if opened && let Some(backend) = self.backend() {
            backend.open_side_thread(thread);
        }
        // The window can be in the middle of a frame that shows it.
        self.show_beside_controls(cx);
    }

    /// Follows the tab that shows as it changes, which the panel's strip
    /// and its tabs' close buttons change without telling.
    pub(super) fn follow_beside_tab(&mut self, cx: &mut Context<Self>) {
        let current = self.beside_shown(cx);
        let wanted = self.panel().tabs().beside(current.as_ref());
        // What it shows without a tab, as a thread whose tab closed, goes.
        let view = self.stage.conversations.beside.read(cx);
        let stale = current.is_none()
            && (view.open_thread().is_some() || view.subagent_draft_parent().is_some());
        if wanted != current || stale {
            self.sync_beside_view(cx);
        }
    }

    /// The subagent's tab: its header over its conversation.
    pub(super) fn render_subagent_tab(&self, child: &ThreadId, cx: &Context<Self>) -> AnyElement {
        let tab = SubagentTab {
            child: child.clone(),
            summary: self.subagent_summary(child, cx),
            mark: provider_icon,
            conversation: self.stage.conversations.beside.clone().into_any_element(),
            asks: Asks::new(
                self.on_click(
                    |this, StopSubagent(command), _, cx| {
                        this.send(command, Origin::Conversation, cx);
                    },
                    cx,
                ),
                self.on_click(
                    |this, ShowInMainView(child), window, cx| {
                        this.stage.chrome.focus_handle.focus(window, cx);
                        this.open_subagent_in_main_view(child, cx);
                    },
                    cx,
                ),
                self.closes_subagent(cx),
            ),
        };
        subagent_tab::tab(tab, cx)
    }

    /// Lets the tab of a subagent, or the one that starts a new one, be closed.
    pub(super) fn closes_subagent(&self, cx: &Context<Self>) -> Sends<CloseSubagent> {
        self.on_click(
            |this, CloseSubagent(child), _, cx| {
                let tab = child.map_or(PanelTab::NewSubagent, PanelTab::Subagent);
                this.close_panel_tab(&tab, cx);
            },
            cx,
        )
    }
}
