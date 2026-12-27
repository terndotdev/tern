//! Which notifications the user has seen: the dots in the sidebar and the count
//! on the app's icon stay until they see the thread or the run, and go
//! together.

use tern_notifications_view::{mutes, testing};
use tern_protocol::command::Command;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::server::ServerSettings;
use tern_protocol::shell::{SettledOverride, ThreadShell};

use super::*;

type Cx<'a> = &'a mut VisualTestContext;

/// The threads `a`, which is open, and `b` at work and the runs of the second
/// server, on a desktop that takes every notification, with another app in
/// front.
fn away(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    WorkflowRunsSnapshot,
    &mut VisualTestContext,
) {
    let (workspace, cx) = open_beside_runs(cx);
    cx.update(|_, cx| {
        testing::accept_all(cx);
        prefs::set_notification_mode(NotificationMode::Notifications, cx);
    });
    for id in ["a", "b"] {
        send(&workspace, id, |_| {}, cx);
    }
    let mut runs = workflow_runs(Timestamp::now());
    runs.revision += 1;
    receive(&workspace, runs.clone(), cx);
    leave(cx);
    (workspace, runs, cx)
}

/// Has one of `runs`, those of the second server, ask another question.
fn ask(workspace: &Entity<Workspace>, mut runs: WorkflowRunsSnapshot, cx: Cx) {
    let mut question = runs.questions[0].clone();
    question.question_id = WorkflowQuestionId("question-2".into());
    runs.questions.push(question);
    runs.revision += 1;
    receive(workspace, runs, cx);
}

fn leave(cx: Cx) {
    cx.deactivate_window();
    draw(cx);
}

fn come_back(cx: Cx) {
    cx.update(|window, _| window.activate_window());
    draw(cx);
}

/// Has the first server send thread `id`, at work but for `change`.
fn send(workspace: &Entity<Workspace>, id: &str, change: impl FnOnce(&mut ThreadShell), cx: Cx) {
    let mut thread = thread(id);
    thread.status = ShellThreadStatus::Running;
    thread.last_visited_at = Some(Some("2026-12-01T12:00:00Z".into()));
    change(&mut thread);
    send_item(
        workspace,
        |sequence| ShellStreamItem::ThreadUpdated {
            sequence,
            location: ThreadLocation::Active,
            thread: Box::new(thread),
        },
        cx,
    );
}

fn send_item(workspace: &Entity<Workspace>, item: impl FnOnce(u64) -> ShellStreamItem, cx: Cx) {
    let key = ServerKey(SERVER.into());
    workspace.update(cx, |this, cx| {
        let sequence = this.servers.get(&key).unwrap().shell.sequence + 1;
        this.receive(&key, Event::Shell(item(sequence)), cx);
    });
    draw(cx);
}

/// The minute `at` of the hour after the threads were seen last.
fn time(at: usize) -> String {
    format!("2026-12-01T13:{at:02}:00Z")
}

/// Has the run end in this minute.
fn end(thread: &mut ThreadShell, at: usize) {
    thread.status = ShellThreadStatus::Completed;
    thread.latest_run_completed_at = Some(time(at));
    thread.updated_at = time(at);
}

/// Has a run of each thread end in this minute, which tells the user.
fn finish_both(workspace: &Entity<Workspace>, at: usize, cx: Cx) {
    for id in ["a", "b"] {
        send(workspace, id, |_| {}, cx);
        send(workspace, id, |thread| end(thread, at), cx);
    }
    assert_eq!(unseen(cx), (2, vec!["a", "b"]));
}

/// The count on the app's icon and the threads with a dot, which agree.
fn unseen(cx: Cx) -> (usize, Vec<&'static str>) {
    let count = cx.update(|_, cx| testing::unseen(cx));
    let dots = ["a", "b"].into_iter().filter(|id| {
        let dot = format!("unseen-card-{SERVER}-{id}");
        cx.debug_bounds(Box::leak(dot.into_boxed_str())).is_some()
    });
    (count, dots.collect())
}

