use jiff::tz::Offset;
use serde_json::{Value, json};
use tern_core::testing::thread;
use tern_protocol::shell::{SettledOverride, ShellThreadStatus, ThreadLocation, ThreadShell};

use super::*;
use crate::wire::{Badge, Opened, Placed, Said, Splice, Status};

const TIME: Timestamp = Timestamp::UNIX_EPOCH;
const ASKED: &str = "1970-01-01T00:00:00Z";

/// A page with its server, as the page holds the list, with room for four rows in sight.
struct Page {
    desk: Desk,
    rows: Vec<Row>,
    cards: HashMap<String, Card>,
    now: Duration,
    sequence: u64,
}

impl Page {
    /// One that follows a server with a project and these threads.
    fn with(threads: Vec<ThreadShell>) -> Self {
        let mut page = Self::signed_out(false);
        page.ask(Ask::SignedIn { operates: true });
        page.ask(Ask::Connected);
        page.list(threads);
        page
    }

    fn signed_out(korean: bool) -> Self {
        let now = Duration::from_secs(5);
        let opening = Opening {
            origin: "ws://server.example".into(),
            korean,
            folded: Vec::new(),
        };
        let desk = Desk::new(opening, |_| Offset::UTC, Clock { now, time: TIME });
        let mut page = Self {
            desk,
            rows: Vec::new(),
            cards: HashMap::new(),
            now,
            sequence: 1,
        };
        page.ask(Ask::Sight { start: 0, end: 4 });
        page
    }

    /// The badge of the group that the list starts with.
    fn group_badge(&self) -> Badge {
        match &self.rows[0] {
            Row::Group { badge, .. } => badge.clone(),
            row => panic!("{row:?}"),
        }
    }

    /// The server sends its project with these threads.
    fn list(&mut self, threads: Vec<ThreadShell>) -> Turn {
        let project = json!({
            "id": "project", "title": "Harbor", "workspaceRoot": "/harbor",
            "createdAt": ASKED, "updatedAt": ASKED,
        });
        let snapshot = tern_protocol::shell::ShellSnapshot {
            schema_version: 2,
            snapshot_sequence: 1,
            projects: vec![serde_json::from_value(project).unwrap()],
            threads,
        };
        self.shell(ShellStreamItem::Snapshot {
            snapshot,
            resolved_repository_identity_roots: None,
        });
        self.shell(ShellStreamItem::Synchronized)
    }

    fn clock(&self) -> Clock {
        Clock {
            now: self.now,
            time: TIME,
        }
    }

    /// The server says this to a call, or refuses it.
    fn answer(&mut self, call: &Call, said: Option<Value>) -> Turn {
        let said = said.map(|said| said.to_string());
        let clock = self.clock();
        let turn = match said.as_deref() {
            Some(said) => self.desk.answer(call.number, said, clock),
            None => {
                let reason = String::new();
                self.desk
                    .failed(call.number, Failure::Refused { reason }, clock)
            }
        };
        self.show(turn)
    }

    fn ask(&mut self, ask: Ask) -> Turn {
        let turn = self.desk.apply(ask, self.clock());
        self.show(turn)
    }

    fn search(&mut self, query: &str) -> Turn {
        self.ask(Ask::Search {
            query: query.into(),
            composing: false,
        })
    }

    fn shell(&mut self, item: ShellStreamItem) -> Turn {
        let turn = self.desk.shell(item, self.clock());
        self.show(turn)
    }

    /// The server says that this thread is so now.
    fn updated(&mut self, thread: ThreadShell) -> Turn {
        self.sequence += 1;
        self.shell(ShellStreamItem::ThreadUpdated {
            sequence: self.sequence,
            location: ThreadLocation::Active,
            thread: Box::new(thread),
        })
    }

    /// Puts the turn in as the page does, which then has the rows of the desk and the card
    /// of each thread in sight.
    fn show(&mut self, turn: Turn) -> Turn {
        if let Some(Splice {
            start,
            removed,
            rows,
        }) = &turn.list
        {
            let put = rows.iter().map(|row| match row {
                Placed::Moved(place) => self.rows[*place].clone(),
                Placed::New(row) => row.clone(),
            });
            let put: Vec<Row> = put.collect();
            self.rows.splice(*start..start + removed, put);
        }
        assert_eq!(self.rows, self.desk.rows);
        let cards = turn.cards.iter();
        let cards = cards.map(|card| (card.thread.clone(), card.clone()));
        self.cards.extend(cards);
        for (thread, card) in &self.desk.cards {
            assert_eq!(self.cards.get(thread), Some(card));
        }
        turn
    }

