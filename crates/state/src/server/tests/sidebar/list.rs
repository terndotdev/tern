//! How often the lists are worked out again, and that each is what it would be from nothing.

use std::collections::BTreeSet;

use tern_connections::no_node::NoNode;
use tern_core::Unique;
use tern_protocol::shell::{
    PendingRuntimeRequestSummary, SettledOverride, ShellThreadStatus, ThreadLocation,
};
use tern_sidebar::hover_card::Branch;
use tern_sidebar::order::Arrangement;
use tern_sidebar::row_layout::{Item, Line};
use tern_sidebar::rows::{FoundRow, List, Row, ServerList};
use tern_sidebar::search;
use tern_sidebar::settings::{Grouping, ProjectSort, ThreadSort};
use tern_sidebar::spot::{Around, Spots};

use super::cards::{card_from_nothing, cards_of, weigh};
use super::*;

/// What a server sends of a thread, as the change of its rows with this number.
pub(super) fn updated(
    server: ServerId,
    sequence: u64,
    thread: ThreadShell,
    time: Timestamp,
) -> Input {
    Input::Shell {
        server,
        item: ShellStreamItem::ThreadUpdated {
            sequence,
            location: ThreadLocation::Active,
            thread: Box::new(thread),
        },
        time,
    }
}

/// A server with `count` threads, of which one works, one is pinned, two are snoozed and a
/// half are settled. They are all in one project.
fn many(count: usize) -> Value {
    let threads: Vec<(String, Value)> = (0..count)
        .map(|nth| {
            let change = match nth {
                1 => json!({ "status": "running" }),
                2 => json!({ "pinnedAt": BEGAN }),
                3 => json!({ "snoozedUntil": "2026-12-01T12:10:00Z" }),
                4 => json!({ "snoozedUntil": "2026-12-01T12:20:00Z" }),
                5 => json!({ "snoozedUntil": "9999-12-31T23:59:59.999Z" }),
                _ if nth >= count / 2 + 3 => json!({ "settledOverride": "settled" }),
                _ => json!({}),
            };
            (format!("t{nth:04}"), change)
        })
        .collect();
    let threads: Vec<(&str, Value)> = threads
        .iter()
        .map(|(id, change)| (id.as_str(), change.clone()))
        .collect();
    listed(&threads)
}

/// A window with a list, and as of when the order of each server's was worked out.
pub(super) struct Counted {
    pub(super) window: Window,
    pub(super) home: ServerId,
    pub(super) away: ServerId,
    orders: Vec<Unique>,
    sequence: u64,
    count: usize,
}

impl Counted {
    pub(super) fn new(count: usize) -> Self {
        let mut window = Window::new();
        let home = window.follow(HOME, "token");
        let away = window.follow(AWAY, "token");
        for server in [home, away] {
            window.link(server, Link::Connected);
            window.config(server, config());
            window.shell(server, many(count));
            window.shell(server, json!({ "kind": "synchronized" }));
        }
        window.take(Input::Select(Some(id("t0000"))));
        let mut counted = Self {
            window,
            home,
            away,
            orders: Vec::new(),
            sequence: 1,
            count,
        };
        counted.orders = counted.orders_now();
        counted
    }

    fn orders_now(&mut self) -> Vec<Unique> {
        let time = self.window.time();
        let list = self.window.state.sidebar(time);
        list.servers
            .iter()
            .map(|list| list.rows.revision())
            .collect()
    }

    /// Which servers' lists were sorted again since the last time.
    fn sorted(&mut self) -> Vec<&'static str> {
        let now = self.orders_now();
        assert_eq!(now, self.orders_now(), "drawing again sorts nothing");
        let before = std::mem::replace(&mut self.orders, now.clone());
        let names = ["home", "away"].into_iter().zip(before.iter().zip(&now));
        names
            .filter(|(_, (before, now))| before != now)
            .map(|(name, _)| name)
            .collect()
    }

    #[track_caller]
    fn sorts(&mut self, expected: &[&str], input: Input) {
        self.window.take(input);
        assert_eq!(self.sorted(), expected);
    }

    /// Changes the row of `thread` of the server on screen.
    #[track_caller]
    pub(super) fn changes(
        &mut self,
        expected: &[&str],
        thread: &str,
        change: impl FnOnce(&mut ThreadShell),
    ) {
        let input = self.changed(thread, change);
        self.sorts(expected, input);
    }

    /// What the server on screen sends of `thread` after this `change`.
    pub(super) fn changed(&mut self, thread: &str, change: impl FnOnce(&mut ThreadShell)) -> Input {
        let mut row = row(&self.window, HOME, thread);
        change(&mut row);
        self.sequence += 1;
        updated(self.home, self.sequence, row, self.window.time())
    }

    /// Whether the thread of this number is one of the settled half.
    pub(super) fn is_settled(&self, thread: &str) -> bool {
        let number = thread.rsplit('t').next().unwrap();
        number.parse::<usize>().unwrap() >= self.count / 2 + 3
    }
}

