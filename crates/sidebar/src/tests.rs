use serde_json::{Value, json};
use tern_protocol::ids::RuntimeRequestId;
use tern_protocol::shell::{
    PendingRuntimeRequestSummary, ProjectShell, SettledOverride, ShellThreadStatus,
};

use super::settings::{Grouping, ProjectSort, ThreadSort};
use super::status::{Status, is_working, working_since};
use super::*;

fn now() -> Timestamp {
    "2026-11-30T03:00:00Z".parse().unwrap()
}

/// A value of `T` read from `base` with `extra`'s fields over it.
fn merged<T: serde::de::DeserializeOwned>(mut base: Value, extra: Value) -> T {
    if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
        base.extend(extra);
    }
    serde_json::from_value(base).unwrap()
}

fn project(id: &str, title: &str, extra: Value) -> ProjectShell {
    merged(
        json!({
            "id": id, "title": title, "workspaceRoot": format!("/work/{id}"),
            "createdAt": "2026-11-01T00:00:00.000Z", "updatedAt": "2026-11-01T00:00:00.000Z",
        }),
        extra,
    )
}

fn thread(id: &str, project: &str, extra: Value) -> ThreadShell {
    merged(
        json!({
            "id": id, "projectId": project, "title": id,
            "modelSelection": {"instanceId": "codex", "model": "gpt-5"},
            "runtimeMode": "full-access", "interactionMode": "default",
            "lineage": {"relationshipToParent": null}, "status": "idle",
            "pendingRuntimeRequest": null, "latestVisibleMessage": null,
            "createdAt": "2026-11-29T00:00:00.000Z", "updatedAt": "2026-11-29T00:00:00.000Z",
            "archivedAt": null, "deletedAt": null,
        }),
        extra,
    )
}

fn shell(projects: Vec<ProjectShell>, threads: Vec<ThreadShell>) -> Shell {
    Shell {
        projects,
        threads,
        synchronized: true,
        ..Shell::default()
    }
}

/// The entries as short words: `W:id` for a working card, `T:id` for a
/// thread row, `G:title(count)` for a group, and the headings by name.
fn shown(shell: &Shell, view: &View) -> Vec<String> {
    shell
        .sidebar(view)
        .entries
        .iter()
        .map(|entry| match entry {
            Entry::Working(id) => format!("W:{}", id.0),
            Entry::Thread { id, .. } => format!("T:{}", id.0),
            Entry::Group(group) => {
                let fold = if group.collapsed { "+" } else { "" };
                format!("G:{}({}){fold}", group.title, group.count)
            }
            Entry::Heading(Heading::Pinned) => "Pinned".into(),
            Entry::Heading(Heading::Snoozed { count, .. }) => format!("Snoozed({count})"),
            Entry::Heading(Heading::Settled { count, .. }) => format!("Settled({count})"),
        })
        .collect()
}

#[derive(Default)]
struct Fixture {
    settings: SidebarSettings,
    collapsed: BTreeSet<String>,
    shelves: Shelves,
    query: String,
}

impl Fixture {
    fn view(&self) -> View<'_> {
        View {
            origin: "one",
            settings: &self.settings,
            query: &self.query,
            shelves: self.shelves,
            collapsed: &self.collapsed,
            now: now(),
        }
    }
}

fn at(hour: u8) -> String {
    format!("2026-11-29T{hour:02}:00:00.000Z")
}

#[test]
fn groups_list_their_threads_by_the_last_message_the_user_wrote() {
    let shell = shell(
        vec![
            project("tern", "tern", json!({})),
            project("prism", "prism", json!({})),
        ],
        vec![
            thread("old", "tern", json!({"latestUserAuthoredMessageAt": at(1)})),
            thread("new", "tern", json!({"latestUserAuthoredMessageAt": at(5)})),
            // Never written in: it counts from its creation.
            thread("quiet", "tern", json!({"createdAt": at(3)})),
            thread(
                "lens",
                "prism",
                json!({"latestUserAuthoredMessageAt": at(9)}),
            ),
        ],
    );
    let fixture = Fixture::default();
    assert_eq!(
        shown(&shell, &fixture.view()),
        [
            "G:prism(1)",
            "T:lens",
            "G:tern(3)",
            "T:new",
            "T:quiet",
            "T:old",
            "Settled(0)"
        ]
    );
}

