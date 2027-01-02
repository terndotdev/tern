//! Which cards say something else after what happened, and that each is what it would be
//! from nothing.

use std::collections::HashMap;

use tern_connections::servers::ServerThread;
use tern_git::status_reads::Reread;
use tern_notifications::badge::Badge;
use tern_protocol::performance::Pressure;
use tern_protocol::shell::{SettledOverride, ShellThreadStatus};
use tern_sidebar::Entry;
use tern_sidebar::hover_card;
use tern_sidebar::rows::{List, Row};
use tern_sidebar::shown::{AroundThread, ShownThread};
use tern_thread_panel::performance::weighing_on;

use super::super::super::super::{Said, WatchId};
use super::list::{Counted, SIZES, row_of, updated};
use super::*;

const NONE: &[&str] = &[];

/// Where a thread's card is in a list: its server, its id and whether it is in a group.
pub(super) fn cards_of(list: &List<ServerKey>) -> Vec<(ServerKey, ThreadId, bool)> {
    let cards = list.rows().into_iter().filter_map(|row| match row {
        Row::Entry { server, entry, .. } => match entry {
            Entry::Working(id) => Some((server, id, false)),
            Entry::Thread { id, grouped } => Some((server, id, grouped)),
            Entry::Group(_) | Entry::Heading(_) => None,
        },
        Row::Found { id, .. } => Some((list.active.clone()?, id, false)),
        Row::Server(_) | Row::ServerNote(_) | Row::FoundHeading => None,
    });
    cards.collect()
}

/// The card worked out from nothing by what the state knows.
pub(super) fn card_from_nothing(
    window: &Window,
    server: &ServerKey,
    thread: &ThreadId,
    grouped: bool,
) -> ShownThread {
    let state = &window.state;
    let followed = state.servers().get(server).unwrap();
    let on_screen = state.servers().active_key() == Some(server);
    let mut threads = followed.shell().threads.iter();
    let thread = threads.find(|row| row.id == *thread).unwrap();
    let mut projects = followed.shell().projects.iter();
    let project = projects.find(|project| project.id == thread.project_id);
    let names = state.server_names();
    let (_, machine) = names.into_iter().find(|(key, _)| key == server).unwrap();
    let config = followed.config();
    let picked = state.picked().threads();
    let selected = if picked.is_empty() {
        state.selected() == Some(&thread.id)
    } else {
        picked.contains(&thread.id)
    };
    let pressure = state.pressure().filter(|_| on_screen);
    let alert = ServerThread::new(server.clone(), thread.id.clone()).key();
    let around = AroundThread {
        thread,
        project,
        settings: &state.sidebar_prefs().settings,
        no_project: project.is_some_and(|project| followed.is_no_project(project)),
        grouped,
        machine,
        checkout: state.checkout_on(server, thread),
        driver: config.and_then(|config| hover_card::driver(thread, &config.providers)),
        pressure: pressure.and_then(|pressure| weighing_on(pressure, &thread.id)),
        selected: on_screen && selected && state.lock_reason().is_none(),
        unseen: state.unseen_alerts().contains(&alert),
    };
    around.shown()
}

/// Has the server on screen say that this thread weighs on its computer, or that none does.
pub(super) fn weigh(window: &mut Window, thread: Option<&str>) {
    let heaviest = thread.map(|thread| {
        json!({
            "threadId": thread, "provider": "codex",
            "usage": { "residentBytes": 2_000_000_000_u64, "cpuPercent": 180.0 }
        })
    });
    let heaviest: Vec<_> = heaviest.into_iter().collect();
    let pressure = json!({ "memory": "severe", "cpu": "severe", "heaviest": heaviest });
    let pressure: Pressure = serde_json::from_value(pressure).unwrap();
    // Those of what a thread uses do not take it.
    let streams: Vec<WatchId> = window.state.open().watches.into_iter().collect();
    for id in streams {
        let said = Said::Pressure(Some(pressure.clone()));
        window.take(Input::Watched { id, said });
    }
}

