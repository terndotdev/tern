//! The subagents of a thread, as the agents section lists them: which there
//! are, how each stands, what runs it and how it stops, whether their group is
//! open and how many of them show.

use std::collections::HashMap;

use jiff::Timestamp;
use tern_core::command;
use tern_core::timestamps::Elapsed;
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::server::ServerProvider;
use tern_protocol::shell::{RelationshipToParent, ShellThreadStatus, ThreadShell};
use tern_protocol::thread::{Subagent, SubagentOrigin, SubagentStatus};
use tern_providers_interface::instances;

const INITIAL_COUNT: usize = 6;
const PAGE_COUNT: usize = 12;

/// How much of the group of a thread's subagents shows. It opens on its own
/// while a subagent is at work, so the user can watch and stop it, and folds
/// again after, unless the user opened or folded it. Open, it shows every
/// subagent at work, then those that ended, a page at a time.
pub struct SubagentsFold {
    /// Whether the user opened or folded it, `None` while it is as it would
    /// be on its own.
    choice: Option<bool>,
    visible: usize,
}

/// What the user does to the group they see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    /// To open it if they saw it folded, and to fold it if not, with a subagent at work or
    /// none then.
    Toggle { working: bool },
    /// To show another page after this many rows.
    ShowMore { shown: usize },
}

impl Default for SubagentsFold {
    fn default() -> Self {
        Self {
            choice: None,
            visible: INITIAL_COUNT,
        }
    }
}

impl SubagentsFold {
    /// Whether the group is open, with a subagent at work or none.
    pub fn is_open(&self, working: bool) -> bool {
        self.choice.unwrap_or(working)
    }

    /// How many of `groups` show, those at work first.
    pub fn visible_count(&self, groups: &AgentGroups<'_>) -> usize {
        if self.is_open(groups.is_working()) {
            self.visible.max(groups.active.len()).min(groups.total())
        } else {
            0
        }
    }

    /// How many more of `groups` the next page adds.
    pub fn next_count(&self, groups: &AgentGroups<'_>) -> usize {
        if self.is_open(groups.is_working()) {
            (groups.total() - self.visible_count(groups)).min(PAGE_COUNT)
        } else {
            0
        }
    }

    pub fn take(&mut self, fold: Fold) {
        match fold {
            Fold::Toggle { working } => self.toggle(working),
            Fold::ShowMore { shown } => self.show_more(shown),
        }
    }

    /// Opens the group the user saw folded, or folds the one they saw open,
    /// with a subagent at work or none then. It keeps how many it shows. A
    /// group put back as it would be on its own follows the subagents again,
    /// so folding the ones that ended does not hide the next one to start.
    fn toggle(&mut self, working: bool) {
        let open = !self.is_open(working);
        self.choice = (open != working).then_some(open);
    }

    /// Shows one more page after the `shown` rows, and stays open for it once
    /// the subagents at work end.
    fn show_more(&mut self, shown: usize) {
        self.visible = shown.saturating_add(PAGE_COUNT);
        self.choice = Some(true);
    }
}

/// A subagent of a thread: its own thread, with what the shell and the
/// parent's projection say of it.
pub struct AgentRow<'a> {
    pub child: &'a ThreadId,
    pub shell: Option<&'a ThreadShell>,
    pub record: Option<&'a Subagent>,
}