    fn threads(&self) -> Vec<&str> {
        let threads = self.rows.iter().filter_map(|row| match row {
            Row::Thread { thread, .. } => Some(thread.as_str()),
            _ => None,
        });
        threads.collect()
    }

    fn selected(&self) -> Option<&str> {
        let mut cards = self.desk.cards.values();
        let card = cards.find(|card| card.selected);
        card.map(|card| card.thread.as_str())
    }
}

/// A thread the user wrote in `minutes` after the others.
fn row(id: &str, minutes: i64) -> ThreadShell {
    let at = TIME + jiff::SignedDuration::from_mins(minutes);
    ThreadShell {
        latest_user_authored_message_at: Some(at.to_string()),
        ..thread(id, "project", id, ASKED)
    }
}

fn settled(row: ThreadShell) -> ThreadShell {
    ThreadShell {
        settled_override: Some(SettledOverride::Settled),
        settled_at: Some(ASKED.into()),
        ..row
    }
}

/// The one call of this `method` that a turn makes.
fn called<'a>(turn: &'a Turn, method: &str) -> &'a Call {
    let mut calls = turn.calls.iter().filter(|call| call.method == method);
    let call = calls.next().unwrap();
    assert!(calls.next().is_none(), "{:?}", turn.calls);
    call
}

fn commands(turn: &Turn) -> usize {
    let calls = turn.calls.iter();
    calls.filter(|call| call.method == DISPATCH_COMMAND).count()
}

#[test]
fn a_code_is_exchanged_once_and_the_form_says_how_that_goes() {
    let mut page = Page::signed_out(false);
    let pair = |typed: &str| Ask::Pair {
        typed: typed.into(),
    };
    assert_eq!(page.ask(pair(" ")).pair, None);
    let turn = page.ask(pair("https://server.example/pair#token=CODE"));
    assert_eq!(turn.pair.as_deref(), Some("CODE"));
    assert!(turn.form.unwrap().pairing);
    assert_eq!(page.ask(pair("CODE")).pair, None, "one is under way");

    let problem = Some("It expired.".to_owned());
    let refused = Ask::NotPaired {
        problem: problem.clone(),
    };
    let form = page.ask(refused).form.unwrap();
    assert_eq!((form.pairing, form.problem), (false, problem));
    assert!(page.ask(pair("CODE")).pair.is_some());
    let form = page.ask(Ask::SignedIn { operates: true }).form.unwrap();
    assert_eq!((form.pairing, form.problem), (false, None));
}

#[test]
fn signing_out_leaves_nothing_of_the_server() {
    let mut page = Page::with(vec![row("a", 1)]);
    page.ask(Ask::Open { thread: "a".into() });
    page.search("a");
    let turn = page.ask(Ask::SignedOut);
    assert_eq!(turn.place.unwrap().thread, None);
    assert!(page.rows.is_empty() && page.desk.cards.is_empty());

    // As it is for another session, which the connection of the first says nothing of.
    let turn = page.ask(Ask::SignedIn { operates: true });
    assert_eq!(turn.link, Some(Link::Connecting));
    assert_eq!(page.ask(Ask::Connected).link, Some(Link::Loading));
    assert_eq!(page.list(vec![row("b", 1)]).link, Some(Link::Connected));
    assert_eq!(page.threads(), ["b"]);
}

