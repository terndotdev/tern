//! What is told, what the server hears was seen and where the window ends, as one update
//! has a thread end and another open. An alert goes by where the window was before the
//! event that brought it, and a visit by where it is once that is over.

use tern_protocol::command::Command;
use tern_sidebar::visits;
use tern_sidebar_view::footer::{Host as _, Page};

use super::*;

/// What lies over the thread on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Over {
    Nothing,
    Page(Page),
    Workflows,
}

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

const EACH: [Over; 7] = [
    Over::Nothing,
    Over::Page(Page::Archive),
    Over::Page(Page::PullRequests),
    Over::Page(Page::Issues),
    Over::Workflows,
    Over::Page(Page::Settings),
    Over::Page(Page::Usage),
];

/// What came of one update.
#[derive(Debug, PartialEq)]
struct Came {
    /// Whether the end of `a` and that of `b` were told of.
    told: [bool; 2],
    /// The threads the server heard were seen, in that order.
    seen: Vec<String>,
    /// The thread that shows then.
    on: String,
}

struct Desk<'a> {
    workspace: Entity<Workspace>,
    server: tokio::sync::mpsc::UnboundedSender<Incoming>,
    sent: Box<dyn FnMut() -> Vec<Command>>,
    /// Counts the changes of the rows, each of which has a time of its own.
    changes: u64,
    cx: &'a mut VisualTestContext,
}

impl<'a> Desk<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let (workspace, cx) = open_beside_runs(cx);
        let server = follow_channel(&workspace, cx);
        let (backend, sent) = Backend::record_dispatches();
        workspace.update(cx, |this, _| this.answer_by(backend));
        Self {
            workspace,
            server,
            sent: Box::new(sent),
            changes: 0,
            cx,
        }
    }

    /// The rows with the threads `a` and `b` at `status`, and with `started` besides.
    fn rows(&mut self, status: ShellThreadStatus, started: Option<&str>) -> Event {
        self.changes += 1;
        let (hour, minute) = (12 + self.changes / 60, self.changes % 60);
        let at = |name: &str| {
            let mut row = thread(name);
            row.last_visited_at = Some(None);
            row
        };
        let ending = ["a", "b"].map(|name| {
            let mut row = at(name);
            row.status = status;
            row.updated_at = format!("2026-12-01T{hour:02}:{minute:02}:00Z");
            row.latest_run_completed_at =
                (status == ShellThreadStatus::Completed).then(|| row.updated_at.clone());
            row
        });
        let shell = self.workspace.read_with(self.cx, |this, _| Shell {
            threads: ending.into_iter().chain(started.map(at)).collect(),
            sequence: this.shell().sequence + 1,
            ..this.shell().clone()
        });
        Event::Shell(test_support::snapshot(shell))
    }

    /// Has the server send `events`, which come in one batch.
    fn send(&mut self, events: Vec<Event>) {
        for event in events {
            assert!(self.server.send(Incoming::Backend(Box::new(event))).is_ok());
        }
        draw(self.cx);
    }

    /// Goes to `a`, at work as `b` is, with `over` over it and nothing told of yet.
    fn begin(&mut self, over: Over) {
        let running = self.rows(ShellThreadStatus::Running, None);
        self.send(vec![running]);
        self.cx.update(|window, cx| {
            self.workspace.update(cx, |this, cx| {
                this.close_settings(window, cx);
                this.close_usage(window, cx);
                this.select(Some(ThreadId("a".into())), cx);
                match over {
                    Over::Nothing => {}
                    Over::Page(page) => this.open_page(page, window, cx),
                    Over::Workflows => this.toggle_workflows(window, cx),
                }
            });
            toast::forget(DismissToasts::All, cx);
        });
        draw(self.cx);
        // The next visit is not held back for the last one.
        self.cx.executor().advance_clock(visits::THROTTLE);
        draw(self.cx);
        (self.sent)();
    }

    fn came(&mut self) -> Came {
        let told = ["toast-wss://fake.invalid#a", "toast-wss://fake.invalid#b"]
            .map(|toast| self.cx.debug_bounds(toast).is_some());
        let seen = (self.sent)()
            .into_iter()
            .filter_map(|command| match command {
                Command::ThreadVisit { thread_id, .. } => Some(thread_id.0),
                _ => None,
            });
        let on = self.workspace.read_with(self.cx, |this, _| {
            this.state.selected().map(|thread| thread.0.clone())
        });
        Came {
            told,
            seen: seen.collect(),
            on: on.unwrap_or_default(),
        }
    }
}