#[test]
fn creation_order_sorts_threads_and_groups_by_when_they_were_made() {
    let shell = shell(
        vec![
            project("tern", "tern", json!({})),
            project("prism", "prism", json!({})),
        ],
        vec![
            thread(
                "a",
                "tern",
                json!({"createdAt": at(2), "latestUserAuthoredMessageAt": at(9)}),
            ),
            thread("b", "tern", json!({"createdAt": at(4)})),
            thread(
                "c",
                "prism",
                json!({"createdAt": at(3), "latestUserAuthoredMessageAt": at(10)}),
            ),
        ],
    );
    let mut fixture = Fixture::default();
    assert_eq!(
        shown(&shell, &fixture.view()),
        ["G:prism(1)", "T:c", "G:tern(2)", "T:a", "T:b", "Settled(0)"]
    );
    fixture.settings.thread_sort = ThreadSort::CreatedAt;
    fixture.settings.project_sort = ProjectSort::CreatedAt;
    assert_eq!(
        shown(&shell, &fixture.view()),
        ["G:tern(2)", "T:b", "T:a", "G:prism(1)", "T:c", "Settled(0)"]
    );
}

#[test]
fn a_group_without_threads_sorts_by_its_project_and_names_break_ties() {
    let shell = shell(
        vec![
            project("b", "beta", json!({"updatedAt": at(1)})),
            project("a", "alpha", json!({"updatedAt": at(1)})),
            project("c", "gamma", json!({"updatedAt": at(2)})),
        ],
        vec![],
    );
    let fixture = Fixture::default();
    assert_eq!(
        shown(&shell, &fixture.view()),
        ["G:gamma(0)", "G:alpha(0)", "G:beta(0)", "Settled(0)"]
    );
}

#[test]
fn checkouts_of_one_repository_share_a_group_unless_kept_separate() {
    let identity = |root: &str| json!({"repositoryIdentity": {"canonicalKey": "github.com/me/tern", "rootPath": root}});
    let mut fork = identity("/work/fork");
    fork["repositoryIdentity"]["canonicalKey"] = json!("github.com/other/tern");
    fork["repositoryIdentity"]["origin"] = json!({"canonicalKey": "github.com/me/tern"});
    let shell = shell(
        vec![
            project("main", "tern", identity("/work/main")),
            project("wt", "tern worktree", identity("/work/wt")),
            project("docs", "tern docs", {
                let mut docs = identity("/work/main");
                docs["workspaceRoot"] = json!("/work/main/docs/");
                docs
            }),
            project("fork", "tern fork", fork),
            project("solo", "solo", json!({})),
        ],
        vec![
            thread("one", "main", json!({"latestUserAuthoredMessageAt": at(1)})),
            thread("two", "wt", json!({"latestUserAuthoredMessageAt": at(2)})),
            thread(
                "three",
                "fork",
                json!({"latestUserAuthoredMessageAt": at(3)}),
            ),
            thread(
                "four",
                "docs",
                json!({"latestUserAuthoredMessageAt": at(4)}),
            ),
        ],
    );
    let mut fixture = Fixture::default();
    // A fork joins the repository it came from. The group takes the name of
    // the project at the repository's root.
    assert_eq!(
        shown(&shell, &fixture.view()),
        [
            "G:tern(4)",
            "T:four",
            "T:three",
            "T:two",
            "T:one",
            "G:solo(0)",
            "Settled(0)"
        ]
    );
    // By path, a project in a folder below the root keeps its own group.
    fixture.settings.grouping = Grouping::RepositoryPath;
    assert_eq!(
        shown(&shell, &fixture.view()),
        [
            "G:tern docs(1)",
            "T:four",
            "G:tern(3)",
            "T:three",
            "T:two",
            "T:one",
            "G:solo(0)",
            "Settled(0)"
        ]
    );
    fixture.settings.grouping = Grouping::Repository;
    fixture
        .settings
        .set_grouping_for("/work/wt/", Some(Grouping::Separate));
    assert_eq!(
        shown(&shell, &fixture.view()),
        [
            "G:tern(3)",
            "T:four",
            "T:three",
            "T:one",
            "G:tern worktree(1)",
            "T:two",
            "G:solo(0)",
            "Settled(0)"
        ]
    );
}