fn select(workspace: &Entity<Workspace>, id: &str, cx: Cx) {
    workspace.update(cx, |this, cx| {
        this.select(Some(ThreadId(id.into())), cx);
    });
    draw(cx);
}

#[test]
fn each_notification_stays_until_its_thread_is_seen() {
    run("unseen::seen_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn seen_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = away(cx);
    finish_both(&workspace, 1, cx);
    // Coming back shows the open thread, and no other.
    come_back(cx);
    assert_eq!(unseen(cx), (1, vec!["b"]));
    select(&workspace, "b", cx);
    assert_eq!(unseen(cx), (0, vec![]));
}

#[test]
fn a_thread_that_opens_as_the_user_comes_back_is_the_one_they_see() {
    run("unseen::click_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn click_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = away(cx);
    finish_both(&workspace, 1, cx);
    // macOS can bring tern forward before it says what was clicked.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(unseen(cx), (2, vec!["a", "b"]));
    workspace.update(cx, |this, cx| {
        assert!(this.open_notified(&format!("{SERVER}#b"), cx));
    });
    draw(cx);
    assert_eq!(unseen(cx), (1, vec!["a"]));
}

#[test]
fn a_click_answers_a_notification_even_when_tern_stays_behind() {
    run("unseen::behind_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn behind_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = away(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.toggle_usage(window, cx));
    });
    finish_both(&workspace, 1, cx);
    workspace.update(cx, |this, cx| {
        assert!(this.open_notified(&format!("{SERVER}#b"), cx));
    });
    draw(cx);
    assert_eq!(unseen(cx), (1, vec!["a"]));
    workspace.read_with(cx, |this, _| assert!(this.shows_thread()));
}

#[test]
fn a_thread_behind_the_settings_or_a_page_is_not_seen() {
    run("unseen::covered_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn covered_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = away(cx);
    type Toggle = fn(&mut Workspace, &mut gpui_kit::Window, &mut gpui_kit::Context<Workspace>);
    let covers: [(Toggle, Toggle); 3] = [
        (Workspace::open_settings, Workspace::close_settings),
        (Workspace::toggle_usage, Workspace::toggle_usage),
        (Workspace::toggle_archive, Workspace::toggle_archive),
    ];
    let toggle = |toggle: Toggle, cx: Cx| {
        cx.update(|window, cx| workspace.update(cx, |this, cx| toggle(this, window, cx)));
        draw(cx);
    };
    for (at, (cover, uncover)) in covers.into_iter().enumerate() {
        toggle(cover, cx);
        send(&workspace, "a", |thread| end(thread, at), cx);
        come_back(cx);
        assert_eq!(unseen(cx).0, 1, "it is covered");
        toggle(uncover, cx);
        assert_eq!(unseen(cx), (0, vec![]));
        leave(cx);
        send(&workspace, "a", |_| {}, cx);
    }
}

#[test]
fn what_the_user_does_about_a_thread_takes_its_dot_and_count() {
    run("unseen::dealt_with_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn dealt_with_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = away(cx);
    // Read or settled, also on another device.
    let read = |thread: &mut ThreadShell| thread.last_visited_at = Some(Some(time(3)));
    let settle = |thread: &mut ThreadShell| {
        thread.settled_override = Some(SettledOverride::Settled);
        thread.settled_at = Some(time(3));
    };
    for (at, deal) in [read as fn(&mut ThreadShell), settle]
        .into_iter()
        .enumerate()
    {
        finish_both(&workspace, at, cx);
        let dealt_with = |thread: &mut ThreadShell| {
            end(thread, at);
            deal(thread);
        };
        send(&workspace, "b", dealt_with, cx);
        assert_eq!(unseen(cx), (1, vec!["a"]));
    }
    // Archived or deleted.
    finish_both(&workspace, 4, cx);
    let gone = |sequence| ShellStreamItem::ThreadRemoved {
        sequence,
        location: ThreadLocation::Active,
        thread_id: ThreadId("b".into()),
    };
    send_item(&workspace, gone, cx);
    assert_eq!(unseen(cx), (1, vec!["a"]));
}

#[test]
fn a_muted_thread_a_removed_server_and_a_new_mode_take_their_dots_and_count() {
    run("unseen::muted_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn muted_in_scratch(cx: &mut TestAppContext) {
    let (workspace, runs, cx) = away(cx);
    finish_both(&workspace, 1, cx);
    cx.update(|_, cx| prefs::set_notification_mode(NotificationMode::NotificationsAndSound, cx));
    draw(cx);
    assert_eq!(unseen(cx), (0, vec![]));

    finish_both(&workspace, 2, cx);
    let muted = format!("{SERVER}#b");
    cx.update(|_, cx| mutes::toggle(muted.clone(), cx));
    draw(cx);
    assert_eq!(unseen(cx), (1, vec!["a"]));

    ask(&workspace, runs, cx);
    assert_eq!(unseen(cx), (2, vec!["a"]));
    workspace.update(cx, |this, cx| {
        this.drop_server(&ServerKey(SERVER.into()), cx);
    });
    draw(cx);
    assert_eq!(unseen(cx).0, 1, "the other server's question is left");
}

/// Has the second server say whether it runs workflows.
fn turn_workflows(on: bool, workspace: &Entity<Workspace>, cx: Cx) {
    let settings = ServerSettings {
        workflows_enabled: on,
        ..ServerSettings::default()
    };
    workspace.update(cx, |this, cx| {
        this.receive(&ServerKey(OTHER.into()), Event::Settings(settings), cx);
    });
}

#[test]
fn a_workflow_question_counts_until_its_run_is_seen() {
    run("unseen::question_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn question_in_scratch(cx: &mut TestAppContext) {
    let (workspace, runs, cx) = away(cx);
    turn_workflows(true, &workspace, cx);
    ask(&workspace, runs, cx);
    assert_eq!(unseen(cx).0, 1);
    come_back(cx);
    assert_eq!(unseen(cx).0, 1, "the window shows a thread");
    workspace.update(cx, |this, cx| {
        this.switch_server(ServerKey(OTHER.into()), |_, _| {}, cx);
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_workflow_run(WorkflowRunId("run-1".into()), window, cx);
        });
    });
    draw(cx);
    assert_eq!(unseen(cx).0, 0);
}

#[test]
fn a_question_of_a_server_that_lists_no_runs_goes_when_the_user_comes_back() {
    run("unseen::unlisted_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn unlisted_in_scratch(cx: &mut TestAppContext) {
    let (workspace, runs, cx) = away(cx);
    turn_workflows(false, &workspace, cx);
    ask(&workspace, runs, cx);
    send(&workspace, "b", |thread| end(thread, 1), cx);
    assert_eq!(unseen(cx), (2, vec!["b"]));
    // Nothing in tern would lead to the run.
    come_back(cx);
    assert_eq!(unseen(cx), (1, vec!["b"]));
}

#[test]
fn a_thread_is_read_only_while_the_user_looks_at_it() {
    run("unseen::read_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn read_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = away(cx);
    let (backend, mut sent) = Backend::record_dispatches();
    workspace.update(cx, |this, _| {
        this.servers.active_mut().unwrap().backend = backend;
    });
    let mut read = move || {
        let visits = sent().into_iter().filter_map(|command| match command {
            Command::ThreadVisit { thread_id, .. } => Some(thread_id.0),
            _ => None,
        });
        visits.collect::<Vec<_>>()
    };
    send(&workspace, "a", |thread| end(thread, 1), cx);
    assert_eq!(read(), Vec::<String>::new(), "another app is in front");
    come_back(cx);
    assert_eq!(read(), ["a"]);
}