/// The cards of a whole list, as if all of it were in sight.
struct Cards {
    list: Counted,
    drawn: HashMap<String, ShownThread>,
}

impl Cards {
    fn new(count: usize) -> Self {
        let mut list = Counted::new(count);
        list.window.update_ended();
        let mut cards = Self {
            list,
            drawn: HashMap::new(),
        };
        cards.others();
        cards
    }

    /// Those that differ from the last time, or were not there then. One of the server that
    /// is not on screen has that before it.
    fn others(&mut self) -> Vec<String> {
        let time = self.list.window.time();
        let list = self.list.window.state.sidebar(time);
        let mut drawn = HashMap::new();
        for (server, thread, grouped) in cards_of(&list) {
            let state = &self.list.window.state;
            let card = state.sidebar_card(&server, &thread, grouped).unwrap();
            let name = if Some(&server) == list.active.as_ref() {
                thread.0
            } else {
                format!("away {thread}")
            };
            drawn.insert(name, card);
        }
        let before = std::mem::replace(&mut self.drawn, drawn);
        let drawn = self.drawn.iter();
        let others = drawn.filter(|(name, card)| before.get(*name) != Some(card));
        let mut others: Vec<String> = others.map(|(name, _)| name.clone()).collect();
        others.sort();
        others
    }

    #[track_caller]
    fn become_others(&mut self, expected: &[&str], input: Input) {
        self.list.window.take(input);
        assert_eq!(self.others(), expected);
    }

    /// Changes the row of `thread` of the server on screen, which moves no row and is seen on
    /// its card alone.
    #[track_caller]
    fn changes(&mut self, thread: &str, change: impl FnOnce(&mut ThreadShell)) {
        self.list.changes(NONE, thread, change);
        assert_eq!(self.others(), [thread]);
    }
}

#[test]
fn a_change_of_one_thread_is_seen_on_its_card_alone() {
    for count in SIZES {
        let mut cards = Cards::new(count);
        cards.changes("t0000", |row| row.title = "Another".into());
        cards.changes("t0000", |row| {
            row.latest_run_completed_at = Some("2026-12-01T12:30:00Z".into());
        });
        cards.changes("t0000", |row| {
            row.last_visited_at = Some(Some(BEGAN.into()))
        });
        cards.changes("t0001", |row| row.status = ShellThreadStatus::Waiting);

        // Those around one that goes to another place are the same.
        let (home, time) = (cards.list.home, cards.list.window.time());
        let pins = cards
            .list
            .changed("t0000", |row| row.pinned_at = Some(BEGAN.into()));
        cards.become_others(&["t0000"], pins);
        cards.become_others(&["new"], updated(home, 100, row_of("new"), time));
        let mut settled = row_of("new");
        settled.settled_override = Some(SettledOverride::Settled);
        cards.become_others(NONE, updated(home, 101, settled, time));
        let mut away = row_of("t0000");
        away.title = "Another".into();
        let away = updated(cards.list.away, 100, away, time);
        cards.become_others(&["away t0000"], away);
    }
}

#[test]
fn what_no_card_says_leaves_them_as_they_are() {
    for count in SIZES {
        let mut cards = Cards::new(count);
        let (home, time) = (cards.list.home, cards.list.window.time());
        let mut settings = config();
        settings["providers"][0]["usageLimits"]["windows"][0]["usedPercent"] = json!(95.0);
        let settings = serde_json::from_value::<ServerConfig>(settings).unwrap();
        for input in [
            Input::Activated(false),
            Input::ThreadPanel { open: true },
            Input::Failed("It went wrong.".into()),
            Input::Language(Locale::English),
            // What is left of an account is another with each answer.
            Input::Providers {
                server: home,
                providers: settings.providers.clone(),
                time,
            },
            Input::Config {
                server: home,
                config: Box::new(settings),
                time,
            },
            Input::UpdateEnded(time),
            Input::Sidebar(SidebarChange::ToggleShelf(Shelf::Settled)),
            Input::Sidebar(SidebarChange::ToggleShelf(Shelf::Settled)),
        ] {
            let opens = matches!(input, Input::Sidebar(_));
            cards.list.window.take(input);
            let again = cards.others();
            // Those of a shelf that opens were not drawn before.
            let drawn = |name: &String| cards.list.is_settled(name);
            assert!(again.iter().all(|name| opens && drawn(name)), "{again:?}");
        }
        // The minute passes, by which a card says another time.
        cards.list.window.now += Duration::from_secs(60);
        assert_eq!(cards.others(), NONE);
    }
}