#[test]
fn a_folded_group_keeps_its_count_and_hides_its_threads_until_a_search() {
    let shell = shell(
        vec![project("tern", "tern", json!({}))],
        vec![
            thread("fix sidebar", "tern", json!({})),
            thread("add docs", "tern", json!({})),
        ],
    );
    let mut fixture = Fixture::default();
    fixture.collapsed.insert("folder:/work/tern".into());
    assert_eq!(shown(&shell, &fixture.view()), ["G:tern(2)+", "Settled(0)"]);
    fixture.query = "SIDEBAR".into();
    assert_eq!(
        shown(&shell, &fixture.view()),
        ["G:tern(1)", "T:fix sidebar"]
    );
    fixture.query = "nothing".into();
    assert!(shown(&shell, &fixture.view()).is_empty());
}

#[test]
fn the_working_shelf_holds_threads_at_work_that_need_nothing_from_the_user() {
    let shell = shell(
        vec![project("tern", "tern", json!({}))],
        vec![
            thread("idle", "tern", json!({})),
            thread(
                "running",
                "tern",
                json!({"status": "running", "latestUserAuthoredMessageAt": at(2)}),
            ),
            thread(
                "starting",
                "tern",
                json!({"status": "starting", "latestRunRequestedAt": at(4)}),
            ),
            // A request waiting on the user sends it back to its group.
            thread(
                "asking",
                "tern",
                json!({
                    "status": "running",
                    "pendingRuntimeRequest": {"id": "r", "kind": "command", "createdAt": at(1)},
                }),
            ),
            // A pin outranks the shelf, and Settled a pin.
            thread(
                "pinned",
                "tern",
                json!({"status": "running", "pinnedAt": at(1)}),
            ),
            thread(
                "settled",
                "tern",
                json!({"status": "running", "settledOverride": "settled"}),
            ),
        ],
    );
    let mut fixture = Fixture::default();
    assert_eq!(
        shown(&shell, &fixture.view()),
        [
            "W:starting",
            "W:running",
            "Pinned",
            "T:pinned",
            "G:tern(2)",
            "T:asking",
            "T:idle",
            "Settled(1)"
        ]
    );
    fixture.settings.working_shelf = false;
    assert_eq!(
        shown(&shell, &fixture.view()),
        [
            "Pinned",
            "T:pinned",
            "G:tern(4)",
            "T:running",
            "T:asking",
            "T:idle",
            "T:starting",
            "Settled(1)"
        ]
    );
}

#[test]
fn the_settled_heading_closes_the_list_and_opens_on_its_threads() {
    let shell = shell(
        vec![project("tern", "tern", json!({}))],
        vec![
            thread("open one", "tern", json!({})),
            thread(
                "done one",
                "tern",
                json!({"settledOverride": "settled", "settledAt": at(1)}),
            ),
            thread(
                "done two",
                "tern",
                json!({"settledOverride": "settled", "settledAt": at(2)}),
            ),
            thread(
                "later",
                "tern",
                json!({"snoozedUntil": "2026-12-01T00:00:00.000Z"}),
            ),
        ],
    );
    let mut fixture = Fixture::default();
    assert_eq!(
        shown(&shell, &fixture.view()),
        ["G:tern(1)", "T:open one", "Snoozed(1)", "Settled(2)"]
    );
    fixture.shelves = Shelves {
        snoozed: true,
        settled: true,
    };
    assert_eq!(
        shown(&shell, &fixture.view()),
        [
            "G:tern(1)",
            "T:open one",
            "Snoozed(1)",
            "T:later",
            "Settled(2)",
            "T:done two",
            "T:done one"
        ]
    );
    // A search opens every shelf with a match.
    fixture.shelves = Shelves::default();
    fixture.query = "two".into();
    assert_eq!(shown(&shell, &fixture.view()), ["Settled(1)", "T:done two"]);
    // A search with no settled match leaves their heading out.
    fixture.query = "open".into();
    assert_eq!(shown(&shell, &fixture.view()), ["G:tern(1)", "T:open one"]);
}

