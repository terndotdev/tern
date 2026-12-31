//! Which alerts the user saw come up, and when a server hears that they saw a thread. What
//! is an alert at all, `news.rs` and `workflows.rs` have.

use tern_notifications::About;
use tern_notifications::present::DismissToasts;
use tern_notifications::workflows::Need;
use tern_protocol::coordination::{CoordinationItem, CoordinationOrigin};
use tern_protocol::ids::{ThreadId, WorkflowQuestionId, WorkflowRunId};
use tern_scheduled::coordination::CoordinationEvent;
use tern_scheduled::testing::{ASKING, asking_graph, workflow_runs};
use tern_scheduled::workflows::doing::Doing;

use super::*;

/// Every page that lies over the conversation.
const PAGES: [Layer; 6] = [
    Layer::Archive,
    Layer::Listing(ListingKind::Pulls),
    Layer::Listing(ListingKind::Issues),
    Layer::Workflows,
    Layer::Settings,
    Layer::Usage,
];

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// The rows with a thread for each of `threads` at `status`, changed at that minute.
fn listing(threads: &[&str], status: &str, minute: u32) -> Value {
    let mut rows = rows(status);
    let row = rows["snapshot"]["threads"][0].clone();
    let changed = format!("2026-12-01T12:{minute:02}:00Z");
    let threads = threads.iter().map(|thread| {
        let mut row = row.clone();
        row["id"] = json!(thread);
        row["updatedAt"] = json!(changed);
        row["lastVisitedAt"] = json!("2026-12-01T11:00:00Z");
        if status == "completed" {
            row["latestRunCompletedAt"] = json!(changed);
        }
        row
    });
    rows["snapshot"]["threads"] = threads.collect();
    rows
}

/// A window on the thread `a` of the first of two servers, each with `a` and `b` at work.
fn window() -> (Window, ServerId, ServerId) {
    let mut window = Window::new();
    let [home, away] = [HOME, AWAY].map(|origin| {
        let server = window.follow(origin, "token");
        window.link(server, Link::Connected);
        window.shell(server, listing(&["a", "b"], "running", 1));
        server
    });
    window.take(Input::Activated(true));
    window.take(Input::ServerShown(key(HOME)));
    window.take(Input::Select(Some(id("a"))));
    window.take(Input::UpdateEnded);
    // The next visit is not held back for the last one.
    window.now += tern_sidebar::visits::THROTTLE;
    (window, home, away)
}

fn open(layer: Layer) -> Input {
    Input::Pages(PageChange::Open(layer))
}

/// What `out` tells of, and whether the user saw that come up.
fn told(out: Out) -> Vec<(About, bool)> {
    let tells = tells(out).into_iter();
    let alerts = tells.flat_map(|tell| {
        let on_screen = tell.on_screen;
        tell.news.alerts.into_iter().map(move |alert| {
            let seen = on_screen.contains(&alert.about);
            (alert.about, seen)
        })
    });
    alerts.collect()
}

fn thread(name: &str, seen: bool) -> (About, bool) {
    (About::Thread(id(name)), seen)
}

impl Window {
    /// Has both threads of `server` end by one event, which lists `also` too.
    fn ends(&mut self, server: ServerId, also: Option<&str>) -> Out {
        let threads: Vec<_> = ["a", "b"].into_iter().chain(also).collect();
        self.shell_out(server, listing(&threads, "completed", 2))
    }

    /// What the alerts need no longer to say.
    fn seen(&self) -> Vec<String> {
        let seen = self.state.shown().seen.into_iter();
        let keys = seen.map(|seen| match seen {
            DismissToasts::Alert(key) | DismissToasts::Run(key) => key,
            other @ (DismissToasts::All | DismissToasts::Server(_)) => panic!("{other:?}"),
        });
        keys.collect()
    }
}

#[test]
fn the_user_sees_a_thread_end_that_is_on_screen_and_no_other() {
    let (mut window, home, away) = window();
    let out = window.ends(home, None);
    assert_eq!(visit(&out), Some((false, None)));
    assert_eq!(told(out), [thread("a", true), thread("b", false)]);
    // Another server has threads of the same names.
    let out = window.ends(away, None);
    assert_eq!(visit(&out), None);
    assert_eq!(told(out), [thread("a", false), thread("b", false)]);
}

#[test]
fn a_page_over_the_thread_hides_that_it_ends_until_it_goes() {
    for page in PAGES {
        let (mut window, home, _) = window();
        window.take(open(page));
        window.take(Input::UpdateEnded);
        assert_eq!(window.seen(), [""; 0], "{page:?}");
        let out = window.ends(home, None);
        assert_eq!(visit(&out), None, "{page:?}");
        assert_eq!(told(out), [thread("a", false), thread("b", false)]);

        // It shows for a moment as another page takes the place of this one.
        window.take(Input::Pages(PageChange::Close(page)));
        window.take(open(Layer::Settings));
        assert_eq!(visit(&window.take(Input::UpdateEnded)), None, "{page:?}");
        window.take(Input::Pages(PageChange::Close(Layer::Settings)));
        assert!(window.state.lags());
        assert_eq!(visit(&window.take(Input::UpdateEnded)), Some((false, None)));
        assert_eq!(window.seen(), [format!("{HOME}#a")], "{page:?}");
        assert!(!window.state.lags());
    }
}

