//! A common starting point for features that show fake threads.
use serde_json::json;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{ModelSelection, ShellThreadStatus, ThreadLineage, ThreadShell};

/// An idle thread with no activity or links.
pub fn thread(id: &str, project: &str, title: &str, created: &str) -> ThreadShell {
    ThreadShell {
        id: ThreadId(id.into()),
        project_id: ProjectId(project.into()),
        title: title.into(),
        model_selection: ModelSelection(json!({"instanceId":"codex","model":"gpt-5"})),
        runtime_mode: "full-access".into(),
        interaction_mode: "default".into(),
        lineage: ThreadLineage {
            parent_thread_id: None,
            relationship_to_parent: None,
            side_chat: None,
            workflow_step: None,
        },
        workflow_run: None,
        status: ShellThreadStatus::Idle,
        created_at: created.into(),
        updated_at: created.into(),
        activity_run_status: None,
        pending_runtime_request: None,
        latest_visible_message: None,
        archived_at: None,
        deleted_at: None,
        pinned_at: None,
        pin_order_key: None,
        branch: None,
        worktree_path: None,
        pull_requests: Vec::new(),
        settled_override: None,
        settled_at: None,
        unsettled_at: None,
        active_order_key: None,
        snoozed_until: None,
        snoozed_at: None,
        latest_run_requested_at: None,
        latest_run_started_at: None,
        latest_run_completed_at: None,
        latest_run_id: None,
        last_error: None,
        last_error_class: None,
        usage_limit_reset_at: None,
        limit_recovery: None,
        activity_run_started_at: None,
        provider_instance_id: None,
        provider_instance_history: Vec::new(),
        last_visited_at: None,
        latest_user_message_at: None,
        latest_user_authored_message_at: None,
        opens: None,
        title_regeneration: None,
        last_title_regeneration: None,
    }
}