#[test]
fn the_top_bar_names_the_thread_of_the_address_once_it_is_listed() {
    let mut page = Page::signed_out(true);
    page.ask(Ask::SignedIn { operates: true });
    page.ask(Ask::Connected);
    let go = |thread: &str| Ask::Go {
        thread: Some(thread.into()),
    };
    let place = page.ask(go("a")).place.unwrap();
    assert_eq!((place.thread.as_deref(), place.open), (Some("a"), None));
    let failed = ThreadShell {
        status: ShellThreadStatus::Failed,
        ..row("a", 1)
    };
    page.list(vec![failed]);
    let opened = Opened {
        title: "a".into(),
        project: "Harbor".into(),
        badge: page.group_badge(),
        status: Some(Said {
            status: Status::Failed,
            words: "실패".into(),
        }),
    };
    assert_eq!(page.desk.place.open, Some(opened));
    // One the server does not list is left at the next word of its threads.
    page.ask(go("gone"));
    page.updated(row("a", 2));
    assert_eq!(page.desk.place.thread, None);
}

#[test]
fn the_server_hears_which_thread_the_user_sees() {
    let unread = ThreadShell {
        last_visited_at: Some(None),
        ..row("a", 1)
    };
    let mut page = Page::with(vec![unread]);
    page.ask(Ask::Active { active: false });
    assert_eq!(commands(&page.ask(Ask::Open { thread: "a".into() })), 0);
    let turn = page.ask(Ask::Active { active: true });
    let visit = called(&turn, DISPATCH_COMMAND);
    assert_eq!(visit.input["type"], "thread.visit");
    assert_eq!(visit.input["threadId"], "a");
}

#[test]
fn a_thread_that_moves_to_the_top_sends_itself_alone() {
    let mut page = Page::with(vec![row("a", 3), row("b", 2), row("c", 1)]);
    assert_eq!(page.threads(), ["a", "b", "c"]);
    let turn = page.updated(row("c", 4));
    assert_eq!(page.threads(), ["c", "a", "b"]);
    let list = turn.list.unwrap();
    let moved = list.rows.iter().all(|row| matches!(row, Placed::Moved(_)));
    assert!(moved, "{list:?}");
    // What the list does not show leaves all as it is.
    let twice = page.updated(row("c", 4));
    assert_eq!((twice.list, twice.cards), (None, Vec::new()));
}

#[test]
fn a_card_goes_over_once_it_is_in_sight_and_when_it_says_something_else() {
    let threads = (0..9).map(|at| row(&at.to_string(), -at)).collect();
    let mut page = Page::with(threads);
    // The name of the group is one of the four rows.
    assert_eq!(page.desk.cards.len(), 3);
    let titled = |id: &str, minutes| ThreadShell {
        title: "Another".into(),
        ..row(id, minutes)
    };
    assert!(page.updated(titled("8", -8)).cards.is_empty());
    let turn = page.updated(titled("1", -1));
    assert_eq!(turn.cards.len(), 1);
    assert_eq!(page.cards["1"].title, "Another");
    let turn = page.ask(Ask::Sight { start: 7, end: 99 });
    assert_eq!(turn.cards.len(), 3);
    assert_eq!(page.cards["8"].title, "Another");
    // The rows can be fewer by the time the page says what it shows.
    page.ask(Ask::Sight {
        start: 99,
        end: 120,
    });
    assert!(page.desk.cards.is_empty());
}

#[test]
fn a_pin_waits_for_the_server_and_goes_once() {
    let mut page = Page::with(vec![row("a", 2), row("b", 1)]);
    let pin = || Ask::Pin { thread: "b".into() };
    let turn = page.ask(pin());
    let call = called(&turn, DISPATCH_COMMAND);
    assert_eq!(call.input["type"], "thread.pin");
    assert_eq!(call.input["threadId"], "b");
    assert_eq!(page.threads(), ["a", "b"]);
    // Pressed again before the answer.
    assert_eq!(commands(&page.ask(pin())), 0);

    page.answer(call, None);
    assert_eq!(commands(&page.ask(pin())), 1, "the first was refused");
    page.updated(ThreadShell {
        pinned_at: Some(ASKED.into()),
        ..row("b", 1)
    });
    assert_eq!(page.rows[0], Row::Pinned);
    assert_eq!(page.threads(), ["b", "a"]);
    assert!(page.cards["b"].pinned);
}