// The thread is under the page that the usage makes way for, so nobody saw it in between.
#[test]
fn a_page_that_the_usage_makes_way_for_shows_nothing_of_the_thread_under_it() {
    for page in PAGES.into_iter().filter(|page| *page != Layer::Usage) {
        let (mut window, home, _) = window();
        window.take(open(Layer::Usage));
        window.take(Input::UpdateEnded);
        window.ends(home, None);
        assert_eq!(visit(&window.take(open(page))), None, "{page:?}");
        assert_eq!(visit(&window.take(Input::UpdateEnded)), None, "{page:?}");
        assert_eq!(window.seen(), [""; 0], "{page:?}");
        window.take(Input::Pages(PageChange::Close(page)));
        assert_eq!(visit(&window.take(Input::UpdateEnded)), Some((false, None)));
    }
}

#[test]
fn an_alert_goes_by_where_the_window_was_as_the_same_input_leads_elsewhere() {
    let (mut window, home, _) = window();
    window.take(Input::Starting(id("c")));
    let out = window.ends(home, Some("c"));
    assert_eq!(window.state.selected(), Some(&id("c")));
    // The server hears of the one that shows then.
    assert_eq!(visit(&out), Some((true, None)));
    assert_eq!(told(out), [thread("a", true), thread("b", false)]);
}

#[test]
fn nothing_is_seen_in_a_window_that_is_not_the_active_one() {
    let (mut window, home, _) = window();
    window.take(Input::Activated(false));
    window.take(Input::UpdateEnded);
    assert_eq!(window.seen(), [""; 0]);
    let out = window.ends(home, None);
    assert_eq!(visit(&out), None);
    // The window tells it all the same, as another app is in front.
    assert!(!window.state.window_active());
    assert_eq!(told(out), [thread("a", true), thread("b", false)]);
    window.take(Input::Activated(true));
    assert_eq!(visit(&window.take(Input::UpdateEnded)), Some((false, None)));
    assert_eq!(window.seen(), [format!("{HOME}#a")]);
}

#[test]
fn the_page_of_the_workflows_shows_what_its_open_run_or_coordinator_asks() {
    let run = |id: &str| WorkflowRunId(id.into());
    let does = |doing| Input::Workflows(WorkflowsChange::User(doing));
    for opened in [Some("run-1"), Some("run-2"), None] {
        let (mut window, home, _) = window();
        window.config(
            home,
            json!({
                "providers": [],
                "environment": { "environmentId": "home", "capabilities": {
                    "workflows": true, "coordination": true,
                }},
            }),
        );
        let came = |runs| WorkflowsChange::Came {
            server: home,
            event: WorkflowEvent::Runs(Box::new(runs)),
        };
        let mut asks = workflow_runs(window.time());
        let mut quiet = asks.clone();
        quiet.questions.clear();
        asks.revision += 1;
        window.take(Input::Workflows(came(quiet)));
        window.take(open(Layer::Workflows));
        window.take(does(Doing::OpenRun(opened.map(run))));
        let question = WorkflowQuestionId("question-1".into());
        let about = About::Run(run("run-1"), Need::Answer(question));
        let told_of = told(window.take(Input::Workflows(came(asks))));
        assert_eq!(told_of, [(about, opened == Some("run-1"))], "{opened:?}");
    }

    for opens in [true, false] {
        let (mut window, home, _) = window();
        let came = |graph| {
            let (sequence, graphs) = (1, vec![graph]);
            let snapshot = CoordinationItem::Snapshot { sequence, graphs };
            let event = CoordinationEvent::Item(snapshot);
            Input::Workflows(WorkflowsChange::WorkersCame {
                server: home,
                event,
            })
        };
        // Only a worker that was given a task tells of what it asks.
        let mut asks = asking_graph(window.time());
        for row in &mut asks.threads {
            row.origin = Some(CoordinationOrigin::Delegated);
        }
        let mut quiet = asks.clone();
        quiet.threads.iter_mut().for_each(|row| row.asks.clear());
        window.take(came(quiet));
        window.take(open(Layer::Workflows));
        if opens {
            window.take(does(Doing::OpenWorkers(id(ASKING))));
        }
        let told_of = told(window.take(came(asks)));
        assert!(!told_of.is_empty());
        assert!(told_of.iter().all(|(_, seen)| *seen == opens));
    }
}