pub(super) const SIZES: [usize; 2] = [10, 1000];
const NONE: &[&str] = &[];

#[test]
fn what_places_no_thread_sorts_nothing() {
    for count in SIZES {
        let mut list = Counted::new(count);
        let (home, time) = (list.home, list.window.time());
        let settings = serde_json::from_value::<ServerConfig>(config()).unwrap();
        let providers = settings.providers.clone();
        for input in [
            another_page(),
            Input::Activated(false),
            Input::ThreadPanel { open: true },
            Input::Select(Some(id("t0001"))),
            Input::Failed("It went wrong.".into()),
            Input::Language(Locale::English),
            Input::Settings {
                server: home,
                settings: Box::new(settings.settings),
            },
            Input::Providers {
                server: home,
                providers,
                time,
            },
            Input::Config {
                server: home,
                config: Box::new(serde_json::from_value(config()).unwrap()),
                time,
            },
            Input::Shell {
                server: home,
                item: ShellStreamItem::Synchronized,
                time,
            },
            Input::UpdateEnded(time),
        ] {
            list.sorts(NONE, input);
        }
        // A change that came late, and one that says the same again.
        let same = row(&list.window, HOME, "t0000");
        list.sorts(NONE, updated(home, 1, same.clone(), time));
        list.changes(NONE, "t0000", |_| {});

        // What its card says, but for how tall it is.
        list.changes(NONE, "t0000", |row| row.title = "Another".into());
        list.changes(NONE, "t0000", |row| {
            row.updated_at = "2026-12-01T12:30:00Z".into()
        });
        list.changes(NONE, "t0000", |row| {
            row.last_visited_at = Some(Some(BEGAN.into()));
        });
        list.changes(NONE, "t0001", |row| row.status = ShellThreadStatus::Waiting);
    }
}

#[test]
fn a_thread_that_moves_has_its_server_sorted_alone_and_once() {
    for count in SIZES {
        let mut list = Counted::new(count);
        let wrote = |row: &mut ThreadShell| {
            row.latest_user_authored_message_at = Some("2026-12-01T12:30:00Z".into());
        };
        list.changes(&["home"], "t0000", wrote);
        list.changes(NONE, "t0000", wrote);
        list.changes(&["home"], "t0000", |row| {
            row.status = ShellThreadStatus::Running
        });
        list.changes(&["home"], "t0000", |row| {
            row.settled_override = Some(SettledOverride::Settled);
        });
        // The branch that another server recorded takes a line of a card there.
        let mut row = row(&list.window, AWAY, "t0000");
        row.branch = Some("topic".into());
        let (away, time) = (list.away, list.window.time());
        list.sorts(&["away"], updated(away, 2, row.clone(), time));
        row.branch = Some("another".into());
        list.sorts(NONE, updated(away, 3, row, time));
        // How the user arranges the lists is for all of them.
        let shelf = Input::Sidebar(SidebarChange::ToggleShelf(Shelf::Settled));
        list.sorts(&["home", "away"], shelf);
        let search = |query: &str| Input::Sidebar(SidebarChange::Search(query.into()));
        list.sorts(&["home", "away"], search("t000"));
        list.sorts(NONE, search("T000"));
    }
}

