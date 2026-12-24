//! What tern's tools let the agent of a workflow step do. The step is part of a plan, which says
//! what the agent is told and what it may change, and the tools hold it to that:
//!
//! - It never sees another step's thread, nor a workflow's run, which has what every step said. What
//!   it should know of another's work is in its prompt, so two agents who answer the same question
//!   cannot read each other's answer.
//! - In approval-required mode it only reads: a tool that changes or sends something is refused.
//!   Its thread is in no list, so no one watches what it asks for, and Claude runs tern's tools
//!   there without asking.
//! - In any other mode it can also check its own work in a preview, on a device or in the Mac app.
//!   It never starts other work or sends anything, such as an issue or a message to a thread: what
//!   comes of a step is for its plan to say, and what leaves this computer for a person.

use serde_json::Value;

use super::delegation::failure;
use super::{AgentTools, html, preview, text, workflows};

/// Whether the thread, as its shell or a listing reads, is a workflow step's.
pub(crate) fn is_step(thread: &Value) -> bool {
    thread["lineage"]["workflowStep"] == true
}

/// Whether the catalog's `tool` changes nothing and shows no other step's work. Reading a thread
/// does not say so, because a thread's own children count as read by it, and a step that only reads
/// has none.
fn reads(tool: &Value) -> bool {
    let name = text(tool, "name");
    !workflows::is_tool(name)
        && (tool["annotations"]["readOnlyHint"] == true || name == "tern_thread_read")
}

/// Whether the catalog's `tool` shows an agent what it made, and does nothing beyond that.
fn checks_work(tool: &Value) -> bool {
    let name = text(tool, "name");
    name.starts_with("device_")
        || name.starts_with("mac_app_")
        || preview::is_tool(name)
        || html::is_tool(name)
}

/// Why the thread may not use `tool`, when it is a step's and the tool does more than the step
/// may. A person who gives a step that only reads more access lets it check its work too.
fn refused(shell: &Value, tool: &Value) -> Option<&'static str> {
    if !is_step(shell) || reads(tool) {
        None
    } else if workflows::is_tool(text(tool, "name")) {
        Some("so it can neither see nor start workflow runs")
    } else if text(shell, "runtimeMode") == "approval-required" {
        Some("that only reads, so it cannot change or send anything")
    } else if checks_work(tool) {
        None
    } else {
        Some("so it cannot start other work, or send or publish anything")
    }
}

impl AgentTools<'_> {
    /// Refuses `tool` to a step that may not use it.
    pub(crate) async fn check_step(&self, tool: &Value) -> Result<(), String> {
        let Some(caller) = self.caller.thread_id().filter(|_| !reads(tool)) else {
            return Ok(());
        };
        let Some(why) = refused(&self.shell(caller).await?, tool) else {
            return Ok(());
        };
        Err(failure(
            "capability_denied",
            format!(
                "{} is refused: this thread is a workflow's step {why}. Say in your answer what \
                 you would have done.",
                text(tool, "name")
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(name: &str) -> &'static Value {
        let mut tools = super::super::TOOLS.iter();
        tools.find(|tool| text(tool, "name") == name).unwrap()
    }

    #[test]
    fn a_step_sends_nothing_and_checks_its_work_only_when_it_may_change_something() {
        let thread = |mode: &str, step: Value| json!({ "runtimeMode": mode, "lineage": { "workflowStep": step } });
        let modes = ["auto-accept-edits", "auto", "full-access"];
        for name in [
            "create_issue",
            "comment_on_issue",
            "tern_thread_launch",
            "tern_thread_send",
            "delegate_task",
            "schedule_task",
            "watch_pull_request",
            "start_workflow",
            "read_workflow_run",
            "list_workflows",
        ] {
            for mode in modes.into_iter().chain(["approval-required"]) {
                assert!(refused(&thread(mode, json!(true)), tool(name)).is_some());
                // A person looks over what a thread of their own does.
                assert_eq!(refused(&thread(mode, Value::Null), tool(name)), None);
            }
        }
        for name in ["device_open", "preview_act", "mac_app_click"] {
            for mode in modes {
                assert_eq!(refused(&thread(mode, json!(true)), tool(name)), None);
            }
            let supervised = thread("approval-required", json!(true));
            assert!(refused(&supervised, tool(name)).is_some(), "{name}");
        }
    }

    #[test]
    fn every_tool_that_says_it_only_reads_is_left_to_a_step() {
        let named = |name: &str| reads(tool(name));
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
            "read_workflow_run",
        ] {
            assert!(!named(name), "{name}");
        }
    }
}