#[test]
fn stepping_and_settling_follow_the_listed_order() {
    let shell = shell(
        vec![project("tern", "tern", json!({}))],
        vec![
            thread(
                "first",
                "tern",
                json!({"latestUserAuthoredMessageAt": at(1)}),
            ),
            thread(
                "second",
                "tern",
                json!({"latestUserAuthoredMessageAt": at(2)}),
            ),
            thread("third", "tern", json!({"status": "running"})),
        ],
    );
    let fixture = Fixture::default();
    let view = fixture.view();
    let listing = shell.sidebar(&view);
    let id = |name: &str| ThreadId(name.into());
    // The working card comes first, then the group, newest first.
    assert_eq!(
        listing.threads().cloned().collect::<Vec<_>>(),
        [id("third"), id("second"), id("first")]
    );
    assert_eq!(listing.step(None, 1), Some(id("third")));
    assert_eq!(listing.step(None, -1), Some(id("first")));
    assert_eq!(listing.step(Some(&id("second")), 1), Some(id("first")));
    assert_eq!(listing.step(Some(&id("first")), 1), Some(id("first")));
    assert_eq!(listing.step(Some(&id("third")), -1), Some(id("third")));

    let second = shell.threads.iter().find(|row| row.id == id("second"));
    let second = second.unwrap().clone();
    let after = |shell: &Shell, also: &[ThreadId]| shell.after_settling_in(&second, also, &view);
    assert_eq!(after(&shell, &[]), Some(id("first")));
    // Threads settled along with it are passed over, and the list wraps.
    assert_eq!(after(&shell, &[id("first")]), Some(id("third")));
    assert_eq!(after(&shell, &[id("first"), id("third")]), None);

    // It keeps its place when the server's row of it is settled already, under
    // a heading that is folded.
    let mut settled = shell.clone();
    for row in &mut settled.threads {
        if row.id == second.id {
            row.settled_override = Some(SettledOverride::Settled);
        }
    }
    assert!(
        !settled
            .sidebar(&view)
            .threads()
            .any(|row| *row == second.id)
    );
    assert_eq!(after(&settled, &[]), Some(id("first")));
}

#[test]
fn a_status_shows_in_place_of_the_time() {
    let status = |extra: Value| Status::of(&thread("t", "p", extra));
    assert_eq!(status(json!({})), None);
    assert_eq!(
        status(
            json!({"status": "running", "pendingRuntimeRequest": {"id": "r", "kind": "user_input", "createdAt": at(1)}})
        ),
        Some(Status::Input)
    );
    assert_eq!(
        status(
            json!({"pendingRuntimeRequest": {"id": "r", "kind": "file_change", "createdAt": at(1)}})
        ),
        Some(Status::Approval)
    );
    assert_eq!(status(json!({"status": "queued"})), Some(Status::SettingUp));
    assert_eq!(status(json!({"status": "waiting"})), Some(Status::Waiting));
    assert_eq!(status(json!({"status": "failed"})), Some(Status::Failed));
    // A usage limit is not a failure: the thread waits for the reset.
    assert_eq!(
        status(json!({"status": "failed", "lastErrorClass": "usage_limit"})),
        Some(Status::Limited)
    );
    assert_eq!(
        status(json!({"status": "failed", "lastErrorClass": "provider_error"})),
        Some(Status::Failed)
    );
    assert_eq!(
        status(json!({"status": "running", "latestRunStartedAt": at(2)})),
        Some(Status::Working(Some(at(2).parse().unwrap())))
    );
    // A run that finished since the last visit.
    assert_eq!(
        status(
            json!({"status": "completed", "latestRunCompletedAt": at(3), "lastVisitedAt": at(2)})
        ),
        Some(Status::Done)
    );
    assert_eq!(
        status(
            json!({"status": "completed", "latestRunCompletedAt": at(3), "lastVisitedAt": at(4)})
        ),
        None
    );
}

