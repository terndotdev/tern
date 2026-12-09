//! Subagents still working when their turn ended (`carryoverSubagents`): the next turn on the
//! same session takes them back, and an end the agent reports between turns shows on them.

use std::collections::HashSet;

use serde_json::Value;

use super::super::state::State;
use super::super::{Session, now};
use super::SubagentKey;
use crate::adapter::flavor::{SubagentStatus, ToolCallFiles};
use crate::model::AcpParsedSessionEvent;
use crate::model::parse_session_update_event;

/// `AcpCarryoverSubagents`.
#[derive(Debug, Clone)]
pub(crate) struct Carryover {
    pub session_id: String,
    /// The root's subscriber keeps ingesting, so late child ends can still show.
    pub projects_late_terminals: bool,
    pub subagents: Vec<SubagentKey>,
}

impl Session {
    /// The carryover a turn that ended `status` leaves: its subagents with work pending.
    pub(crate) fn carry_over_subagents(&self, state: &mut State, completed: bool) {
        let Some(turn) = state.active_turn.as_ref() else {
            return;
        };
        let subagents: Vec<SubagentKey> = turn
            .subagents
            .keys()
            .into_iter()
            .filter(|key| {
                state
                    .subagents
                    .get(*key)
                    .is_some_and(|subagent| subagent.has_pending_work())
            })
            .collect();
        if subagents.is_empty() {
            return;
        }
        let Some(session_id) = state.active_session_id.clone() else {
            return;
        };
        state.carryover = Some(Carryover {
            session_id,
            projects_late_terminals: completed,
            subagents,
        });
    }

    /// A new turn on `session_id` takes the carryover's subagents back; returns them, for
    /// [`Self::project_deferred_carryover_terminals`]. Subagents nothing names any more go.
    pub(crate) fn take_carryover(&self, state: &mut State, session_id: &str) -> Vec<SubagentKey> {
        let carryover = state.carryover.take();
        let mut taken = Vec::new();
        if let Some(carryover) = carryover.filter(|carryover| carryover.session_id == session_id)
            && let Some(turn) = state.active_turn.as_mut()
        {
            for key in carryover.subagents {
                let Some(subagent) = state.subagents.get(key) else {
                    continue;
                };
                turn.subagents
                    .by_task
                    .set(&subagent.task.native_task_id, key);
                if let Some(child) = &subagent.child_session_id {
                    turn.subagents.by_session.insert(child.clone(), key);
                }
                taken.push(key);
            }
        }
        let live: HashSet<SubagentKey> = taken
            .iter()
            .copied()
            .chain(state.trailing_transcript_drains.iter().copied())
            .collect();
        state.subagents.retain(&live);
        taken
    }

    /// `mutateCarryoverSubagentStatus`: the status, without showing it.
    fn mutate_carryover_status(
        &self,
        state: &mut State,
        key: SubagentKey,
        status: SubagentStatus,
        result: Option<String>,
    ) {
        let Some(subagent) = state.subagents.get_mut(key) else {
            return;
        };
        let result = result
            .filter(|result| !result.is_empty())
            .or_else(|| subagent.task.result.clone())
            .or_else(|| {
                (!subagent.assistant_text.is_empty()).then(|| subagent.assistant_text.clone())
            });
        subagent.task.settle(status, result, &now());
    }

    /// `projectCarryoverSubagentStatus`: the status, shown.
    pub(crate) fn project_carryover_status(
        &self,
        state: &mut State,
        key: SubagentKey,
        status: SubagentStatus,
        result: Option<String>,
    ) {
        if status.is_terminal() {
            self.stop_transcript_followers(state, key);
            self.drain_transcript(state, key, true);
            self.start_trailing_transcript_drain(state, key, status);
        }
        self.flush_subagent_assistant(state, key);
        self.mutate_carryover_status(state, key, status, result);
        let Some(subagent) = state.subagents.get(key) else {
            return;
        };
        let parent = subagent.parent_provider_thread_id.clone();
        let updated_at = subagent.task.updated_at.clone();
        self.emit_subagent_rows(state, key, &parent, &updated_at);
        if status.is_terminal()
            && let Some(subagent) = state.subagents.get_mut(key)
        {
            subagent.terminal_status_projected = true;
        }
    }

    /// `updateCarryoverSubagentStatus`: the carried-over subagent a task or child session
    /// names takes `status`; true when one matched.
    pub(crate) fn update_carryover_status(
        &self,
        state: &mut State,
        id: &str,
        status: SubagentStatus,
        result: Option<String>,
        project: bool,
    ) -> bool {
        let Some(carryover) = &state.carryover else {
            return false;
        };
        let Some(key) = carryover.subagents.iter().copied().find(|key| {
            state.subagents.get(*key).is_some_and(|subagent| {
                subagent.task.native_task_id == id
                    || subagent.child_session_id.as_deref() == Some(id)
            })
        }) else {
            return false;
        };
        let Some(subagent) = state.subagents.get(key) else {
            return false;
        };
        if subagent.task.status == status {
            if project && !subagent.terminal_status_projected {
                self.project_carryover_status(state, key, status, result);
            }
            return true;
        }
        if !subagent.task.status.blocks_settlement() {
            return false;
        }
        if project {
            self.project_carryover_status(state, key, status, result);
        } else {
            self.mutate_carryover_status(state, key, status, result);
        }
        true
    }

    /// The ends of carried-over subagents a root update reports between turns. True when one
    /// showed or was recorded.
    pub(crate) fn carryover_subagent_ends(&self, state: &mut State, notification: &Value) -> bool {
        let kind = notification["update"]["sessionUpdate"].as_str();
        if !self.flavor.reports_subagents()
            || !matches!(kind, Some("tool_call" | "tool_call_update"))
        {
            return false;
        }
        let project = state.carryover.as_ref().is_some_and(|carryover| {
            state.active_session_id.as_deref() == Some(carryover.session_id.as_str())
                && carryover.projects_late_terminals
        });
        let mut ended = false;
        // The update is read alone, not merged with the call it updates: this matches upstream
        // on purpose (`handleSessionUpdate`'s carryover ends), revisit after the 18k switch.
        for event in parse_session_update_event(notification).events {
            let AcpParsedSessionEvent::ToolCallUpdated { tool_call, .. } = event else {
                continue;
            };
            let tool_call = self
                .flavor
                .normalize_tool_call(tool_call, ToolCallFiles::Unread);
            let Some(update) = self.subagent_update(&tool_call) else {
                continue;
            };
            if !update.status.is_terminal() {
                continue;
            }
            ended |= self.update_carryover_status(
                state,
                &update.native_task_id,
                update.status,
                update.result.clone(),
                project,
            );
            if let Some(child) = &update.child_session_id {
                ended |= self.update_carryover_status(
                    state,
                    child,
                    update.status,
                    update.result,
                    project,
                );
            }
        }
        ended
    }

    /// `projectDeferredCarryoverTerminals`: ends recorded between turns show once a turn takes
    /// the subagents back.
    pub(crate) fn project_deferred_carryover_terminals(
        &self,
        state: &mut State,
        subagents: &[SubagentKey],
    ) {
        for key in subagents {
            let Some(subagent) = state.subagents.get(*key) else {
                continue;
            };
            if subagent.task.status.blocks_settlement() || subagent.terminal_status_projected {
                continue;
            }
            let (status, result) = (subagent.task.status, subagent.task.result.clone());
            self.project_carryover_status(state, *key, status, result);
        }
    }
}