#[test]
fn a_snooze_ends_as_the_minute_passes_or_with_the_next_news_and_sorts_once() {
    for count in SIZES {
        let mut list = Counted::new(count);
        let pass = |list: &mut Counted, seconds| list.window.now += Duration::from_secs(seconds);
        // Each minute passes with nothing that is over, also as the window draws each second.
        for _ in 0..9 {
            pass(&mut list, 60);
            assert_eq!(list.sorted(), NONE);
        }
        pass(&mut list, 59);
        assert_eq!(list.sorted(), NONE);
        // It is over at 12:10:00, with the minute, on both servers.
        pass(&mut list, 1);
        assert_eq!(list.sorted(), ["home", "away"]);
        pass(&mut list, 60);
        assert_eq!(list.sorted(), NONE);

        // One that is over within a minute waits for that, or for what a server says.
        let (home, time) = (list.home, list.window.time());
        list.changes(&["home"], "t0006", |row| {
            row.snoozed_until = Some("2026-12-01T12:11:20Z".into());
        });
        assert!(time < "2026-12-01T12:11:20Z".parse().unwrap());
        pass(&mut list, 30);
        assert_eq!(list.sorted(), NONE);
        let same = row(&list.window, HOME, "t0000");
        let time = list.window.time();
        list.sorts(&["home"], updated(home, 1, same, time));

        // Asking for the user ends one at once, and a clock that goes back begins it again.
        list.changes(&["home"], "t0004", |row| {
            row.pending_runtime_request = Some(PendingRuntimeRequestSummary {
                id: tern_protocol::ids::RuntimeRequestId("request".into()),
                kind: "command".into(),
                created_at: BEGAN.into(),
            });
        });
        let began = BEGAN.parse().unwrap();
        let before = list.window.state.sidebar(began);
        let after = list.window.state.sidebar(list.window.time());
        for (before, after) in before.servers.iter().zip(&after.servers) {
            assert_ne!(before.rows, after.rows);
        }
    }
}

#[test]
fn a_snooze_begins_again_as_the_clock_goes_back_before_the_list_was_looked_at() {
    let at = |time: &str| format!("2026-12-01T12:11:{time}Z").parse().unwrap();
    let listed = |placed: Option<Timestamp>| {
        let mut list = Counted::new(10);
        list.window.state.sidebar(at("05"));
        let mut row = row(&list.window, HOME, "t0006");
        row.snoozed_until = Some("2026-12-01T12:11:20Z".into());
        list.window.take(updated(list.home, 2, row, at("05")));
        // The page of the workflows reads the projects, which places the thread as well.
        if let Some(time) = placed {
            list.window.state.spots(time);
        }
        let list = list.window.state.sidebar(at("10"));
        list.servers[0].rows.to_vec()
    };
    assert_eq!(listed(Some(at("30"))), listed(None));
}

#[test]
fn the_branches_are_asked_for_once_where_the_sidebar_shows_them() {
    let (mut window, home) = window();
    let asks = |window: &mut Window| -> Vec<String> {
        if !window.state.lags() {
            return Vec::new();
        }
        let requests = window.update_ended().requests.into_iter();
        let folders = requests.filter_map(|request| {
            let Request::Git { request, .. } = request else {
                return None;
            };
            let GitRequest::ReadStatus { folder, .. } = request else {
                return None;
            };
            Some(folder)
        });
        folders.collect()
    };
    let shown = |line| {
        let mut prefs = SidebarPrefs::default();
        prefs.settings.row_layout.move_item(Item::Branch, line);
        SidebarChange::Prefs(prefs)
    };
    window.sidebar(shown(Line::Bottom));
    // That of the thread on screen was asked for as it opened.
    assert_eq!(asks(&mut window), [""; 0]);
    let worktree = |id: &str, path: &str| {
        let mut row = row_of(id);
        row.worktree_path = Some(path.into());
        row
    };
    let time = window.time();
    window.take(updated(home, 2, worktree("b", "/worktrees/b"), time));
    assert_eq!(asks(&mut window), ["/worktrees/b"]);
    window.take(updated(home, 3, worktree("c", "/worktrees/b"), time));
    assert_eq!(asks(&mut window), [""; 0]);

    // Nothing is asked for what does not show. It is once it does.
    window.sidebar(SidebarChange::Hidden(true));
    window.take(updated(home, 4, worktree("c", "/worktrees/c"), time));
    assert_eq!(asks(&mut window), [""; 0]);
    window.sidebar(SidebarChange::Hidden(false));
    assert_eq!(asks(&mut window), ["/worktrees/c"]);
    window.sidebar(shown(Line::Hidden));
    window.take(updated(home, 5, worktree("d", "/worktrees/d"), time));
    assert_eq!(asks(&mut window), [""; 0]);
    window.sidebar(shown(Line::Bottom));
    assert_eq!(asks(&mut window), ["/worktrees/d"]);

    // Another connection knows none of them.
    window.link(home, Link::Disconnected("It went.".into()));
    assert_eq!(asks(&mut window), [""; 0]);
    window.link(home, Link::Connected);
    let mut asked = asks(&mut window);
    asked.sort();
    assert_eq!(
        asked.len(),
        3,
        "as many as are read at once beside that on screen: {asked:?}"
    );
}

