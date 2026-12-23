use serde_json::{Value, json};

use super::{
    AgentGroups, AgentRow, Elapsed, HeadingCount, ServerProvider, Subagent, SubagentOrigin,
    SubagentsFold,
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

/// `active` subagents at work, then `ended` that ended, each started a minute
/// after the one before it.
fn subagents(active: usize, ended: usize) -> Vec<Subagent> {
    (0..active + ended)
        .map(|index| {
            let status = if index < active {
                "running"
            } else {
                "completed"
            };
            let mut agent = projected(&format!("agent-{index}"), &format!("{index}"), status);
            agent.started_at = Some(format!("2026-12-11T00:{index:02}:00Z"));
            agent
        })
        .collect()
}

fn collect(records: &[Subagent]) -> AgentGroups<'_> {
    AgentGroups::collect(&ThreadId("parent".into()), records, &[])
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
fn those_at_work_come_first_then_those_that_ended_the_newest_first() {
    let records = subagents(2, 3);
    let groups = collect(&records);
    let order: Vec<_> = groups.rows().map(|row| row.child.0.as_str()).collect();
    assert_eq!(order, ["1", "0", "4", "3", "2"]);
}

#[test]
fn counts_those_that_run_apart_from_those_that_wait() {
    let records = ["running", "waiting", "pending", "failed", "completed"]
        .map(|status| projected(status, status, status));
    let groups = collect(&records);
    assert_eq!(groups.active.len(), 3);
    assert_eq!(groups.running_count(), 1);
    assert_eq!(groups.failed_count(), 1);
    assert_eq!(groups.total(), 5);
}

#[test]
fn only_handoffs_or_a_fold_give_the_section_a_heading() {
    let ended = subagents(0, 3);
    let ended = collect(&ended);
    assert_eq!(ended.heading(0, false), None);
    assert_eq!(ended.heading(0, true), Some(HeadingCount::Listed(3)));
    assert_eq!(ended.heading(2, false), Some(HeadingCount::Listed(5)));

    // Open, the subagents' group says how many run. Folded, the heading does.
    let mixed = subagents(2, 3);
    let mixed = collect(&mixed);
    assert_eq!(mixed.heading(0, false), None);
    assert_eq!(mixed.heading(1, false), Some(HeadingCount::Listed(6)));
    assert_eq!(mixed.heading(1, true), Some(HeadingCount::Running(2)));

    let handoffs = AgentGroups::default();
    assert_eq!(handoffs.heading(1, false), Some(HeadingCount::Listed(1)));
}

#[test]
fn the_group_is_open_only_while_a_subagent_is_at_work() {
    let fold = SubagentsFold::default();
    let (working, ended) = (subagents(1, 2), subagents(0, 3));
    assert_eq!(fold.visible_count(&collect(&working)), 3);
    assert_eq!(fold.visible_count(&collect(&ended)), 0);
    assert_eq!(fold.next_count(&collect(&ended)), 0);
}

#[test]
fn a_choice_outlasts_the_work_until_it_is_taken_back() {
    // Folded while subagents work, it stays folded for the next ones.
    let mut fold = SubagentsFold::default();
    fold.toggle(true);
    assert!(!fold.is_open(true));
    assert!(!fold.is_open(false));
    fold.toggle(true);
    assert!(fold.is_open(true));
    assert!(!fold.is_open(false));

    // Opened after they ended, it stays open. Folded again, it opens for the
    // next one to start.
    fold.toggle(false);
    assert!(fold.is_open(false));
    assert!(fold.is_open(true));
    fold.toggle(false);
    assert!(!fold.is_open(false));
    assert!(fold.is_open(true));
}

#[test]
fn an_open_group_shows_all_at_work_and_pages_through_the_rest() {
    let mut fold = SubagentsFold::default();
    let counts =
        |fold: &SubagentsFold, groups| (fold.visible_count(groups), fold.next_count(groups));
    let records = subagents(2, 20);
    let groups = collect(&records);
    assert_eq!(counts(&fold, &groups), (6, 12));
    fold.show_more(6);
    assert_eq!(counts(&fold, &groups), (18, 4));
    // Folded, it keeps its page for when it opens again.
    fold.toggle(true);
    assert_eq!(counts(&fold, &groups), (0, 0));
    fold.toggle(true);
    assert_eq!(counts(&fold, &groups), (18, 4));
    fold.show_more(18);
    assert_eq!(counts(&fold, &groups), (22, 0));

    // More at work than a page holds all show, and the next page follows them.
    let mut fold = SubagentsFold::default();
    let records = subagents(8, 20);
    let groups = collect(&records);
    assert_eq!(counts(&fold, &groups), (8, 12));
    fold.show_more(8);
    assert_eq!(counts(&fold, &groups), (20, 8));
}

#[test]
fn showing_more_keeps_the_group_open_once_the_work_ends() {
    let mut fold = SubagentsFold::default();
    fold.show_more(6);
    assert!(fold.is_open(false));
    fold.toggle(false);
    assert!(!fold.is_open(false));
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
