//! What tern's tools let the agent of a workflow step do. The step is part of a plan, which says
//! what the agent is told and what it may change, and the tools hold it to that:
//!
//! - It never sees another step's thread. What it should know of another's work is in its prompt,
//!   so two agents who answer the same question cannot read each other's answer.
//! - In approval-required mode it only reads: a tool that changes or sends something is refused.
//!   Its thread is in no list, so no one watches what it asks for, and Claude runs tern's tools
//!   there without asking.

use serde_json::Value;

use super::delegation::failure;
use super::{AgentTools, text};

/// Whether the thread, as its shell or a listing reads, is a workflow step's.
pub(crate) fn is_step(thread: &Value) -> bool {
    thread["lineage"]["workflowStep"] == true
}

/// Whether the catalog's `tool` changes nothing. Reading a thread does not say so, because a
/// thread's own children count as read by it, and a step that only reads has none.
fn reads(tool: &Value) -> bool {
    tool["annotations"]["readOnlyHint"] == true || text(tool, "name") == "tern_thread_read"
}

/// Whether the thread is a step's that only reads, as its plan had it start. A person who gives it
/// more access gives it the other tools too.
fn only_reads(shell: &Value) -> bool {
    is_step(shell) && text(shell, "runtimeMode") == "approval-required"
}

impl AgentTools<'_> {
    /// Refuses `tool` to a step that only reads, when it does more than that.
    pub(crate) async fn check_step(&self, tool: &Value) -> Result<(), String> {
        let Some(caller) = self.caller.thread_id().filter(|_| !reads(tool)) else {
            return Ok(());
        };
        if !only_reads(&self.shell(caller).await?) {
            return Ok(());
        }
        Err(failure(
            "capability_denied",
            format!(
                "{} is refused: this thread is a workflow's step that only reads, so it cannot \
                 change or send anything. Say in your answer what you would have done.",
                text(tool, "name")
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_supervised_step_is_held_to_reading() {
        let thread = |mode: &str, step: Value| json!({ "runtimeMode": mode, "lineage": { "workflowStep": step } });
        assert!(only_reads(&thread("approval-required", json!(true))));
        // A person looks over what a supervised thread of their own asks for.
        assert!(!only_reads(&thread("approval-required", Value::Null)));
        for mode in ["auto-accept-edits", "auto", "full-access"] {
            assert!(!only_reads(&thread(mode, json!(true))), "{mode}");
        }
    }

    #[test]
    fn every_tool_that_says_it_only_reads_is_left_to_a_step() {
        let named = |name: &str| {
            let tool = super::super::TOOLS
                .iter()
                .find(|tool| text(tool, "name") == name);
            reads(tool.unwrap())
        };
        for name in [
            "read_issue",
            "list_issues",
            "tern_thread_read",
            "tern_thread_search",
        ] {
            assert!(named(name), "{name}");
        }
        for name in [
            "create_issue",
            "comment_on_issue",
            "delegate_task",
            "tern_thread_send",
            "schedule_task",
            "device_open",
            "preview_act",
        ] {
            assert!(!named(name), "{name}");
        }
    }
}