#[test]
fn what_comes_from_elsewhere_is_seen_on_the_cards_it_is_about() {
    for count in SIZES {
        let mut cards = Cards::new(count);
        cards.become_others(&["t0000", "t0001"], Input::Select(Some(id("t0001"))));
        let pick = |thread: &str| {
            Input::Sidebar(SidebarChange::Clicked {
                thread: id(thread),
                click: Click::Pick,
                time: BEGAN.parse().unwrap(),
            })
        };
        // The open one is picked with it, and shows as selected all the while.
        cards.become_others(&["t0000"], pick("t0000"));
        cards.become_others(&["t0002"], pick("t0002"));
        cards.become_others(
            &["t0000", "t0002"],
            Input::Sidebar(SidebarChange::ClearPicked),
        );

        weigh(&mut cards.list.window, Some("t0002"));
        assert_eq!(cards.others(), ["t0002"]);
        weigh(&mut cards.list.window, None);
        assert_eq!(cards.others(), ["t0002"]);

        // Ids repeat across servers, and not all alerts are of a thread.
        let alert = |server, thread: &str| ServerThread::new(key(server), id(thread)).key();
        let mut unseen = Badge::default();
        unseen.notified(&alert(HOME, "t0001"));
        unseen.notified("elsewhere");
        cards.become_others(&["t0001"], Input::Unseen(unseen.clone()));
        unseen.notified(&alert(AWAY, "t0001"));
        cards.become_others(&["away t0001"], Input::Unseen(unseen));
        cards.become_others(&["away t0001", "t0001"], Input::Unseen(Badge::default()));

        // Another branch in the folder that two of them have.
        for thread in ["t0000", "t0002"] {
            let moved = cards.list.changed(thread, |row| {
                row.worktree_path = Some("/worktrees/two".into());
            });
            cards.list.window.take(moved);
        }
        cards.others();
        let show = GitChange::BranchesShow {
            of: Threads::All,
            reread: Reread::Always,
        };
        let asked = cards.list.window.take(Input::Git(show)).requests;
        for request in asked {
            let Request::Git {
                request:
                    GitRequest::ReadStatus {
                        request,
                        folder,
                        branch_alone,
                    },
                ..
            } = request
            else {
                continue;
            };
            let there = folder == "/worktrees/two";
            let status = there.then(|| VcsStatus {
                is_repo: true,
                ref_name: Some("topic".into()),
                ..VcsStatus::default()
            });
            let read = GitChange::StatusRead {
                request,
                folder,
                branch_alone,
                status,
            };
            cards.list.window.take(Input::Git(read));
            let again = cards.others();
            if there {
                assert_eq!(again, ["t0000", "t0002"]);
            }
        }
    }
}

#[test]
fn the_name_of_a_server_is_seen_on_its_cards_alone() {
    let mut cards = Cards::new(10);
    let mut named = config();
    named["environment"] = json!({
        "environmentId": "home", "label": "Studio",
        "platform": { "os": "darwin", "arch": "arm64" }, "serverVersion": "1"
    });
    let home = cards.list.home;
    cards.list.window.config(home, named);
    let again = cards.others();
    assert!(!again.is_empty() && again.iter().all(|name| !name.starts_with("away")));
}
