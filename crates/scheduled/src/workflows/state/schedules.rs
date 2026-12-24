//! The schedules of a server that start its workflows by themselves.
//!
//! One keeps to the version it was saved with. A definition that was approved
//! again since starts as before until a person edits the schedule, which then
//! takes the version of now.

use jiff::tz::TimeZone;
use tern_protocol::ids::WorkflowTriggerId;
use tern_protocol::workflow::{
    WorkflowTrigger, WorkflowTriggerRef, WorkflowTriggerSwitchInput, WorkflowTriggersSnapshot,
};

use super::{Command, Followed, Sent, Workflows};

/// Where a schedule stands, as one word says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScheduleState {
    On,
    /// It is on, and started no run the last time it was due.
    Skipped,
    Off,
    /// The server no longer has the version it starts, so it starts nothing
    /// until a person edits it.
    Retired,
}

impl ScheduleState {
    pub fn of(trigger: &WorkflowTrigger) -> Self {
        let ran = trigger.last_run.as_ref().map(|run| &run.due_at);
        let skipped = trigger.skipped.first().map(|skipped| &skipped.due_at);
        match trigger {
            _ if trigger.retired => Self::Retired,
            _ if !trigger.enabled => Self::Off,
            // The server writes every time the same way, so they sort as text.
            _ if skipped > ran => Self::Skipped,
            _ => Self::On,
        }
    }
}

impl Workflows {
    /// How the schedules stand. `None` on a server that keeps no definitions, as
    /// an older one, and until it says so.
    pub fn schedules(&self) -> Option<&Followed<WorkflowTriggersSnapshot>> {
        self.schedules.as_ref()
    }

    /// The schedules in the order they were made.
    pub fn triggers(&self) -> &[WorkflowTrigger] {
        let held = self.schedules.as_ref().and_then(Followed::held);
        held.map_or(&[], |held| &held.triggers)
    }

    /// The server's zone, whose wall clock a time of day is read on, when tern
    /// knows it.
    pub fn time_zone(&self) -> Option<TimeZone> {
        let held = self.schedules.as_ref().and_then(Followed::held)?;
        TimeZone::get(&held.time_zone).ok()
    }

    pub fn trigger(&self, id: &WorkflowTriggerId) -> Option<&WorkflowTrigger> {
        let mut triggers = self.triggers().iter();
        triggers.find(|trigger| trigger.trigger_id == *id)
    }

    /// The version `trigger` would start with once it is edited, when that is
    /// not the one it starts with now.
    pub fn newer_version(&self, trigger: &WorkflowTrigger) -> Option<u32> {
        let offered = self.offered(&trigger.workflow)?.version;
        (offered != trigger.version).then_some(offered)
    }

    /// Whether the server can change a schedule now.
    pub fn can_schedule(&self) -> bool {
        self.schedules.as_ref().is_some_and(Followed::is_current)
    }

    /// Turns the schedule `id` on or off.
    pub fn switch_schedule(&self, id: &WorkflowTriggerId, on: bool) -> Option<Command> {
        let trigger = self.trigger(id).filter(|_| self.can_schedule())?;
        (trigger.enabled != on).then(|| {
            Command::SwitchTrigger(WorkflowTriggerSwitchInput {
                trigger_id: id.clone(),
                enabled: on,
            })
        })
    }

    /// Deletes the schedule `id`. The runs it started stay.
    pub fn delete_schedule(&self, id: &WorkflowTriggerId) -> Option<Command> {
        let trigger = self.trigger(id).filter(|_| self.can_schedule())?;
        Some(Command::DeleteTrigger(WorkflowTriggerRef {
            trigger_id: trigger.trigger_id.clone(),
        }))
    }

    /// The command about the schedule `id` that is on its way or failed.
    pub fn command_on_schedule(&self, id: &WorkflowTriggerId) -> Option<&Sent> {
        let mut commands = self.commands.iter();
        commands.find(|sent| sent.command.trigger() == Some(id))
    }

    /// Whether to ask for the schedules again.
    pub(crate) fn reload_triggers(&mut self) -> bool {
        self.schedules.as_mut().is_some_and(Followed::reload)
    }

    pub(super) fn receive_triggers(&mut self, triggers: WorkflowTriggersSnapshot) {
        let Some(schedules) = &mut self.schedules else {
            return;
        };
        if !schedules.receive(triggers, |sent| sent.revision) {
            return;
        }
        let triggers = schedules.held.iter().flat_map(|held| &held.triggers);
        let on = |id: &WorkflowTriggerId| {
            let trigger = triggers.clone().find(|trigger| trigger.trigger_id == *id);
            trigger.map(|trigger| trigger.enabled)
        };
        // One whose answer got lost was carried out after all.
        self.commands.retain(|sent| {
            sent.failure.is_none()
                || match &sent.command {
                    Command::SwitchTrigger(input) => {
                        on(&input.trigger_id).is_some_and(|on| on != input.enabled)
                    }
                    Command::DeleteTrigger(input) => on(&input.trigger_id).is_some(),
                    _ => true,
                }
        });
    }

    /// Takes in how a command left `trigger`, until the server sends them all.
    pub(super) fn scheduled(&mut self, trigger: Box<WorkflowTrigger>) {
        let held = self.schedules.as_mut();
        let Some(held) = held.and_then(|schedules| schedules.held.as_mut()) else {
            return;
        };
        let mut known = held.triggers.iter_mut();
        match known.find(|known| known.trigger_id == trigger.trigger_id) {
            Some(known) if known.configuration_version < trigger.configuration_version => {
                *known = *trigger;
            }
            // All of them came first, with this one or what became of it since.
            Some(_) => {}
            None => held.triggers.push(*trigger),
        }
    }

    pub(super) fn unscheduled(&mut self, id: &WorkflowTriggerId) {
        let held = self.schedules.as_mut();
        if let Some(held) = held.and_then(|schedules| schedules.held.as_mut()) {
            held.triggers.retain(|trigger| trigger.trigger_id != *id);
        }
    }
}

#[cfg(test)]
mod tests;
