use serde_json::json;
use tern_core::testing::thread;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::RelationshipToParent;
use tern_protocol::workflow::WorkflowRunStatus;

use super::*;
use crate::{About, Alert, AlertKind};

/// `run-1`, which is at work on what a person asked it.
fn run() -> WorkflowRun {
    serde_json::from_value(json!({
        "runId": "run-1", "workflow": "second-opinion", "version": 1,
        "title": "Why does the payment test leak a secret?",
        "subject": {"kind": "project", "key": "project-1", "title": "Sample project"},
        "status": "running", "currentSteps": ["answer"], "pauses": 0, "retired": false,
        "startedAt": "2026-12-23T09:00:00.000Z", "updatedAt": "2026-12-23T09:00:00.000Z",
    }))
    .unwrap()
}

/// The thread `id` of a step of `run-1`, whose agent asks for `request`, by its
/// id and kind.
fn step(id: &str, request: Option<(&str, &str)>) -> ThreadShell {
    let title = "Why does the payment test leak a secret?: answer";
    let mut thread = thread(id, "project-1", title, "2026-12-23T09:00:00.000Z");
    thread.lineage.workflow_step = Some(true);
    let origin = json!({
        "environmentId": "home", "runId": "run-1", "workflow": "second-opinion", "step": "answer",
    });
    thread.workflow_run = Some(serde_json::from_value(origin).unwrap());
    let request = request
        .map(|(id, kind)| json!({"id": id, "kind": kind, "createdAt": "2026-12-23T09:10:00.000Z"}));
    thread.pending_runtime_request = serde_json::from_value(json!(request)).unwrap();
    thread
}

/// Takes in `threads` on a server that has `run` alone.
fn observe(notifier: &mut WorkflowNotifier, threads: &[ThreadShell], run: &WorkflowRun) -> News {
    let find = |origin: &WorkflowOrigin| Some(run).filter(|run| run.run_id == origin.run_id);
    notifier.observe_steps(Some(asks(threads, find, |_| false)))
}

/// A notifier whose server sent its threads.
fn connected() -> WorkflowNotifier {
    let mut notifier = WorkflowNotifier::default();
    notifier.threads_sent(true);
    notifier
}

/// A notifier that saw the thread `a` at work.
fn watching() -> WorkflowNotifier {
    let mut notifier = connected();
    assert_eq!(
        observe(&mut notifier, &[step("a", None)], &run()),
        News::default()
    );
    notifier
}

fn about(thread: &str) -> About {
    About::Thread(ThreadId(thread.into()))
}

fn told(news: &News) -> Vec<(&About, AlertKind)> {
    let alerts = news.alerts.iter();
    alerts.map(|alert| (&alert.about, alert.kind)).collect()
}

#[test]
fn each_approval_and_question_tells_once_until_the_agent_asks_for_nothing() {
    let (mut notifier, run) = (watching(), run());
    let approval = [step("a", Some(("one", "command")))];
    let news = observe(&mut notifier, &approval, &run);
    assert_eq!(told(&news), [(&about("a"), AlertKind::Approval)]);
    // As after a reconnect, which sends the same again.
    assert_eq!(observe(&mut notifier, &approval, &run), News::default());

    // The next one takes the place of the last, whose alert is the same card.
    let question = [step("a", Some(("two", "user_input")))];
    let news = observe(&mut notifier, &question, &run);
    assert_eq!(told(&news), [(&about("a"), AlertKind::Input)]);
    assert_eq!(news.settled, []);

    let news = observe(&mut notifier, &[step("a", None)], &run);
    assert_eq!((news.settled, news.alerts), (vec![about("a")], vec![]));
    // An older read has it once more.
    assert_eq!(observe(&mut notifier, &question, &run).alerts, []);
}

#[test]
fn the_agents_of_two_steps_tell_apart() {
    let (mut notifier, run) = (watching(), run());
    let both = ["a", "b"].map(|id| step(id, Some((id, "command"))));
    let news = observe(&mut notifier, &both, &run);
    let kind = AlertKind::Approval;
    assert_eq!(told(&news), [(&about("a"), kind), (&about("b"), kind)]);
    let news = observe(&mut notifier, &both[1..], &run);
    assert_eq!((news.settled, news.alerts), (vec![about("a")], vec![]));
}

#[test]
fn what_is_open_at_first_sight_is_not_news_and_what_came_up_offline_is() {
    let (mut notifier, run) = (connected(), run());
    let asks = [step("a", Some(("one", "command")))];
    assert_eq!(observe(&mut notifier, &asks, &run), News::default());
    // Of a step that started while the connection was lost, too.
    let more = [asks[0].clone(), step("b", Some(("two", "command")))];
    let news = observe(&mut notifier, &more, &run);
    assert_eq!(told(&news), [(&about("b"), AlertKind::Approval)]);

    // As it reconnects, what the threads say before they are sent again is news.
    notifier.threads_sent(false);
    let third = [step("a", Some(("three", "command"))), more[1].clone()];
    assert_eq!(observe(&mut notifier, &third, &run).alerts.len(), 1);
}

