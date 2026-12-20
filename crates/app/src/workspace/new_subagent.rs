//! Subagents the user starts. The panel's launcher opens a tab whose
//! conversation starts a subagent of the thread on screen with its first
//! message, on the model and modes its composer picks, which start from the
//! new thread defaults. The server makes it a child of the thread as an
//! agent's subagent is, so the Agents section lists it with its status and
//! Stop, and its tab turns into the subagent's once the shell lists it.
//! tern's own: upstream's subagents come only from the agent (#1171).

use gpui_kit::component::button::Button;
use tern_core::panel::{PanelTab, owners::Owner};
use tern_protocol::command::{
    CreatedBy, CreationSource, started_subagent_message, started_subagent_thread,
};
use tern_protocol::ids::{CommandId, MessageId};

use super::*;

#[cfg(test)]
mod tests;

/// A subagent the user started that the shell does not list yet.
pub(super) struct Starting {
    /// The thread it starts from, whose panel holds its tab.
    parent: ThreadId,
    child: ThreadId,
    /// Its first message, which comes back to its composer if the server
    /// refuses it.
    message: MessageId,
}

impl Workspace {
    /// Shows the tab that starts a subagent of the thread on screen, or the
    /// one it has open already. A new one starts from the new thread
    /// defaults.
    pub(super) fn open_new_subagent_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parent) = self.selected.clone() else {
            return;
        };
        let opened = self
            .panel
            .tabs
            .open(PanelTab::NewSubagent, &prefs::get(cx).panel_tools);
        if opened {
            self.subagent_overrides.remove(&parent);
        }
        self.sync_beside_view(cx);
        self.side_view
            .update(cx, |view, cx| view.focus_composer(window, cx));
        cx.notify();
    }

    /// Lets go of what a new subagent's tab picked, once it closed.
    pub(super) fn close_new_subagent_tab(&mut self) {
        if let Some(parent) = &self.selected {
            self.subagent_overrides.remove(parent);
        }
    }

    /// The `subagent.start` that starts a subagent of `parent` with its
    /// first message `text`, as `command`, or why it cannot start.
    pub(super) fn subagent_start(
        &self,
        parent: &ThreadId,
        command: CommandId,
        text: &str,
        cx: &App,
    ) -> Result<Command, String> {
        if self.backend().is_none() {
            return Err(t(cx).not_connected.into());
        }
        let (model, runtime, interaction) = self
            .current_settings(&Target::NewSubagent(parent.clone()))
            .ok_or_else(|| t(cx).no_model_to_start_with.to_owned())?;
        if !new_thread::permits_launch(&model, &runtime, self.providers()) {
            return Err(crate::settings_page::new_thread_defaults::text(cx)
                .unsupported_launch_permissions
                .into());
        }
        Ok(Command::SubagentStart {
            command_id: command,
            parent_thread_id: parent.clone(),
            model_selection: model,
            runtime_mode: runtime,
            interaction_mode: interaction,
            text: text.to_owned(),
            // The server names it from its message, as an agent's.
            title: None,
            created_by: CreatedBy::User,
            creation_source: CreationSource::Web,
        })
    }

    /// Waits for the subagent `command` starts from `parent` to be listed.
    pub(super) fn note_starting_subagent(&mut self, parent: &ThreadId, command: &CommandId) {
        self.starting_subagents.push(Starting {
            parent: parent.clone(),
            child: started_subagent_thread(command),
            message: started_subagent_message(command),
        });
    }

    /// Starts a subagent of `parent` with its first message `text`, as
    /// `command`, or gives the message back to the composer with why it
    /// cannot start.
    pub(super) fn start_new_subagent(
        &mut self,
        parent: &ThreadId,
        command: &CommandId,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        match self.subagent_start(parent, command.clone(), text, cx) {
            // It starts only with a server, so there is a backend.
            Ok(start) => {
                self.note_starting_subagent(parent, command);
                if let Some(backend) = self.backend() {
                    backend.dispatch(start);
                }
            }
            Err(reason) => {
                let message = started_subagent_message(command);
                self.side_view
                    .update(cx, |view, cx| view.send_failed(&message, reason, cx));
            }
        }
    }

    /// Forgets the subagent whose first message `message` the server
    /// refused.
    pub(super) fn subagent_refused(&mut self, message: &MessageId) {
        self.starting_subagents
            .retain(|starting| &starting.message != message);
    }

    /// Turns the tab of each new subagent the shell now lists into the
    /// subagent's, on its thread's panel, where it was.
    pub(super) fn sync_started_subagents(&mut self, cx: &mut Context<Self>) {
        let shell = active_shell(&self.servers);
        let (listed, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.starting_subagents)
            .into_iter()
            .partition(|starting| shell.threads.iter().any(|row| row.id == starting.child));
        self.starting_subagents = waiting;
        if listed.is_empty() {
            return;
        }
        for started in listed {
            self.subagent_overrides.remove(&started.parent);
            let child = PanelTab::Subagent(started.child);
            self.on_panel_of(Owner::Thread(started.parent), cx, |this, _| {
                this.panel.tabs.replace(&PanelTab::NewSubagent, child);
            });
        }
        self.sync_beside_view(cx);
        cx.notify();
    }

    /// The new subagent's tab: a header that says what it starts from,
    /// over the conversation whose first message starts it.
    pub(super) fn render_new_subagent_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        // The provider of the model it starts on, as its tab in the strip.
        let driver = self.tab_driver(&PanelTab::NewSubagent, cx);
        let logo = tern_providers_view::usage::provider_icon(driver.as_deref(), 14., cx);
        let theme = cx.theme();
        let title = tern_panel_view::text::t(cx).surface_subagent;
        let parent = self
            .selected_thread()
            .map(|thread| SharedString::from(thread.title.clone()));
        let close = Button::new("close-new-subagent-tab")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Close).size_3p5())
            .tooltip(t(cx).close_subagent)
            .on_click(
                cx.listener(|this, _, _, cx| this.close_panel_tab(&PanelTab::NewSubagent, cx)),
            );
        let header = h_flex()
            .h(px(36.))
            .flex_none()
            .items_center()
            .gap_1p5()
            .pl_3()
            .pr_1()
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_none().child(logo))
            .child(div().flex_none().text_xs().font_medium().child(title))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .children(parent),
            )
            .child(close);
        v_flex()
            .size_full()
            .child(header)
            .child(div().flex_1().min_h_0().child(self.side_view.clone()))
            .into_any_element()
    }
}
