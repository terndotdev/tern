//! Which fields of a row move it in the list, and that no other does.

use serde_json::json;
use tern_protocol::ids::{RunId, RuntimeRequestId};
use tern_protocol::shell::{
    BackgroundTaskKind, PendingBackgroundTask, PendingRuntimeRequestSummary, RepositoryIdentity,
    SettledOverride, ShellThreadStatus,
};

use super::*;
use crate::order::{Arrangement, ListRow};
use crate::settings::Grouping;

const AT: &str = "2026-11-29T01:00:00.000Z";
/// When another row has what this one has at [`AT`].
const LATER: &str = "2026-11-29T05:00:00.000Z";

fn now() -> Timestamp {
    "2026-11-30T03:00:00Z".parse().unwrap()
}

fn row(id: &str) -> ThreadShell {
    tern_core::testing::thread(id, "project", id, AT)
}

fn project() -> ProjectShell {
    serde_json::from_value(json!({
        "id": "project", "title": "Project", "workspaceRoot": "/project",
        "createdAt": AT, "updatedAt": AT
    }))
    .unwrap()
}

/// `base` with one field after the other changed, each by its name. A field that is not
/// listed here does not build.
macro_rules! each_field_changed {
    ($Row:ident, $base:expr, { $($field:ident: $value:expr,)* }) => {{
        let base: &$Row = $base;
        let $Row { $($field: _),* } = base;
        vec![$((stringify!($field), $Row { $field: $value, ..base.clone() })),*]
    }};
}

fn threads_changed(base: &ThreadShell) -> Vec<(&'static str, ThreadShell)> {
    let text = || Some("other".to_owned());
    let later = || Some(LATER.to_owned());
    let mut lineage = base.lineage.clone();
    lineage.side_chat = Some(true);
    let request = PendingRuntimeRequestSummary {
        id: RuntimeRequestId("request".into()),
        kind: "command".into(),
        created_at: LATER.into(),
    };
    let task = PendingBackgroundTask {
        task_id: "task".into(),
        kind: BackgroundTaskKind::Command,
        awaited: true,
    };
    each_field_changed!(ThreadShell, base, {
        id: ThreadId("other".into()),
        project_id: ProjectId("other".into()),
        title: "other".into(),
        model_selection: serde_json::from_value(json!({ "instanceId": "claude" })).unwrap(),
        runtime_mode: "approval-required".into(),
        interaction_mode: "plan".into(),
        lineage: lineage,
        workflow_run: None,
        // Another way to be at work.
        status: ShellThreadStatus::Waiting,
        activity_run_status: Some(ShellThreadStatus::Waiting),
        pending_runtime_request: Some(request),
        pending_background_tasks: vec![task],
        latest_visible_message: None,
        created_at: LATER.into(),
        updated_at: LATER.into(),
        archived_at: later(),
        deleted_at: later(),
        pinned_at: later(),
        pin_order_key: text(),
        branch: text(),
        worktree_path: text(),
        pull_requests: vec![serde_json::from_value(json!({
            "host": "github.com", "repository": "me/tern", "number": 1,
            "url": "https://github.com/me/tern/pull/1", "source": "agent", "linkedAt": LATER,
        })).unwrap()],
        issues: Vec::new(),
        settled_override: Some(SettledOverride::Settled),
        settled_at: later(),
        unsettled_at: later(),
        active_order_key: text(),
        snoozed_until: Some("2026-12-02T00:00:00.000Z".into()),
        snoozed_at: later(),
        latest_run_requested_at: later(),
        latest_run_started_at: later(),
        latest_run_completed_at: later(),
        latest_run_id: Some(RunId("run".into())),
        last_error: text(),
        last_error_class: text(),
        usage_limit_reset_at: later(),
        limit_recovery: None,
        activity_run_started_at: later(),
        provider_instance_id: text(),
        provider_instance_history: vec!["other".into()],
        last_visited_at: Some(later()),
        latest_user_message_at: later(),
        latest_user_authored_message_at: later(),
        opens: None,
        title_regeneration: None,
        last_title_regeneration: None,
    })
}

fn projects_changed(base: &ProjectShell) -> Vec<(&'static str, ProjectShell)> {
    let model = |model: &str| {
        let model = json!({ "instanceId": "codex", "model": model });
        serde_json::from_value(model).unwrap()
    };
    each_field_changed!(ProjectShell, base, {
        id: ProjectId("other".into()),
        title: "other".into(),
        workspace_root: "/other".into(),
        archived_at: Some(LATER.into()),
        default_model_selection: model("one"),
        default_thread_env_mode: None,
        fallback_model_selection: model("two"),
        default_runtime_mode: Some("approval-required".into()),
        repository_identity: Some(RepositoryIdentity {
            canonical_key: "github.com/me/tern".into(),
            root_path: None,
            display_name: None,
            origin: None,
        }),
        created_at: LATER.into(),
        updated_at: LATER.into(),
    })
}

/// The list of `shell` with every shelf open.
fn listing(shell: &Shell, around: &Around<'_>) -> Vec<ListRow> {
    let arrangement = Arrangement {
        shelves: tern_core::shell::Shelves {
            snoozed: true,
            settled: true,
        },
        ..Arrangement::default()
    };
    Spots::of(shell, around).rows(&arrangement)
}