#[test]
fn the_settled_thread_on_screen_gives_way_to_the_next_once_the_server_settled_it() {
    let mut page = Page::with(vec![row("a", 3), row("b", 2), row("c", 1)]);
    page.ask(Ask::Open { thread: "b".into() });
    assert_eq!(page.selected(), Some("b"));
    let turn = page.ask(Ask::Settle { thread: "b".into() });
    assert_eq!(page.selected(), Some("b"));
    page.updated(settled(row("b", 2)));
    let sequence = page.sequence;
    let call = called(&turn, DISPATCH_COMMAND);
    page.answer(call, Some(json!({ "sequence": sequence })));
    assert_eq!(page.selected(), Some("c"));
    assert_eq!(page.threads(), ["a", "c"]);
}

#[test]
fn a_search_lists_what_the_server_finds_in_the_messages_too() {
    let mut page = Page::with(vec![row("harbor", 2), row("b", 1)]);
    page.search("harb");
    page.now += Duration::from_secs(1);
    let turn = page.ask(Ask::Woke);
    let call = called(&turn, SEARCH_THREADS);
    assert_eq!(call.input, json!({ "query": "harb" }));
    let found = json!({ "threadId": "b", "projectId": "project", "snippet": "a harbor" });
    page.answer(call, Some(json!({ "matches": [found] })));
    assert_eq!(page.threads(), ["harbor", "b"]);
    assert!(page.rows.contains(&Row::Found));
}

#[test]
fn a_thread_that_is_gone_is_no_longer_on_screen() {
    let mut page = Page::with(vec![row("a", 2), row("b", 1)]);
    page.ask(Ask::Open { thread: "a".into() });
    page.shell(ShellStreamItem::ThreadRemoved {
        sequence: 2,
        location: ThreadLocation::Active,
        thread_id: ThreadId("a".into()),
    });
    assert_eq!(page.threads(), ["b"]);
    assert_eq!(page.desk.state.selected(), None);
}

#[test]
fn folds_and_a_search_change_what_is_listed() {
    let mut page = Page::with(vec![row("a", 2), row("b", 1), settled(row("old", 0))]);
    assert_eq!(page.threads(), ["a", "b"]);
    page.ask(Ask::Unfold {
        shelf: Shelf::Settled,
    });
    assert_eq!(page.threads(), ["a", "b", "old"]);
    let Row::Group { group, .. } = &page.rows[0] else {
        panic!("{:?}", page.rows[0]);
    };
    let group = group.clone();
    page.ask(Ask::Fold {
        group: group.clone(),
    });
    assert_eq!(page.threads(), ["old"]);
    page.search("a");
    assert_eq!(page.threads(), ["a"], "a search opens what is folded");
    assert_eq!(page.search("nowhere").none_match, Some(true));
    page.search("");
    page.ask(Ask::Fold { group });
    assert_eq!(page.threads(), ["a", "b", "old"]);
}

#[test]
fn it_wakes_each_second_only_while_a_thread_works() {
    let mut page = Page::with(vec![row("a", 1)]);
    // The page began five seconds into its clock, and the half minute goes from there.
    let turn = page.ask(Ask::Connected);
    assert_eq!(turn.wake, 35_000.);
    let turn = page.updated(ThreadShell {
        status: ShellThreadStatus::Running,
        latest_run_started_at: Some(ASKED.into()),
        ..row("a", 1)
    });
    assert_eq!(turn.wake, 6_000.);
    page.now = Duration::from_millis(6_000);
    assert_eq!(page.ask(Ask::Woke).wake, 7_000.);
}

#[test]
fn a_group_has_another_badge_once_the_server_says_which_is_its_no_project() {
    let mut page = Page::with(vec![row("a", 1)]);
    assert_ne!(page.group_badge(), Badge::NoProject);
    let config = json!({ "scratchWorkspaceRoot": "/harbor", "providers": [] });
    let event = ConfigStreamEvent::Snapshot {
        config: serde_json::from_value(config).unwrap(),
    };
    let turn = page.desk.config(event, page.clock());
    page.show(turn);
    assert_eq!(page.group_badge(), Badge::NoProject);
}

#[test]
fn what_the_page_does_not_carry_out_is_named() {
    let mut page = Page::with(vec![row("a", 1)]);
    let turn = page.ask(Ask::Open { thread: "a".into() });
    let left = &turn.left;
    assert!(left.contains(&"tellBrowsers".to_owned()), "{left:?}");
}