pub(super) fn row_of(id: &str) -> ThreadShell {
    tern_core::testing::thread(id, "project", id, BEGAN)
}

/// Numbers that are the same each time the test runs.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }

    fn of<T: Clone>(&mut self, sides: &[T]) -> T {
        sides[self.roll(sides.len() as u64) as usize].clone()
    }

    /// A time on that day, of which there are few, so that several have the same.
    fn time(&mut self) -> String {
        format!("2026-12-01T{:02}:00:00.000Z", self.roll(5))
    }
}

/// The lists worked out from nothing by what the state knows.
fn from_nothing(window: &Window) -> List<ServerKey> {
    let state = &window.state;
    let prefs = state.sidebar_prefs();
    let arrangement = Arrangement {
        orders: prefs.settings.orders().cloned(),
        collapsed: prefs.collapsed.clone(),
        shelves: state.shelves(),
        searching: !state.sidebar_query().trim().is_empty(),
        layout: prefs.settings.row_layout.clone(),
    };
    let spots = |key: &ServerKey, server: &Server| {
        let has_branch =
            |thread: &ThreadShell| Branch::of(thread, state.checkout_on(key, thread)).is_some();
        let around = Around {
            origin: key.origin(),
            settings: &prefs.settings,
            query: state.sidebar_query(),
            now: window.time(),
            has_branch: &has_branch,
        };
        Spots::of(server.shell(), &around)
    };
    let servers = || state.servers().iter();
    let several = servers().count() > 1;
    let active = state.servers().active_key().cloned();
    let found = servers().find(|(key, _)| Some(*key) == active.as_ref());
    let found = found.map_or_else(Vec::new, |(key, server)| {
        let answered = state.on_screen.sidebar().answered();
        let spots = spots(key, server);
        let found = search::found(&spots, state.sidebar_query(), answered).into_iter();
        let rows = found.map(|spot| FoundRow {
            id: spot.id.clone(),
            lines: spot.shows.line_count(&arrangement.layout, false),
        });
        rows.collect()
    });
    let lists = servers().map(|(key, server)| {
        let rows = spots(key, server).rows(&arrangement);
        let is_whole = server.is_connected() && server.shell().synchronized;
        ServerList::new(key, several, is_whole, tern_core::Shared::new(rows))
    });
    List {
        active,
        servers: lists.collect(),
        found: tern_core::Shared::new(found),
    }
}