impl Over {
    /// Whether it still lies over the thread that opens. The others are left for it.
    fn stays(self) -> bool {
        matches!(self, Self::Page(Page::Settings | Page::Usage))
    }
}

/// What is expected: whether `a` and `b` are told of, which threads the server hears were
/// seen, and which one shows.
fn came(told: [bool; 2], seen: &[&str], on: &str) -> Came {
    Came {
        told,
        seen: seen.iter().map(|&thread| thread.into()).collect(),
        on: on.into(),
    }
}

#[test]
fn an_end_is_told_of_unless_the_user_sees_it() {
    run("alone_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn alone_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    for over in EACH {
        desk.begin(over);
        let ended = desk.rows(ShellThreadStatus::Completed, None);
        desk.send(vec![ended]);
        let covered = over != Over::Nothing;
        let seen: &[&str] = if covered { &[] } else { &["a"] };
        assert_eq!(desk.came(), came([covered, true], seen, "a"), "{over:?}");
    }
}

// One event has the thread on screen end and the next one open. Whoever saw the first end
// is not told of it, though the window is elsewhere by the time the event is over.
#[test]
fn an_end_is_told_of_by_where_the_window_was_as_the_same_event_opens_another() {
    run("one_event_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn one_event_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    for over in EACH {
        desk.begin(over);
        let starts = Input::Starting(ThreadId("c".into()));
        desk.workspace
            .update(desk.cx, |this, cx| this.take(starts, cx));
        let ended = desk.rows(ShellThreadStatus::Completed, Some("c"));
        desk.send(vec![ended]);
        // The server hears of the thread that shows then, not of the one that was left.
        let seen: &[&str] = if over.stays() { &[] } else { &["c"] };
        let told = [over != Over::Nothing, true];
        assert_eq!(desk.came(), came(told, seen, "c"), "{over:?}");
    }
}

#[test]
fn an_end_in_one_batch_with_what_opens_goes_by_the_order_they_came_in() {
    run("one_batch_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn one_batch_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let opens = || Event::Launched(ThreadId("b".into()));
    for over in EACH {
        let covered = over != Over::Nothing;
        desk.begin(over);
        let ended = desk.rows(ShellThreadStatus::Completed, None);
        desk.send(vec![ended, opens()]);
        // The alert of `b` goes again as that opens.
        let told = [covered, over.stays()];
        let seen: &[&str] = match over {
            Over::Nothing => &["a", "b"],
            _ if over.stays() => &[],
            _ => &["b"],
        };
        assert_eq!(desk.came(), came(told, seen, "b"), "ends first, {over:?}");

        desk.begin(over);
        let ended = desk.rows(ShellThreadStatus::Completed, None);
        desk.send(vec![opens(), ended]);
        let told = [true, over.stays()];
        // That it ended is heard a little later, as its opening just was.
        let seen: &[&str] = if over.stays() { &[] } else { &["b"] };
        assert_eq!(desk.came(), came(told, seen, "b"), "opens first, {over:?}");
    }
}

#[test]
fn a_thread_that_ended_and_is_gone_takes_its_alert_along() {
    run("gone_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn gone_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    for over in EACH {
        desk.begin(over);
        let ended = desk.rows(ShellThreadStatus::Completed, None);
        let mut gone = desk.rows(ShellThreadStatus::Completed, None);
        if let Event::Shell(ShellStreamItem::Snapshot { snapshot, .. }) = &mut gone {
            snapshot.threads.retain(|row| row.id.0 != "a");
        }
        desk.send(vec![ended, gone]);
        let seen: &[&str] = match over {
            Over::Nothing => &["a"],
            _ => &[],
        };
        assert_eq!(desk.came(), came([false, true], seen, ""), "{over:?}");
    }
}