/// The fields of `base` that give it another spot. Any that changes its list does.
fn moving(base: &ThreadShell) -> Vec<&'static str> {
    let settings = SidebarSettings::default();
    let around = Around {
        origin: "one",
        settings: &settings,
        query: "",
        now: now(),
        has_branch: &|thread| thread.branch.is_some(),
    };
    // One with other times and one with the same are beside it, in the same place.
    let beside = [LATER, AT].map(|at| ThreadShell {
        id: ThreadId(format!("beside at {at}")),
        created_at: at.into(),
        ..base.clone()
    });
    let shell = |row: &ThreadShell| Shell {
        projects: vec![project()],
        threads: [std::slice::from_ref(row), &beside].concat(),
        ..Shell::default()
    };
    let spot = Spot::of(base, &around);
    let list = listing(&shell(base), &around);
    let changed = threads_changed(base).into_iter();
    let moved = changed.filter(|(field, changed)| {
        let moved = Spot::of(changed, &around) != spot;
        assert!(
            moved || listing(&shell(changed), &around) == list,
            "{field} changes the list and not the spot"
        );
        moved
    });
    moved.map(|(field, _)| field).collect()
}

/// What moves a thread wherever it is: what it is, how tall its card is, and when the user
/// was last in it, which its project's group goes by.
const ALWAYS: [&str; 8] = [
    "id",
    "project_id",
    "lineage",
    "created_at",
    "branch",
    "pull_requests",
    "latest_user_message_at",
    "latest_user_authored_message_at",
];

#[track_caller]
fn moves_by(base: &ThreadShell, also: &[&str]) {
    let moving = moving(base);
    let also: Vec<&str> = also.iter().chain(&ALWAYS).copied().collect();
    let others = |of: &[&'static str], known: &[&str]| -> Vec<&str> {
        let others = of.iter().filter(|field| !known.contains(field));
        others.copied().collect()
    };
    assert_eq!(others(&moving, &also), [""; 0], "these move it too");
    let stays: Vec<&&str> = also
        .iter()
        .filter(|field| !moving.contains(field))
        .collect();
    assert!(stays.is_empty(), "these do not move it: {stays:?}");
}

#[test]
fn a_thread_in_its_group_moves_by_its_times_and_as_it_leaves() {
    let leaves = [
        "status",
        "pending_background_tasks",
        "pinned_at",
        "settled_override",
        "snoozed_until",
    ];
    moves_by(&row("a"), &leaves);
}

#[test]
fn a_thread_at_work_moves_by_what_was_asked_and_not_by_how_far_it_is() {
    let base = ThreadShell {
        status: ShellThreadStatus::Running,
        ..row("a")
    };
    let asked = "latest_run_requested_at";
    // A request for the user sends it back to its group.
    let leaves = [
        "pending_runtime_request",
        "pinned_at",
        "settled_override",
        "snoozed_until",
    ];
    moves_by(&base, &[&[asked], &leaves[..]].concat());
}

#[test]
fn a_pinned_thread_moves_by_its_key() {
    let base = ThreadShell {
        pinned_at: Some(AT.into()),
        ..row("a")
    };
    moves_by(
        &base,
        &["pin_order_key", "settled_override", "snoozed_until"],
    );
}

#[test]
fn a_snoozed_thread_moves_by_when_it_wakes_and_its_last_change() {
    let base = ThreadShell {
        snoozed_until: Some("2026-12-01T00:00:00.000Z".into()),
        snoozed_at: Some(AT.into()),
        ..row("a")
    };
    moves_by(
        &base,
        &["pending_runtime_request", "snoozed_until", "updated_at"],
    );
}

#[test]
fn a_settled_thread_moves_by_when_it_was_settled_and_its_last_change() {
    let base = ThreadShell {
        settled_override: Some(SettledOverride::Settled),
        settled_at: Some(AT.into()),
        ..row("a")
    };
    moves_by(&base, &["settled_at", "snoozed_until", "updated_at"]);
}

#[test]
fn a_title_moves_a_thread_only_in_a_search() {
    let settings = SidebarSettings::default();
    let named = ThreadShell {
        title: "other".into(),
        ..row("a")
    };
    for (query, moves) in [("", false), ("other", true)] {
        let around = Around {
            origin: "one",
            settings: &settings,
            query,
            now: now(),
            has_branch: &|_| false,
        };
        let moved = Spot::of(&row("a"), &around) != Spot::of(&named, &around);
        assert_eq!(moved, moves, "{query:?}");
    }
}

#[test]
fn a_project_moves_by_its_name_its_folder_and_its_time() {
    let mut settings = SidebarSettings::default();
    let moving = |settings: &SidebarSettings| -> Vec<&str> {
        let spot = ProjectSpot::of(&project(), settings);
        let changed = projects_changed(&project()).into_iter();
        let moved = changed.filter(|(_, changed)| ProjectSpot::of(changed, settings) != spot);
        moved.map(|(field, _)| field).collect()
    };
    let always = ["id", "title", "workspace_root", "archived_at"];
    let all = [&always[..], &["repository_identity", "updated_at"]].concat();
    assert_eq!(moving(&settings), all);
    settings.grouping = Grouping::Separate;
    settings.project_sort = ProjectSort::CreatedAt;
    assert_eq!(moving(&settings), [&always[..], &["created_at"]].concat());
}
