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
use crate::state::{Beside, BesideConversation};

#[cfg(test)]
mod tests;

impl Workspace {
    /// Shows `child`, a subagent of the thread on screen, in a tab of the
    /// panel, or the tab it has open already.
    pub(super) fn open_subagent_tab(&mut self, child: ThreadId, cx: &mut Context<Self>) {
        self.open_tab(self.panel().slot(), PanelTab::Subagent(child), cx);
    }

    /// Gives the conversation beside the thread what it shows now.
    pub(super) fn show_beside(&mut self, cx: &mut Context<Self>) {
        let BesideConversation { shows, row, folder } = self.state.beside();
        let view = &self.stage.conversations.beside;
        match shows {
            Beside::Nothing => view.update(cx, |view, cx| view.clear(cx)),
            Beside::Thread(thread) => view.update(cx, |view, cx| {
                view.open(Some(thread), cx);
                view.set_folder(folder, cx);
                view.set_shell_thread(row, cx);
            }),
            Beside::NewSubagent(parent) => {
                // It is named after the thread it starts from.
                let title = row.map(|parent| workflows::shown_title(&parent, cx));
                view.update(cx, |view, cx| {
                    view.start_subagent_draft(parent, title.unwrap_or_default(), cx);
                    view.set_folder(folder, cx);
                    view.set_shell_thread(None, cx);
                });
            }
        }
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
