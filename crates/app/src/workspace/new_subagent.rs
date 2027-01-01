//! Subagents the user starts. The panel's launcher opens a tab whose
//! conversation starts a subagent of the thread on screen with its first
//! message, on the model and modes its composer picks, which start from the
//! new thread defaults. The server makes it a child of the thread as an
//! agent's subagent is, so the Agents section lists it with its status and
//! Stop, and its tab turns into the subagent's once the shell lists it.
//! tern's own: upstream's subagents come only from the agent (#1171).

use tern_core::panel::PanelTab;
use tern_protocol::ids::MessageId;
use tern_thread_panel_view::subagent_tab::{self, NewSubagentTab};

use super::*;
use crate::state::CannotStart;

#[cfg(test)]
mod tests;

impl Workspace {
    /// Shows the tab that starts a subagent of the thread on screen, or the
    /// one it has open already. A new one starts from the new thread
    /// defaults.
    pub(super) fn open_new_subagent_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.selected().is_none() {
            return;
        }
        self.take(Input::Subagents(SubagentChange::OpenNew), cx);
        self.stage
            .conversations
            .beside
            .update(cx, |view, cx| view.focus_composer(window, cx));
        cx.notify();
    }

    /// Gives the first message of a subagent back to its composer, with why that cannot start.
    pub(super) fn subagent_not_started(
        &mut self,
        message: &MessageId,
        why: CannotStart,
        cx: &mut Context<Self>,
    ) {
        let reason = match why {
            CannotStart::NotConnected => t(cx).not_connected,
            CannotStart::NoModel => t(cx).no_model_to_start_with,
            CannotStart::ModeNotAllowed => {
                crate::settings_page::new_thread_defaults::text(cx).unsupported_launch_permissions
            }
        };
        let beside = &self.stage.conversations.beside;
        beside.update(cx, |view, cx| view.send_failed(message, reason.into(), cx));
    }

    /// The new subagent's tab: a header that says what it starts from,
    /// over the conversation whose first message starts it.
    pub(super) fn render_new_subagent_tab(&self, cx: &Context<Self>) -> AnyElement {
        let parent = self
            .selected_thread()
            .map(|thread| workflows::shown_title(thread, cx));
        let tab = NewSubagentTab {
            title: tern_panel_view::text::t(cx).surface_subagent,
            // As its tab in the strip.
            driver: self.tab_driver(&PanelTab::NewSubagent, cx),
            parent,
            mark: tern_providers_view::usage::provider_icon,
            conversation: self.stage.conversations.beside.clone().into_any_element(),
            close: self.closes_subagent(cx),
        };
        subagent_tab::new_tab(tab, cx)
    }
}