impl AgentRow<'_> {
    pub fn status(&self) -> SubagentStatus {
        if let Some(activity) = self.shell.and_then(|row| row.activity_run_status) {
            return shell_status(activity);
        }
        match (self.record, self.shell) {
            (Some(record), Some(shell))
                if !record.status.is_active() && shell.latest_run_id.is_some() =>
            {
                shell_status(shell.status)
            }
            (Some(record), _) => record.status,
            (None, Some(shell)) => shell_status(shell.status),
            (None, None) => SubagentStatus::Unknown,
        }
    }

    /// The driver that runs the subagent, whose logo marks its row, as
    /// upstream's lineage rows pick it: the driver of the provider instance
    /// that runs it, else the one its record names.
    pub fn driver<'b>(&'b self, providers: &'b [ServerProvider]) -> Option<&'b str> {
        let record = self.record;
        // An app-owned child runs as its own thread, on the model it picked.
        let picked = self
            .shell
            .filter(|_| record.is_some_and(|record| record.origin == SubagentOrigin::AppOwned))
            .and_then(|shell| shell.model_selection.0.get("instanceId")?.as_str());
        let instance = picked
            .or_else(|| record?.provider_instance_id.as_deref())
            .or_else(|| instances::instance(self.shell?));
        instance
            .and_then(|id| instances::listed(id, providers)?.driver.as_deref())
            .or_else(|| record.map(|record| record.driver.as_str()))
    }

    /// What the subagent is called, without the "Subagent:" an agent puts
    /// before it. `None` for one with no name.
    pub fn title(&self) -> Option<&str> {
        let title = self
            .shell
            .map(|child| child.title.as_str())
            .or_else(|| self.record.and_then(|record| record.title.as_deref()))
            .unwrap_or_default()
            .trim();
        let title = match title.split_once(':') {
            Some((prefix, title)) if prefix.eq_ignore_ascii_case("subagent") => title.trim(),
            _ => title,
        };
        (!title.is_empty()).then_some(title)
    }

    fn created_at(&self) -> Option<Timestamp> {
        self.shell
            .and_then(|shell| shell.created_at.parse().ok())
            .or_else(|| self.record?.started_at.as_deref()?.parse().ok())
    }

    /// How long it has worked as of `now`, or worked until it ended.
    pub fn elapsed(&self, now: Timestamp) -> Option<Elapsed> {
        let active = self.status().is_active();
        let shell_activity = self.shell.and_then(|shell| {
            shell
                .activity_run_started_at
                .as_deref()
                .or(shell.latest_run_started_at.as_deref())
        });
        let began = if self.record.is_none_or(|agent| !agent.status.is_active()) && active {
            shell_activity.or_else(|| self.record?.started_at.as_deref())
        } else {
            self.record
                .and_then(|agent| agent.started_at.as_deref())
                .or(shell_activity)
        };
        let start = began?.parse().ok()?;
        let end = if active {
            now
        } else {
            self.record
                .and_then(|agent| agent.completed_at.as_deref())
                .or_else(|| self.shell?.latest_run_completed_at.as_deref())?
                .parse()
                .ok()?
        };
        Some(Elapsed::between(start, end))
    }

    /// The command that stops it, while it runs and can be stopped.
    pub fn stop_command(&self) -> Option<Command> {
        let record = self.record?;
        if !self.status().is_active() || record.started_at.is_none() {
            return None;
        }
        match record.origin {
            SubagentOrigin::AppOwned => Some(command::stop_thread(self.child.clone())),
            SubagentOrigin::ProviderNative
                if record.status.is_active()
                    && record.driver == "claudeAgent"
                    && record.native_task_ref.as_ref().is_some_and(|task| {
                        task.strength == "strong"
                            && task.native_id.as_deref().is_some_and(|id| !id.is_empty())
                    }) =>
            {
                Some(Command::SubagentStop {
                    command_id: command::new_id(),
                    thread_id: record.thread_id.clone(),
                    run_id: record.run_id.clone()?,
                    subagent_id: record.id.clone(),
                })
            }
            _ => None,
        }
    }
}

fn shell_status(status: ShellThreadStatus) -> SubagentStatus {
    match status {
        ShellThreadStatus::Idle => SubagentStatus::Idle,
        ShellThreadStatus::Queued | ShellThreadStatus::Starting | ShellThreadStatus::Preparing => {
            SubagentStatus::Pending
        }
        ShellThreadStatus::Running => SubagentStatus::Running,
        ShellThreadStatus::Waiting => SubagentStatus::Waiting,
        ShellThreadStatus::Completed => SubagentStatus::Completed,
        ShellThreadStatus::Failed => SubagentStatus::Failed,
        ShellThreadStatus::Cancelled => SubagentStatus::Cancelled,
        ShellThreadStatus::Interrupted | ShellThreadStatus::RolledBack => {
            SubagentStatus::Interrupted
        }
        ShellThreadStatus::Unknown => SubagentStatus::Unknown,
    }
}

