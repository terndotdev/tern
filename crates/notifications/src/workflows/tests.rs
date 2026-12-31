use serde_json::json;
use tern_protocol::workflow::WorkflowRunsSnapshot;

use super::*;

/// The runs of a server, as it sends them: `run-1` is at work.
fn runs() -> WorkflowRunsSnapshot {
    serde_json::from_value(json!({
        "revision": 1, "workflows": [], "questions": [],
        "runs": [{
            "runId": "run-1", "workflow": "second-opinion", "version": 1,
            "title": "Why does the payment test leak a secret?",
            "subject": {"kind": "project", "key": "project-1", "title": "Sample project"},
            "status": "running", "currentSteps": [], "pauses": 0, "retired": false,
            "startedAt": "2026-12-23T09:00:00.000Z", "updatedAt": "2026-12-23T09:00:00.000Z",
        }],
    }))
    .unwrap()
}

fn ask(runs: &mut WorkflowRunsSnapshot, question: &str) {
    let asked = json!({
        "runId": "run-1", "name": "decide", "questionId": question,
        "title": "Is the leaked secret a token?", "text": "The agent found a token.",
        "choices": [], "references": [], "askedAt": "2026-12-23T09:10:00.000Z",
    });
    runs.questions.push(serde_json::from_value(asked).unwrap());
}

fn pause(runs: &mut WorkflowRunsSnapshot, at: &str) {
    let run = &mut runs.runs[0];
    run.status = WorkflowRunStatus::Paused;
    run.detail = Some("Step answer failed: it read a token.".into());
    run.updated_at = at.into();
}

fn observe(notifier: &mut WorkflowNotifier, runs: &WorkflowRunsSnapshot) -> News {
    let questions: Vec<_> = runs.questions.iter().collect();
    let waiting = runs.runs.iter().map(|run| Waiting::new(run, &questions));
    notifier.observe(Some(waiting.collect()))
}

/// A notifier that saw `run-1` at work.
fn watching() -> WorkflowNotifier {
    let mut notifier = WorkflowNotifier::default();
    assert_eq!(observe(&mut notifier, &runs()), News::default());
    notifier
}

fn question(question: &str) -> About {
    let question = WorkflowQuestionId(question.into());
    About::Run(WorkflowRunId("run-1".into()), Need::Answer(question))
}

fn told(news: News) -> Vec<About> {
    news.alerts.into_iter().map(|alert| alert.about).collect()
}

#[test]
fn a_question_tells_once_and_is_put_away_once_it_is_decided() {
    let mut notifier = watching();
    let mut asked = runs();
    ask(&mut asked, "question-1");
    let news = observe(&mut notifier, &asked);
    assert_eq!(news.alerts[0].kind, AlertKind::WorkflowQuestion);
    assert_eq!(told(news), [question("question-1")]);
    assert_eq!(observe(&mut notifier, &asked), News::default());

    // A second one of the run is news of its own.
    ask(&mut asked, "question-2");
    assert_eq!(
        told(observe(&mut notifier, &asked)),
        [question("question-2")]
    );

    asked.questions.remove(0);
    let news = observe(&mut notifier, &asked);
    assert_eq!(news.settled, [question("question-1")]);
    assert!(news.alerts.is_empty());

    // An older read of the runs can show it once more.
    ask(&mut asked, "question-1");
    assert_eq!(observe(&mut notifier, &asked), News::default());
}

#[test]
fn what_the_first_sight_shows_is_not_news_and_what_came_up_offline_is() {
    let mut notifier = WorkflowNotifier::default();
    let mut asked = runs();
    ask(&mut asked, "question-1");
    assert_eq!(observe(&mut notifier, &asked), News::default());

    // Nothing arrives while the connection is lost. The next one brings the
    // same question and a new one.
    assert_eq!(observe(&mut notifier, &asked), News::default());
    ask(&mut asked, "question-2");
    assert_eq!(
        told(observe(&mut notifier, &asked)),
        [question("question-2")]
    );

    // Another server at the address starts over.
    let news = notifier.observe(None);
    assert_eq!(
        news.settled,
        [question("question-1"), question("question-2")]
    );
    assert_eq!(notifier.observe(None), News::default());
    assert_eq!(observe(&mut notifier, &asked), News::default());
}

#[test]
fn a_run_that_waits_to_be_resumed_tells_for_each_pause() {
    let mut notifier = watching();
    let mut paused = runs();
    pause(&mut paused, "2026-12-23T09:20:00.000Z");
    let news = observe(&mut notifier, &paused);
    assert_eq!(news.alerts[0].kind, AlertKind::WorkflowPaused);
    assert_eq!(news.alerts.len(), 1);
    assert_eq!(observe(&mut notifier, &paused), News::default());

    let news = observe(&mut notifier, &runs());
    assert_eq!((news.settled.len(), news.alerts.len()), (1, 0));
    pause(&mut paused, "2026-12-23T09:30:00.000Z");
    assert_eq!(observe(&mut notifier, &paused).alerts.len(), 1);

    // Resumed and paused again while tern was away.
    pause(&mut paused, "2026-12-23T09:40:00.000Z");
    let news = observe(&mut notifier, &paused);
    assert_eq!((news.settled.len(), news.alerts.len()), (1, 1));
    assert_ne!(news.settled[0], news.alerts[0].about);
}

#[test]
fn a_pause_that_ends_by_itself_tells_only_once_it_needs_the_user() {
    let mut notifier = watching();
    let mut paused = runs();
    pause(&mut paused, "2026-12-23T09:20:00.000Z");
    paused.runs[0].resumes_at = Some("2026-12-23T09:25:00.000Z".into());
    assert_eq!(observe(&mut notifier, &paused), News::default());
    paused.runs[0].resumes_at = None;
    assert_eq!(observe(&mut notifier, &paused).alerts.len(), 1);
}

#[test]
fn an_alert_quotes_neither_the_prompt_nor_what_an_agent_said() {
    let mut notifier = watching();
    let mut waiting = runs();
    ask(&mut waiting, "question-1");
    pause(&mut waiting, "2026-12-23T09:20:00.000Z");
    let alerts = observe(&mut notifier, &waiting).alerts;
    let bodies: Vec<&str> = alerts.iter().map(|alert| alert.body.as_str()).collect();
    assert_eq!(bodies, ["Sample project", "Sample project"]);

    // The server may not know the project's name.
    waiting.runs[0].subject = None;
    ask(&mut waiting, "question-2");
    let alerts = observe(&mut notifier, &waiting).alerts;
    assert_eq!(alerts[0].body, "second-opinion");
}