/// Something that happens to the window, which goes by `dice`.
fn happens(window: &mut Window, dice: &mut Dice, sequence: &mut u64) {
    const ORIGINS: [&str; 3] = [HOME, AWAY, "wss://third.invalid"];
    let keys: Vec<ServerKey> = window.state.servers().keys().cloned().collect();
    let of = (!keys.is_empty()).then(|| dice.of(&keys));
    let server = of.as_ref().map(|key| window.server(key.origin()).id());
    let time = window.time();
    let thread = format!("t{}", dice.roll(12));
    let kind = dice.roll(38);
    let (Some(key), Some(server)) = (of, server) else {
        let origin = dice.of(&ORIGINS);
        let id = window.follow(origin, "token");
        window.link(id, Link::Connected);
        return;
    };
    *sequence += 1;
    match kind {
        0 if dice.roll(3) == 0 => {
            let origin = dice.of(&ORIGINS);
            if window.state.servers().is_active(&super::key(origin)) {
                window.take(Input::ServerLeft);
            }
            window.follow(origin, "token");
        }
        1 if dice.roll(5) == 0 => {
            if window.state.servers().is_active(&key) {
                window.take(Input::ServerLeft);
            }
            window.take(Input::ServerDropped(key));
        }
        2 | 3 => {
            window.take(Input::ServerLeft);
            window.take(Input::ServerShown(key));
        }
        4 | 5 => {
            let gone = Link::Disconnected("It went.".into());
            let link = dice.of(&[Link::Connected, Link::Connected, Link::Connecting, gone]);
            window.link(server, link);
        }
        6 => {
            let locale = dice.of(&[Locale::English, Locale::Korean]);
            window.take(Input::Language(locale));
        }
        7 => {
            let mut config = config();
            config["scratchWorkspaceRoot"] = json!(dice.of(&[SCRATCH, "/p0", "/p1"]));
            config["providers"][0]["driver"] = json!(dice.of(&["codex", "claudeAgent"]));
            config["environment"] = json!({
                "environmentId": "one", "label": dice.of(&["", "Studio", "Desk"]),
                "platform": { "os": "darwin", "arch": "arm64" }, "serverVersion": "1"
            });
            window.config(server, config);
        }
        8 => {
            window.shell(server, json!({ "kind": "synchronized" }));
        }
        9 | 18 | 19 => {
            let id = format!("p{}", dice.roll(3));
            let folder = dice.of(&["/p0", "/p1", "/p2", SCRATCH]);
            let mut project = project(*sequence, &id, folder);
            project["project"]["title"] = json!(dice.of(&["Tern", "No project", "Prism"]));
            project["project"]["updatedAt"] = json!(dice.time());
            if dice.roll(2) == 0 {
                project["project"]["repositoryIdentity"] =
                    json!({ "canonicalKey": dice.of(&["r0", "r1"]), "rootPath": folder });
            }
            window.shell(server, project);
        }
        10 => {
            let removed = json!({
                "kind": "thread.removed", "sequence": sequence,
                "location": "active", "threadId": thread
            });
            window.shell(server, removed);
        }
        11 => {
            let mut settings = window.state.sidebar_prefs().settings.clone();
            settings.thread_sort = dice.of(&ThreadSort::ALL);
            settings.project_sort = dice.of(&ProjectSort::ALL);
            settings.grouping = dice.of(&Grouping::ALL);
            settings.working_shelf = dice.roll(2) == 0;
            let line = dice.of(&[Line::Hidden, Line::Bottom, Line::Middle]);
            settings.row_layout.move_item(Item::Branch, line);
            // It is alone on its line then, which goes without one.
            let line = dice.of(&[Line::Hidden, Line::Bottom]);
            settings.row_layout.move_item(Item::Environment, line);
            let folded = ["folder:/p0", "folder:/p1", "repository:r0"].map(str::to_owned);
            let collapsed: BTreeSet<String> =
                folded.into_iter().filter(|_| dice.roll(3) == 0).collect();
            let listing = window.state.sidebar_listing(time);
            let threads: Vec<_> = listing.threads().cloned().collect();
            if let [first, .., last] = &threads[..] {
                let group = dice.of(&["folder:/p0", "folder:/p1", "repository:r0"]);
                let active = window.state.servers().active_key().cloned();
                let origin = active.as_ref().map_or("", ServerKey::origin);
                settings.move_thread(origin, &listing, group, last, first, false);
            }
            window.sidebar(SidebarChange::Prefs(SidebarPrefs {
                settings,
                collapsed,
            }));
        }
        12 => {
            let shelf = dice.of(&[Shelf::Snoozed, Shelf::Settled]);
            window.sidebar(SidebarChange::ToggleShelf(shelf));
        }
        13 => {
            let query = dice.of(&["", "", "nap", "one", " ", "needle"]).to_owned();
            window.sidebar(match dice.roll(3) {
                0 => SidebarChange::Composing(query),
                _ => SidebarChange::Search(query),
            });
        }
        14 => {
            let matches = (0..4).map(|nth| ThreadSearchMatch {
                thread_id: id(&format!("t{}", nth * 3)),
                project_id: ProjectId("p0".into()),
                snippet: "a needle".into(),
                message_id: None,
            });
            window.sidebar(SidebarChange::Found {
                server,
                query: dice.of(&["nap", "one", "needle"]).to_owned(),
                matches: matches.collect(),
            });
        }
        28 | 29 => {
            window.take(Input::Select((dice.roll(4) > 0).then(|| id(&thread))));
        }
        30 | 31 => {
            let click = dice.of(&[Click::Open, Click::Pick, Click::Pick, Click::PickTo]);
            window.click(&thread, click);
        }
        // A server that is connected again says all it has.
        36 => {
            let threads: Vec<_> = (0..8).map(|nth| format!("t{nth}")).collect();
            let threads = threads.iter().map(|id| {
                let change = json!({ "title": dice.of(&["nap one", "two", "nap"]) });
                (id.as_str(), change)
            });
            let threads: Vec<_> = threads.collect();
            window.shell(server, listed(&threads));
        }
        32 => {
            window.sidebar(SidebarChange::ClearPicked);
        }
        33 | 34 => {
            window.update_ended();
            weigh(window, (dice.roll(3) > 0).then_some(thread.as_str()));
        }
        35 => {
            let lock = (dice.roll(3) == 0).then_some(NoNode::NotFound);
            window.take(Input::Locked(lock));
        }
        15 => window.now += Duration::from_secs(60 * dice.roll(40)),
        // The branches that wait are read.
        16 | 17 => {
            let mut asked = window.update_ended().requests;
            while let Some(request) = asked.pop() {
                let Request::Git { request, .. } = request else {
                    continue;
                };
                let GitRequest::ReadStatus {
                    request,
                    folder,
                    branch_alone,
                } = request
                else {
                    continue;
                };
                let status = (dice.roll(4) > 0).then(|| VcsStatus {
                    is_repo: dice.roll(4) > 0,
                    ref_name: (dice.roll(4) > 0).then(|| dice.of(&["main", "topic"]).into()),
                    ..VcsStatus::default()
                });
                let read = GitChange::StatusRead {
                    request,
                    folder,
                    branch_alone,
                    status,
                };
                // One that waited may go now.
                asked.extend(window.take(Input::Git(read)).requests);
            }
        }
        _ => {
            let mut row = row_of(&thread);
            row.project_id = ProjectId(format!("p{}", dice.roll(4)));
            row.title = dice.of(&["nap one", "two", "nap"]).into();
            row.created_at = dice.time();
            row.updated_at = dice.time();
            row.latest_user_authored_message_at = (dice.roll(2) == 0).then(|| dice.time());
            row.status = dice.of(&[
                ShellThreadStatus::Idle,
                ShellThreadStatus::Running,
                ShellThreadStatus::Waiting,
            ]);
            row.pinned_at = (dice.roll(5) == 0).then(|| dice.time());
            row.settled_override = (dice.roll(5) == 0).then_some(SettledOverride::Settled);
            row.settled_at = (dice.roll(2) == 0).then(|| dice.time());
            row.snoozed_until = (dice.roll(4) == 0).then(|| {
                let (hour, minute) = (12 + dice.roll(8), dice.roll(60));
                format!("2026-12-01T{hour:02}:{minute:02}:30.000Z")
            });
            row.branch = (dice.roll(3) == 0).then(|| dice.of(&["main", "topic"]).into());
            row.worktree_path = (dice.roll(3) == 0).then(|| format!("/w{}", dice.roll(5)));
            row.lineage.side_chat = (dice.roll(8) == 0).then_some(true);
            window.take(updated(server, *sequence, row, time));
        }
    }
}