#[test]
fn another_server_at_the_address_starts_over_once_it_sent_its_threads() {
    let (mut notifier, run) = (watching(), run());
    let old = [step("a", Some(("one", "command")))];
    assert_eq!(observe(&mut notifier, &old, &run).alerts.len(), 1);
    notifier.threads_sent(false);
    let news = notifier.observe_steps(None);
    assert_eq!((news.settled, news.alerts), (vec![about("a")], vec![]));

    // Its runs come first, while the threads are still those of the old one.
    let elsewhere = notifier.observe_steps(Some(asks(&old, |_| None, |_| false)));
    assert_eq!(elsewhere, News::default());
    let threads = [step("b", Some(("two", "command")))];
    assert_eq!(observe(&mut notifier, &threads, &run), News::default());
    notifier.threads_sent(true);
    assert_eq!(observe(&mut notifier, &threads, &run), News::default());
    let more = [step("b", Some(("three", "command")))];
    assert_eq!(observe(&mut notifier, &more, &run).alerts.len(), 1);
}

#[test]
fn a_request_waits_for_the_run_to_be_known_and_goes_with_its_end() {
    let (mut notifier, mut run) = (watching(), run());
    let asks = [step("a", Some(("one", "command")))];
    // The threads and the runs come apart from each other.
    let unknown = notifier.observe_steps(Some(super::asks(&asks, |_| None, |_| false)));
    assert_eq!(unknown, News::default());
    assert_eq!(observe(&mut notifier, &asks, &run).alerts.len(), 1);

    run.status = WorkflowRunStatus::Cancelled;
    let news = observe(&mut notifier, &asks, &run);
    assert_eq!((news.settled, news.alerts), (vec![about("a")], vec![]));
    let late = [step("a", Some(("two", "command")))];
    assert_eq!(observe(&mut notifier, &late, &run), News::default());
}

#[test]
fn a_muted_run_tells_nothing_of_its_steps_also_once_it_is_not_muted() {
    let (mut notifier, run) = (watching(), run());
    let find = |_: &WorkflowOrigin| Some(&run);
    let muted = |id: &WorkflowRunId| id.as_str() == "run-1";
    let first = [step("a", Some(("one", "command")))];
    assert_eq!(observe(&mut notifier, &first, &run).alerts.len(), 1);
    // What it told before goes away as it is muted.
    let news = notifier.observe_steps(Some(asks(&first, find, muted)));
    assert_eq!((news.settled, news.alerts), (vec![about("a")], vec![]));

    let second = [step("a", Some(("two", "user_input")))];
    let news = notifier.observe_steps(Some(asks(&second, find, muted)));
    assert_eq!(news, News::default());
    assert_eq!(observe(&mut notifier, &second, &run), News::default());
    let third = [step("a", Some(("three", "command")))];
    assert_eq!(observe(&mut notifier, &third, &run).alerts.len(), 1);
}

#[test]
fn only_the_agent_of_a_step_tells_and_nothing_but_what_it_asks() {
    let (mut notifier, run) = (watching(), run());
    let asks = Some(("one", "command"));
    // The server copies a step's thread for a subagent, but for its lineage.
    let mut subagent = step("subagent", asks);
    subagent.lineage.workflow_step = None;
    subagent.lineage.relationship_to_parent = Some(RelationshipToParent::Subagent);
    let mut side_chat = step("side", asks);
    side_chat.workflow_run = None;
    side_chat.lineage.workflow_step = None;
    side_chat.lineage.side_chat = Some(true);
    let mut archived = step("archived", asks);
    archived.archived_at = Some("2026-12-23T09:11:00.000Z".into());
    let mut failed = step("failed", None);
    failed.status = tern_protocol::shell::ShellThreadStatus::Failed;
    let threads = [subagent, side_chat, archived, failed];
    assert_eq!(observe(&mut notifier, &threads, &run), News::default());
}

#[test]
fn an_alert_names_the_project_and_neither_the_prompt_nor_the_request() {
    let (mut notifier, mut run) = (watching(), run());
    let asks = [step("a", Some(("one", "command")))];
    let alert = |body: &str| Alert {
        about: about("a"),
        kind: AlertKind::Approval,
        body: body.into(),
    };
    let news = observe(&mut notifier, &asks, &run);
    assert_eq!(news.alerts, [alert("Sample project")]);

    // The server may not know the project's name.
    run.subject = None;
    let news = observe(&mut watching(), &asks, &run);
    assert_eq!(news.alerts, [alert("second-opinion")]);
}
