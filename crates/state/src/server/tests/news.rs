//! What a server has to tell the user, and when, whichever server is on screen.
//! Which changes are news is `tern-notifications`' to test.

use tern_notifications::workflows::{Need, News, Waiting};
use tern_notifications::{About, AlertKind};
use tern_protocol::ids::ThreadId;
use tern_protocol::workflow::{WorkflowQuestion, WorkflowRun};

use super::*;

const SECOND: Duration = Duration::from_secs(1);
/// How long the end of a thread that waited for its work is held back.
const HELD: Duration = Duration::from_secs(5);
const HALF_MINUTE: Duration = Duration::from_secs(30);

fn a() -> About {
    About::Thread(ThreadId("a".into()))
}

/// The rows of [`rows`], whose thread is at `status` and waits for its own work
/// when `waits`.
fn thread(status: &str, waits: bool) -> Value {
    let mut rows = rows(status);
    let thread = &mut rows["snapshot"]["threads"][0];
    if status == "completed" {
        thread["latestRunCompletedAt"] = json!("2026-12-01T12:05:00Z");
    }
    if waits {
        thread["pendingBackgroundTasks"] =
            json!([{ "taskId": "watch", "kind": "monitor", "awaited": true }]);
    }
    rows
}

impl Window {
    /// The threads that `input` tells of as done, each with its server.
    fn done(&mut self, input: Input) -> Vec<(String, About)> {
        let news = self.take(input).news;
        let alerts = news.into_iter().flat_map(|(server, News { alerts, .. })| {
            alerts.into_iter().map(move |alert| {
                assert_eq!(alert.kind, AlertKind::Completed);
                (server.0.clone(), alert.about)
            })
        });
        alerts.collect()
    }

    fn rows(&mut self, server: ServerId, rows: Value) -> Vec<(String, About)> {
        let item = serde_json::from_value(rows).unwrap();
        let time = self.time();
        self.done(Input::Shell { server, item, time })
    }

    /// The computer's time, which goes along with the window's.
    fn time(&self) -> Timestamp {
        Timestamp::UNIX_EPOCH + (self.now - self.began)
    }

    fn wakes_in(&self) -> Duration {
        self.state.wakes().earliest() - self.now
    }

    /// Has the thread of `server` end and wait for its work, which then ends too.
    fn hold(&mut self, server: ServerId) {
        for rows in [
            thread("running", false),
            thread("completed", true),
            thread("completed", false),
        ] {
            assert_eq!(self.rows(server, rows), []);
        }
    }
}

#[test]
fn a_thread_tells_that_it_is_done_off_screen_and_on_another_server_too() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    let away = window.follow(AWAY, "away");
    for (server, origin) in [(home, HOME), (away, AWAY)] {
        window.link(server, Link::Connected);
        assert_eq!(window.rows(server, thread("running", false)), []);
        let done = window.rows(server, thread("completed", false));
        assert_eq!(done, [(origin.into(), a())]);
        assert_eq!(window.rows(server, thread("completed", false)), []);
    }
}

#[test]
fn what_was_held_back_is_told_as_its_time_comes_though_nothing_changes() {
    let mut window = Window::new();
    let servers = [HOME, AWAY].map(|origin| {
        let server = window.follow(origin, "token");
        window.link(server, Link::Connected);
        window.hold(server);
        server
    });
    assert_eq!(window.wakes_in(), HELD);
    window.now += HELD - SECOND;
    // Another input is no sign that the time has come.
    assert_eq!(window.done(Input::WentElsewhere), []);
    let time = window.time();
    assert_eq!(window.done(Input::Woke(time)), []);
    window.now += SECOND;
    // The computer's clock was set back meanwhile.
    let done = window.done(Input::Woke(Timestamp::UNIX_EPOCH));
    assert_eq!(done, [(HOME.into(), a()), (AWAY.into(), a())]);
    assert_eq!(window.done(Input::Woke(time)), []);
    assert!(window.wakes_in() > HELD, "nothing is held back");
    for server in servers {
        assert_eq!(window.rows(server, thread("completed", false)), []);
    }
}

#[test]
fn what_is_held_back_waits_for_the_server_to_say_how_it_is_after_a_lost_connection() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    window.link(home, Link::Connected);
    window.hold(home);
    window.link(home, Link::Disconnected("gone".into()));
    assert_eq!(window.wakes_in(), HALF_MINUTE);
    window.link(home, Link::Connecting);
    window.link(home, Link::Connected);
    assert_eq!(window.wakes_in(), HALF_MINUTE);
    window.now += HELD;
    let time = window.time();
    assert_eq!(window.done(Input::Woke(time)), []);
    // It did not start again, and is held back anew from here.
    assert_eq!(window.rows(home, thread("completed", false)), []);
    assert_eq!(window.wakes_in(), HELD);
    window.now += HELD;
    let time = window.time();
    assert_eq!(window.done(Input::Woke(time)), [(HOME.into(), a())]);
}

#[test]
fn a_question_of_a_run_is_told_of_the_server_that_has_it_and_not_of_the_one_before() {
    let run: WorkflowRun = serde_json::from_value(json!({
        "runId": "run-1", "workflow": "second-opinion", "version": 1, "title": "Why?",
        "status": "running", "currentSteps": [], "pauses": 0, "retired": false,
        "startedAt": "2026-12-23T09:00:00.000Z", "updatedAt": "2026-12-23T09:00:00.000Z",
    }))
    .unwrap();
    let question: WorkflowQuestion = serde_json::from_value(json!({
        "runId": "run-1", "name": "decide", "questionId": "question-1",
        "title": "Which?", "text": "Two will do.", "choices": [], "references": [],
        "askedAt": "2026-12-23T09:10:00.000Z",
    }))
    .unwrap();
    let mut window = Window::new();
    window.follow(HOME, "token");
    let before = window.follow(AWAY, "old");
    let away = window.follow(AWAY, "new");
    let mut told = |server, waiting| window.take(Input::RunsWait { server, waiting }).news;
    let asks = || Some(vec![Waiting::new(&run, &[&question])]);
    assert_eq!(told(away, Some(Vec::new())), []);
    assert_eq!(told(before, asks()), []);
    let news = told(away, asks());
    let [(server, News { settled, alerts })] = &news[..] else {
        panic!("{news:?}");
    };
    assert_eq!((server, &settled[..]), (&key(AWAY), &[][..]));
    let need = Need::Answer(question.question_id.clone());
    assert_eq!(alerts[0].about, About::Run(run.run_id.clone(), need));
}