#[test]
fn the_list_and_its_cards_are_what_they_would_be_from_nothing_whatever_happened() {
    let mut kinds = BTreeSet::new();
    let mut told = BTreeSet::new();
    for seed in 1..=40 {
        let mut dice = Dice(0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(seed));
        let mut window = Window::new();
        let mut sequence = 1;
        for step in 0..250 {
            // Several come before the window draws, as in a batch.
            for _ in 0..=dice.roll(4) {
                happens(&mut window, &mut dice, &mut sequence);
            }
            // A snooze that is over waits for the minute, so the clock goes by whole ones.
            let time = window.time();
            let list = window.state.sidebar(time);
            let rows: Vec<Row<ServerKey>> = list.rows();
            let expected = from_nothing(&window).rows();
            assert_eq!(rows, expected, "seed {seed}, step {step}");

            for (server, thread, grouped) in cards_of(&list) {
                let card = window.state.sidebar_card(&server, &thread, grouped);
                let card = card.expect("the list has those alone that are there");
                let expected = card_from_nothing(&window, &server, &thread, grouped);
                assert_eq!(card, expected, "seed {seed}, step {step}, {server:?}");
                told.extend([
                    card.selected.then_some("selected"),
                    card.pressure.as_ref().map(|_| "pressure"),
                    card.branch.as_ref().map(|_| "branch"),
                    card.no_project.then_some("no project"),
                    (card.machine == "Studio").then_some("machine"),
                    (card.driver.as_deref() == Some("claudeAgent")).then_some("driver"),
                ]);
            }
            kinds.extend(rows.iter().map(|row| match row {
                Row::Server(_) => "server",
                Row::ServerNote(_) => "note",
                Row::Entry { lines: 0, .. } => "header",
                Row::Entry { lines: 1, .. } => "card of one line",
                Row::Entry { .. } => "card",
                Row::FoundHeading => "found heading",
                Row::Found { .. } => "found",
            }));
        }
    }
    assert!(kinds.len() >= 6, "it saw too little: {kinds:?}");
    assert_eq!(told.len(), 7, "some with each, and without: {told:?}");
}