/// How many agents the section's heading says there are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadingCount {
    /// The subagents that run.
    Running(usize),
    /// Every agent the section lists.
    Listed(usize),
}

/// The subagents of a thread, the newest first: those at work, and those
/// that ended.
#[derive(Default)]
pub struct AgentGroups<'a> {
    pub active: Vec<AgentRow<'a>>,
    pub previous: Vec<AgentRow<'a>>,
}

impl<'a> AgentGroups<'a> {
    /// The subagents of `parent`, from its projection's records and the
    /// threads the shell lists.
    pub fn collect(
        parent: &ThreadId,
        projected: &'a [Subagent],
        shells: &'a [ThreadShell],
    ) -> Self {
        let projected = projected.iter().filter_map(|agent| {
            let child = agent.child_thread_id.as_ref()?;
            (&agent.thread_id == parent && child != parent).then_some((child, agent))
        });
        let mut children: HashMap<_, _> = HashMap::new();
        for (child, agent) in projected {
            let row = children.entry(child).or_insert_with(|| AgentRow {
                child,
                shell: None,
                record: None,
            });
            if row
                .record
                .is_none_or(|old| (&agent.updated_at, &agent.id.0) > (&old.updated_at, &old.id.0))
            {
                row.record = Some(agent);
            }
        }
        for shell in shells {
            if shell.deleted_at.is_some() || shell.lineage.side_chat == Some(true) {
                children.remove(&shell.id);
            } else if let Some(row) = children.get_mut(&shell.id) {
                row.shell = Some(shell);
            } else if &shell.id != parent
                && shell.lineage.parent_thread_id.as_ref() == Some(parent)
                && shell.lineage.relationship_to_parent == Some(RelationshipToParent::Subagent)
            {
                children.insert(
                    &shell.id,
                    AgentRow {
                        child: &shell.id,
                        shell: Some(shell),
                        record: None,
                    },
                );
            }
        }
        let mut rows: Vec<_> = children.into_values().collect();
        rows.sort_by_cached_key(|row| (std::cmp::Reverse(row.created_at()), row.child));
        let (active, previous) = rows
            .into_iter()
            .partition(|row| row.status().is_active() || row.status() == SubagentStatus::Unknown);
        Self { active, previous }
    }

    /// Those at work, then those that ended, as their group lists them.
    pub fn rows(&self) -> impl Iterator<Item = &AgentRow<'a>> {
        self.active.iter().chain(&self.previous)
    }

    pub fn total(&self) -> usize {
        self.active.len() + self.previous.len()
    }

    /// Whether any is at work, which opens their group.
    pub fn is_working(&self) -> bool {
        !self.active.is_empty()
    }

    /// How many run, without those that wait or have yet to start.
    pub fn running_count(&self) -> usize {
        self.active
            .iter()
            .filter(|row| row.status() == SubagentStatus::Running)
            .count()
    }

    /// How many that ended failed.
    pub fn failed_count(&self) -> usize {
        self.previous
            .iter()
            .filter(|row| row.status() == SubagentStatus::Failed)
            .count()
    }

    /// What the section's heading counts over these subagents and `handoffs`
    /// more agents. `None` for a section without a heading: the subagents'
    /// group names and counts itself, so only a section that lists handoffs
    /// too has one, and a folded one, which it opens again.
    pub fn heading(&self, handoffs: usize, folded: bool) -> Option<HeadingCount> {
        let running = self.running_count();
        if folded && running > 0 {
            Some(HeadingCount::Running(running))
        } else {
            (folded || handoffs > 0).then(|| HeadingCount::Listed(self.total() + handoffs))
        }
    }
}

#[cfg(test)]
mod tests;
