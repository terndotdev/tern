use serde_json::{Value, json};

use super::{
    AgentGroups, AgentRow, Elapsed, PreviousAgents, ServerProvider, Subagent, SubagentOrigin,
};
use tern_protocol::{ids::ThreadId, shell::ThreadShell};

fn projected(id: &str, child: &str, status: &str) -> Subagent {
    serde_json::from_value(json!({
        "id": id,
        "threadId": "parent",
        "childThreadId": child,
        "runId": "run",
        "origin": "provider_native",
        "driver": "claudeAgent",
        "nativeTaskRef": { "nativeId": "task", "strength": "strong" },
        "title": "Subagent: Inspect the tests",
        "model": "fixture-model",
        "status": status,
        "startedAt": "2026-12-11T00:00:00Z",
        "updatedAt": "2026-12-11T00:00:01Z",
    }))
    .unwrap()
}

fn shell(id: &str, status: &str, relationship: &str, extra: Value) -> ThreadShell {
    let mut value = json!({
        "id": id,
        "projectId": "project",
        "title": id,
        "modelSelection": { "instanceId": "claudeAgent", "model": "fixture-model" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "lineage": { "parentThreadId": "parent", "relationshipToParent": relationship },
        "createdAt": "2026-12-11T00:00:00Z",
        "updatedAt": "2026-12-11T00:00:01Z",
        "status": status,
    });
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

#[test]
fn groups_projected_and_shell_children_without_duplicates() {
    let parent = ThreadId("parent".into());
    let mut projection = vec![
        projected("active", "active", "running"),
        projected("old-failure", "active", "failed"),
        projected("failed", "failed", "failed"),
        projected("idle", "idle", "idle"),
        projected("stopped", "stopped", "interrupted"),
        projected("finished", "finished", "completed"),
    ];
    projection[0].updated_at = "2026-12-11T00:00:02Z".into();
    let shells = [
        shell("active", "idle", "subagent", json!({})),
        shell(
            "finished",
            "completed",
            "subagent",
            json!({ "activityRunStatus": "running" }),
        ),
        shell("shell-only", "failed", "subagent", json!({})),
        shell(
            "stopped",
            "interrupted",
            "subagent",
            json!({ "deletedAt": "2026-12-11T00:05:00Z" }),
        ),
        shell("fork", "running", "fork", json!({})),
    ];
    let groups = AgentGroups::collect(&parent, &projection, &shells);
    let ids = |rows: &[AgentRow<'_>]| {
        rows.iter()
            .map(|row| row.child.0.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&groups.active), ["active", "finished"]);
    assert_eq!(ids(&groups.previous), ["failed", "idle", "shell-only"]);
    assert_eq!(groups.failed_count(), 2);
}

#[test]
fn history_stands_alone_unless_the_section_is_folded_or_has_other_rows() {
    let parent = ThreadId("parent".into());
    let previous = projected("finished", "finished", "completed");
    let history = AgentGroups::collect(&parent, std::slice::from_ref(&previous), &[]);
    assert_eq!(history.previous.len(), 1);
    assert!(!history.show_heading(false, false));
    assert!(history.show_heading(false, true));
    assert!(history.show_heading(true, false));

    let projected = [previous, projected("active", "active", "running")];
    let mixed = AgentGroups::collect(&parent, &projected, &[]);
    assert!(mixed.show_heading(false, false));
    assert!(mixed.show_heading(false, true));
}

#[test]
fn previous_starts_collapsed_and_remembers_its_page_until_thread_changes() {
    let mut state = PreviousAgents::default();
    assert_eq!((state.visible_count(20), state.next_count(20)), (0, 0));
    state.expanded = true;
    assert_eq!((state.visible_count(20), state.next_count(20)), (6, 12));
    state.show_more();
    assert_eq!((state.visible_count(20), state.next_count(20)), (18, 2));
    state.expanded = false;
    assert_eq!((state.visible_count(20), state.next_count(20)), (0, 0));
    state.expanded = true;
    state.show_more();
    assert_eq!((state.visible_count(20), state.next_count(20)), (20, 0));
    assert_eq!(PreviousAgents::default().visible_count(20), 0);
}

#[test]
fn native_stop_names_the_exact_task_and_app_owned_stop_names_the_child() {
    let parent = ThreadId("parent".into());
    let mut record = projected("agent", "child", "running");
    let stop = |record: &Subagent| {
        AgentGroups::collect(&parent, std::slice::from_ref(record), &[]).active[0].stop_command()
    };
    let now = "2026-12-11T00:00:29Z".parse().unwrap();
    let groups = AgentGroups::collect(&parent, std::slice::from_ref(&record), &[]);
    assert_eq!(groups.active[0].elapsed(now), Some(Elapsed::Seconds(29)));
    let command = serde_json::to_value(stop(&record).unwrap()).unwrap();
    assert_eq!(command["type"], "subagent.stop");
    assert_eq!(command["threadId"], "parent");
    assert_eq!(command["runId"], "run");
    assert_eq!(command["subagentId"], "agent");
    record.native_task_ref.as_mut().unwrap().strength = "weak".into();
    assert!(stop(&record).is_none());
    record.origin = SubagentOrigin::AppOwned;
    let command = serde_json::to_value(stop(&record).unwrap()).unwrap();
    assert_eq!(command["type"], "thread.stop");
    assert_eq!(command["threadId"], "child");
}

#[test]
fn a_row_takes_its_instances_driver_else_its_records() {
    let parent = ThreadId("parent".into());
    let providers: Vec<ServerProvider> = serde_json::from_value(json!([
        { "instanceId": "work", "driver": "codex", "enabled": true, "installed": true,
          "status": "ready", "checkedAt": "2026-12-11T00:00:00Z", "models": [] },
        { "instanceId": "home", "driver": "claudeAgent", "enabled": true, "installed": true,
          "status": "ready", "checkedAt": "2026-12-11T00:00:00Z", "models": [] },
    ]))
    .unwrap();
    // Its record names the instance, which outranks its thread's.
    let mut named = projected("named", "named", "running");
    named.provider_instance_id = Some("work".into());
    // An instance the server no longer lists leaves the record's driver.
    let mut gone = projected("gone", "gone", "running");
    gone.provider_instance_id = Some("gone".into());
    gone.driver = "antigravity".into();
    // An app-owned child runs on the model its thread picked.
    let mut owned = projected("owned", "owned", "running");
    owned.origin = SubagentOrigin::AppOwned;
    owned.provider_instance_id = Some("work".into());
    let shells = [
        shell(
            "named",
            "running",
            "subagent",
            json!({ "providerInstanceId": "home" }),
        ),
        shell(
            "owned",
            "running",
            "subagent",
            json!({ "modelSelection": { "instanceId": "home", "model": "fixture-model" } }),
        ),
        shell(
            "shell-only",
            "running",
            "subagent",
            json!({ "providerInstanceId": "work" }),
        ),
    ];
    let records = [named, gone, owned];
    let groups = AgentGroups::collect(&parent, &records, &shells);
    let mut drivers: Vec<_> = groups
        .active
        .iter()
        .map(|row| (row.child.0.as_str(), row.driver(&providers)))
        .collect();
    drivers.sort();
    assert_eq!(
        drivers,
        [
            ("gone", Some("antigravity")),
            ("named", Some("codex")),
            ("owned", Some("claudeAgent")),
            ("shell-only", Some("codex")),
        ]
    );
}
