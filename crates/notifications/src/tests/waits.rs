//! What a thread that waits on work it left in the background tells.

use tern_protocol::shell::{BackgroundTaskKind, PendingBackgroundTask};

use super::*;

const FIRST: &str = "2026-11-30T05:58:00Z";
const SECOND: &str = "2026-11-30T05:59:00Z";

fn task(id: &str, kind: BackgroundTaskKind, awaited: bool) -> PendingBackgroundTask {
    PendingBackgroundTask {
        task_id: id.into(),
        kind,
        awaited,
    }
}

fn watch() -> PendingBackgroundTask {
    task(
        "pull-request-watch:github.com/o/r#1",
        BackgroundTaskKind::Monitor,
        true,
    )
}

/// Has the thread's run end at `at` and leave `tasks`.
fn leave(shell: &mut Shell, at: &str, tasks: Vec<PendingBackgroundTask>) {
    complete(shell, at);
    shell.threads[0].pending_background_tasks = tasks;
}

/// Has a run start, which hides what the last one left.
fn run(shell: &mut Shell) {
    shell.threads[0].status = ShellThreadStatus::Running;
    shell.threads[0].pending_background_tasks.clear();
}

/// A thread that waits on `task` since its run ended at [`FIRST`], which told
/// nothing.
fn waiting(task: PendingBackgroundTask) -> (Shell, Notifier) {
    let mut shell = shell();
    let mut notifier = Notifier::default();
    notifier.observe(&shell, now());
    leave(&mut shell, FIRST, vec![task.clone()]);
    assert_eq!(notifier.observe(&shell, now()), [], "{task:?}");
    assert_eq!(notifier.due(), None, "nothing is due while it waits");
    (shell, notifier)
}

fn after(seconds: i64) -> Timestamp {
    now() + SignedDuration::from_secs(seconds)
}

#[test]
fn a_run_that_leaves_work_the_thread_waits_on_tells_nothing_until_the_last_one() {
    for left in [
        watch(),
        task("build", BackgroundTaskKind::Command, true),
        // A subagent wakes its parent without a mark.
        task("agent", BackgroundTaskKind::Subagent, false),
    ] {
        let (mut shell, mut notifier) = waiting(left.clone());
        // The run it wakes leaves more, and the next one nothing.
        run(&mut shell);
        assert_eq!(notifier.observe(&shell, now()), []);
        leave(&mut shell, SECOND, vec![left]);
        assert_eq!(notifier.observe(&shell, now()), []);
        run(&mut shell);
        assert_eq!(notifier.observe(&shell, now()), []);
        complete(&mut shell, "2026-11-30T06:00:00Z");
        let alerts = kinds(notifier.observe(&shell, now()));
        assert_eq!(alerts, [AlertKind::Completed]);
        assert_eq!(notifier.observe(&shell, after(60)), []);
    }
}

#[test]
fn a_command_left_running_does_not_hold_the_completion() {
    let mut shell = shell();
    let mut notifier = Notifier::default();
    notifier.observe(&shell, now());
    let server = task("dev-server", BackgroundTaskKind::Command, false);
    leave(&mut shell, FIRST, vec![server]);
    let alerts = kinds(notifier.observe(&shell, now()));
    assert_eq!(alerts, [AlertKind::Completed]);
}

#[test]
fn work_that_ends_without_a_run_tells_the_completion_it_held_after_a_moment() {
    let (mut shell, mut notifier) = waiting(watch());
    shell.threads[0].pending_background_tasks.clear();
    assert_eq!(notifier.observe(&shell, now()), []);
    assert_eq!(notifier.due(), Some(after(5)));
    // Another change meanwhile neither tells it nor puts it off.
    assert_eq!(notifier.observe(&shell, after(4)), []);
    assert_eq!(notifier.due(), Some(after(5)));
    let alerts = kinds(notifier.observe(&shell, after(5)));
    assert_eq!(alerts, [AlertKind::Completed]);
    assert_eq!(notifier.due(), None);
    assert_eq!(notifier.observe(&shell, after(6)), []);
}

#[test]
fn a_run_that_starts_in_that_moment_tells_in_its_place() {
    let (mut shell, mut notifier) = waiting(watch());
    shell.threads[0].pending_background_tasks.clear();
    assert_eq!(notifier.observe(&shell, now()), []);
    run(&mut shell);
    assert_eq!(notifier.observe(&shell, after(1)), []);
    assert_eq!(notifier.due(), None);
    assert_eq!(notifier.observe(&shell, after(5)), []);
    complete(&mut shell, SECOND);
    let alerts = kinds(notifier.observe(&shell, after(6)));
    assert_eq!(alerts, [AlertKind::Completed]);
}

#[test]
fn a_connection_lost_in_that_moment_starts_it_anew() {
    let (mut shell, mut notifier) = waiting(watch());
    shell.threads[0].pending_background_tasks.clear();
    assert_eq!(notifier.observe(&shell, now()), []);
    notifier.pause();
    assert_eq!(notifier.due(), None);
    // What the server sends first once it is back may still lack the run.
    assert_eq!(notifier.observe(&shell, after(60)), []);
    assert_eq!(notifier.due(), Some(after(65)));
    let alerts = kinds(notifier.observe(&shell, after(65)));
    assert_eq!(alerts, [AlertKind::Completed]);
}

#[test]
fn a_failure_and_a_request_tell_whatever_the_thread_waits_on() {
    let (mut shell, mut notifier) = waiting(watch());
    ask(&mut shell, "user_input", "a");
    assert_eq!(kinds(notifier.observe(&shell, now())), [AlertKind::Input]);
    // Once answered, the thread waits as before.
    shell.threads[0].pending_runtime_request = None;
    assert_eq!(notifier.observe(&shell, now()), []);
    shell.threads[0].status = ShellThreadStatus::Failed;
    assert_eq!(kinds(notifier.observe(&shell, now())), [AlertKind::Failed]);
}

#[test]
fn a_thread_that_waits_when_first_seen_tells_once_it_is_done() {
    let mut shell = shell();
    leave(&mut shell, FIRST, vec![watch()]);
    let mut notifier = Notifier::default();
    assert_eq!(notifier.observe(&shell, now()), []);
    shell.threads[0].pending_background_tasks.clear();
    assert_eq!(notifier.observe(&shell, now()), []);
    let alerts = kinds(notifier.observe(&shell, after(5)));
    assert_eq!(alerts, [AlertKind::Completed]);
}

#[test]
fn a_snoozed_thread_keeps_what_it_held_quiet() {
    let (mut shell, mut notifier) = waiting(watch());
    shell.threads[0].pending_background_tasks.clear();
    assert_eq!(notifier.observe(&shell, now()), []);
    // The user snoozes it before it tells.
    shell.threads[0].snoozed_at = Some("2026-11-30T06:00:01Z".into());
    shell.threads[0].snoozed_until = Some("2026-11-30T09:00:00Z".into());
    assert_eq!(notifier.observe(&shell, after(2)), []);
    assert_eq!(notifier.due(), None);
    assert_eq!(notifier.observe(&shell, after(6)), []);
}