#[test]
fn a_thread_that_awaits_background_work_waits_instead_of_being_done() {
    // A run that finished since the last visit and left `tasks`.
    let left = |tasks: &Value| {
        let ended = json!({
            "status": "completed", "latestRunCompletedAt": at(3), "lastVisitedAt": at(2),
            "pendingBackgroundTasks": tasks,
        });
        thread("t", "p", ended)
    };
    let watch = "pull-request-watch:github.com/o/r#1";
    let server = json!({"taskId": "dev-server", "kind": "command"});
    for tasks in [
        json!([{"taskId": watch, "kind": "monitor", "awaited": true}]),
        json!([{"taskId": "build", "kind": "command", "awaited": true, "runId": "r"}]),
        json!([{"taskId": "agent", "kind": "subagent", "childThreadId": "c"}]),
        json!([server, {"taskId": "build", "kind": "command", "awaited": true}]),
    ] {
        let mut thread = left(&tasks);
        assert_eq!(Status::of(&thread), Some(Status::Waiting), "{tasks}");
        assert!(is_working(&thread), "{tasks}");
        // Seeing the thread does not end the wait.
        thread.last_visited_at = Some(Some(at(4)));
        assert_eq!(Status::of(&thread), Some(Status::Waiting), "{tasks}");
        // A failure and a question need the user, who comes first.
        thread.status = ShellThreadStatus::Failed;
        assert_eq!(Status::of(&thread), Some(Status::Failed), "{tasks}");
        assert!(!is_working(&thread), "{tasks}");
        thread.status = ShellThreadStatus::Completed;
        thread.pending_runtime_request = Some(PendingRuntimeRequestSummary {
            id: RuntimeRequestId("r".into()),
            kind: "user_input".into(),
            created_at: at(4),
        });
        assert_eq!(Status::of(&thread), Some(Status::Input), "{tasks}");
        assert!(!is_working(&thread), "{tasks}");
    }
    // Nothing left, or nothing that wakes the thread.
    for tasks in [
        json!([]),
        json!([server]),
        json!([{"taskId": watch, "kind": "monitor"}]),
    ] {
        let mut thread = left(&tasks);
        assert_eq!(Status::of(&thread), Some(Status::Done), "{tasks}");
        assert!(!is_working(&thread), "{tasks}");
        thread.last_visited_at = Some(Some(at(4)));
        assert_eq!(Status::of(&thread), None, "{tasks}");
    }
}

#[test]
fn work_is_timed_from_the_activity_else_the_run_under_way() {
    let since = |extra: Value| working_since(&thread("t", "p", extra));
    let time = |hour: u8| Some(at(hour).parse().unwrap());
    assert_eq!(
        since(json!({"activityRunStartedAt": at(1), "latestRunStartedAt": at(2)})),
        time(1)
    );
    assert_eq!(
        since(json!({"latestRunStartedAt": at(2), "latestRunRequestedAt": at(1)})),
        time(2)
    );
    assert_eq!(since(json!({"latestRunRequestedAt": at(1)})), time(1));
    // A run that ended is not the work under way.
    assert_eq!(
        since(json!({"latestRunStartedAt": at(2), "latestRunCompletedAt": at(3)})),
        None
    );
    assert!(is_working(&thread(
        "t",
        "p",
        json!({"status": "preparing"})
    )));
    assert!(!is_working(&thread(
        "t",
        "p",
        json!({"status": "completed"})
    )));
    assert_eq!(
        thread("t", "p", json!({"status": "running"})).status,
        ShellThreadStatus::Running
    );
}

#[test]
fn a_thread_was_last_active_at_its_latest_message_or_run() {
    let active = |extra: Value| status::active_at(&thread("t", "p", extra));
    let time = |hour: u8| Some(at(hour).parse().unwrap());
    assert_eq!(
        active(
            json!({"latestUserMessageAt": at(1), "latestRunCompletedAt": at(5), "updatedAt": at(9)})
        ),
        time(5)
    );
    // With neither, its last update.
    assert_eq!(active(json!({"updatedAt": at(9)})), time(9));
}

mod order;
mod reorder;
