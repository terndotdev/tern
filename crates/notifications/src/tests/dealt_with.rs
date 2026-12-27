//! When the alert of a thread goes because the user dealt with the thread.

use tern_protocol::shell::SettledOverride;

use super::*;

const BEFORE: &str = "2026-11-30T05:58:00.000Z";
const ENDED: &str = "2026-11-30T05:59:00.000Z";
const AFTER: &str = "2026-11-30T05:59:30.000Z";

/// A thread that told that its run ended at [`ENDED`], and was last seen
/// before that.
fn told() -> (Shell, Notifier, About) {
    let mut shell = shell();
    let mut notifier = Notifier::default();
    shell.threads[0].last_visited_at = Some(Some(BEFORE.into()));
    notifier.observe(&shell, now());
    complete(&mut shell, ENDED);
    assert_eq!(notifier.observe(&shell, now()).len(), 1);
    let about = About::Thread(shell.threads[0].id.clone());
    (shell, notifier, about)
}

#[test]
fn an_alert_stays_until_the_thread_is_read() {
    let (mut shell, mut notifier, about) = told();
    // Other changes to the thread, such as a new title, leave it.
    shell.threads[0].title = "Another".into();
    assert_eq!(notifier.dealt_with(&shell), []);
    shell.threads[0].last_visited_at = Some(Some(ENDED.into()));
    assert_eq!(notifier.dealt_with(&shell), [about]);
    // Once.
    assert_eq!(notifier.dealt_with(&shell), []);
}

#[test]
fn an_alert_goes_with_a_thread_that_is_settled_archived_or_deleted() {
    let (mut shell, mut notifier, about) = told();
    shell.threads[0].settled_override = Some(SettledOverride::Settled);
    shell.threads[0].settled_at = Some(AFTER.into());
    assert_eq!(notifier.dealt_with(&shell), [about]);

    let (mut shell, mut notifier, about) = told();
    shell.threads.clear();
    assert_eq!(notifier.dealt_with(&shell), [about]);
}

#[test]
fn what_the_user_did_before_does_not_put_an_alert_away() {
    let (mut shell, mut notifier, _) = told();
    // It was settled while the run still went on.
    shell.threads[0].settled_override = Some(SettledOverride::Settled);
    shell.threads[0].settled_at = Some(BEFORE.into());
    assert_eq!(notifier.dealt_with(&shell), []);
}

#[test]
fn a_question_asked_after_the_last_visit_is_new() {
    let (mut shell, mut notifier, about) = told();
    shell.threads[0].last_visited_at = Some(Some(ENDED.into()));
    ask(&mut shell, "user_input", "a");
    let request = shell.threads[0].pending_runtime_request.as_mut().unwrap();
    request.created_at = AFTER.into();
    // The end of the run was read, and the question was not.
    assert_eq!(notifier.dealt_with(&shell), std::slice::from_ref(&about));
    assert_eq!(kinds(notifier.observe(&shell, now())), [AlertKind::Input]);
    assert_eq!(notifier.dealt_with(&shell), []);
    shell.threads[0].last_visited_at = Some(Some(AFTER.into()));
    assert_eq!(notifier.dealt_with(&shell), [about]);
}
