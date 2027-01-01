//! Subagents that the user starts beside a thread. The first message in the tab of a new
//! one starts it, and the tab becomes the subagent's as the server lists that.

use std::collections::HashMap;

use tern_composer::command::Setting;
use tern_composer::new_thread::{self, Overrides};
use tern_core::Unique;
use tern_core::panel::PanelTab;
use tern_core::panel::owners::Owner;
use tern_protocol::command::{
    Command, CreatedBy, CreationSource, started_subagent_message, started_subagent_thread,
};
use tern_protocol::ids::{CommandId, MessageId, ThreadId};

use super::claude_setup::ToSend;
use super::sending::instance_of;
use super::{Effect, Out, Panel, State, TabChange, Target};

/// What the window knows of them by the thread each starts from, whichever server that is
/// on. Leaving a server or removing it ends none of it.
pub(super) struct Subagents {
    /// What the next one of a thread starts on, where the user picked that in its tab.
    chosen: HashMap<ThreadId, Overrides>,
    starting: Vec<Starting>,
}

/// One that was started and that its server does not list yet.
struct Starting {
    parent: ThreadId,
    child: ThreadId,
    /// Its first message, by which a refusal is known.
    message: MessageId,
    /// The tab it was started from, whose place it takes.
    tab: Option<Unique>,
}

impl Subagents {
    pub(super) fn none() -> Self {
        Self {
            chosen: HashMap::new(),
            starting: Vec::new(),
        }
    }

    pub(super) fn chosen_for(&self, parent: &ThreadId) -> Option<&Overrides> {
        self.chosen.get(parent)
    }

    /// The tab of the new subagent of `parent` closed, with what the user picked there.
    pub(super) fn tab_closed(&mut self, parent: &ThreadId) {
        self.chosen.remove(parent);
    }

    /// The one that `message` was to start does not.
    pub(super) fn refuse(&mut self, message: &MessageId) {
        self.starting
            .retain(|starting| starting.message != *message);
    }
}

/// What becomes of them.
pub enum SubagentChange {
    /// The user opens the tab that starts one from the thread on screen, or goes to the one
    /// there is.
    OpenNew,
    /// They pick this for the new one of a thread.
    Set { parent: ThreadId, setting: Setting },
    /// Its first message starts one, by this command.
    Start {
        parent: ThreadId,
        command: CommandId,
        text: String,
    },
}

/// Why a subagent cannot start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotStart {
    NotConnected,
    /// The server has no model to start it on.
    NoModel,
    /// The provider does not run in the mode that was picked.
    ModeNotAllowed,
}

impl State {
    pub(super) fn change_subagents(&mut self, change: SubagentChange) -> Out {
        let mut out = Out::nothing();
        match change {
            SubagentChange::OpenNew => {
                let Some(parent) = self.selected().cloned() else {
                    return out;
                };
                let hidden = self.window.panel_prefs().hidden;
                if !self.panel().tabs().contains(&PanelTab::NewSubagent) {
                    // It starts from the defaults.
                    self.window.subagents_mut().chosen.remove(&parent);
                }
                let panel = self.on_screen.panels_mut().shown_mut();
                panel.change(TabChange::Open(PanelTab::NewSubagent), &hidden);
            }
            SubagentChange::Set { parent, setting } => {
                self.on_screen.fail(None);
                let chosen = &mut self.window.subagents_mut().chosen;
                chosen.entry(parent).or_default().set(setting);
            }
            SubagentChange::Start {
                parent,
                command,
                text,
            } => match self.subagent_start(&parent, command.clone(), &text) {
                Ok(start) => {
                    self.await_subagent(parent, &command);
                    let Command::SubagentStart {
                        model_selection, ..
                    } = &start
                    else {
                        unreachable!("a subagent starts by its own command, not {start:?}");
                    };
                    let instance = instance_of(model_selection);
                    let message = started_subagent_message(&command);
                    let thread = started_subagent_thread(&command);
                    let send = ToSend::Message {
                        command: Box::new(start),
                        attachments: Vec::new(),
                        before: Vec::new(),
                    };
                    self.set_off(message, thread, instance, send, &mut out);
                }
                Err(why) => {
                    let message = started_subagent_message(&command);
                    out.effects
                        .push(Effect::SubagentNotStarted { message, why });
                }
            },
        }
        out
    }

    /// What starts a subagent of `parent` with its first message `text`, by `command`.
    fn subagent_start(
        &self,
        parent: &ThreadId,
        command: CommandId,
        text: &str,
    ) -> Result<Command, CannotStart> {
        let server = self.servers.active().ok_or(CannotStart::NotConnected)?;
        let settings = self.settings_for(&Target::NewSubagent(parent.clone()));
        let (model, runtime, interaction) = settings.ok_or(CannotStart::NoModel)?;
        let providers = server.config().map_or(&[][..], |config| &config.providers);
        if !new_thread::permits_launch(&model, &runtime, providers) {
            return Err(CannotStart::ModeNotAllowed);
        }
        Ok(Command::SubagentStart {
            command_id: command,
            parent_thread_id: parent.clone(),
            model_selection: model,
            runtime_mode: runtime,
            interaction_mode: interaction,
            text: text.to_owned(),
            // The server names it after its message, as an agent's.
            title: None,
            created_by: CreatedBy::User,
            creation_source: CreationSource::Web,
        })
    }

    fn await_subagent(&mut self, parent: ThreadId, command: &CommandId) {
        let panel = self.panel_of(&Owner::Thread(parent.clone()));
        let starting = Starting {
            tab: panel.and_then(Panel::new_subagent),
            child: started_subagent_thread(command),
            message: started_subagent_message(command),
            parent,
        };
        self.window.subagents_mut().starting.push(starting);
    }

    /// Gives each subagent that the server on screen lists now the tab that it was started
    /// from, on screen or not. Where that is gone, another new one stays as it is.
    pub(super) fn subagents_listed(&mut self) {
        let Some(server) = self.servers.active() else {
            return;
        };
        let rows = &server.shell().threads;
        let starting = &mut self.window.subagents_mut().starting;
        let listed: Vec<Starting> = starting
            .extract_if(.., |starting| {
                rows.iter().any(|row| row.id == starting.child)
            })
            .collect();
        let hidden = self.window.panel_prefs().hidden;
        for started in listed {
            let panels = self.on_screen.panels_mut();
            let panel = panels.of_mut(&Owner::Thread(started.parent.clone()));
            let from =
                panel.filter(|panel| started.tab.is_some() && panel.new_subagent() == started.tab);
            if let Some(panel) = from {
                let becomes = TabChange::Replace {
                    old: PanelTab::NewSubagent,
                    new: PanelTab::Subagent(started.child),
                };
                panel.change(becomes, &hidden);
                self.window.subagents_mut().chosen.remove(&started.parent);
            }
        }
    }
}
