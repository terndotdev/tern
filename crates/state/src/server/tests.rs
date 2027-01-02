use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Value, json};
use tern_connections::servers::{ServerKey, ServerProject};
use tern_core::Instant;
use tern_l10n::Locale;
use tern_protocol::command::Command as ThreadCommand;
use tern_protocol::ids::{CommandId, ProjectId};
use tern_protocol::server::{FavoriteChange, ServerConfig};
use tern_protocol::shell::ShellStreamItem;
use tern_scheduled::workflows::WorkflowEvent;

use super::super::{
    AccountPrefs, Effect, Failure, Input, Launch, Layer, LimitsChange, ListingKind, Out,
    PageChange, Request, State, Tell, WorkflowsChange,
};
use super::{Link, ProjectMoved, Server, ServerId};

mod accounts;
mod actions;
mod answers;
mod attachments;
mod beside;
mod browsers;
mod claude_setup;
mod controls;
mod conversation;
mod devices;
mod docker;
mod draft;
mod drafts;
mod file_saves;
mod files;
mod git;
mod limits;
mod models;
mod news;
mod open_files;
mod openings;
mod pages;
mod panels;
mod providers;
mod seen;
mod selection;
mod sending;
mod settings;
mod settings_page;
mod side_chats;
mod sidebar;
mod sign_in_here;
mod stashes;
mod subagents;
mod switching;
mod talk;
mod terminals;
mod tools;
mod watches;
mod workflows;

const HOME: &str = "ws://127.0.0.1:3773";
const AWAY: &str = "wss://away.invalid";
/// The computer's time as a window opens.
const BEGAN: &str = "2026-12-01T12:00:00Z";
/// Where the servers start threads without a project.
const SCRATCH: &str = "/scratch";

fn key(origin: &str) -> ServerKey {
    ServerKey(origin.into())
}

/// The state of a window, which has the inputs come one after the other.
struct Window {
    state: State,
    began: Instant,
    now: Instant,
}

impl Window {
    fn new() -> Self {
        Self::launched(Launch::plain())
    }

    fn launched(launch: Launch) -> Self {
        let now = Instant::now();
        Self {
            state: State::new(launch, now),
            began: now,
            now,
        }
    }

    fn take(&mut self, input: Input) -> Out {
        self.state.apply(input, self.now)
    }

    /// The computer's time now.
    fn time(&self) -> Timestamp {
        BEGAN.parse::<Timestamp>().unwrap() + (self.now - self.began)
    }

    fn update_ended(&mut self) -> Out {
        let time = self.time();
        self.take(Input::UpdateEnded(time))
    }

    fn follow(&mut self, origin: &str, token: &str) -> ServerId {
        let id = ServerId::fresh();
        self.take(Input::ServerFollowed {
            key: key(origin),
            id,
            token: token.into(),
        });
        id
    }

    fn link(&mut self, server: ServerId, link: Link) -> bool {
        self.take(Input::Linked { server, link }).changed
    }

    fn shell(&mut self, server: ServerId, item: Value) -> bool {
        self.shell_out(server, item).changed
    }

    fn shell_out(&mut self, server: ServerId, item: Value) -> Out {
        let item = serde_json::from_value(item).unwrap();
        let time = self.time();
        self.take(Input::Shell { server, item, time })
    }

    fn config(&mut self, server: ServerId, config: Value) {
        self.config_out(server, config);
    }

    fn config_out(&mut self, server: ServerId, config: Value) -> Out {
        let config = Box::new(serde_json::from_value(config).unwrap());
        let time = self.time();
        self.take(Input::Config {
            server,
            config,
            time,
        })
    }

    fn server(&self, origin: &str) -> &Server {
        self.state.servers().get(&key(origin)).unwrap()
    }
}

/// The server took this command, as the change of its rows with this number, or refused it.
fn command_answered(server: ServerId, command: CommandId, taken: Option<u64>) -> Input {
    Input::CommandAnswered {
        server,
        command,
        taken,
        time: BEGAN.parse().unwrap(),
    }
}

/// The user opens a page over the thread, which leads to nothing else.
fn another_page() -> Input {
    let pulls = Layer::Listing(ListingKind::Pulls);
    Input::Pages(PageChange::Open(pulls))
}

/// Goes to a new thread in `project`, for which nothing is chosen.
fn new_thread(project: &str) -> Input {
    Input::Draft {
        project: ProjectId(project.into()),
        carries: false,
    }
}

/// What the servers have to tell by `out`, each as the state gives it.
fn tells(out: Out) -> Vec<Tell> {
    let effects = out.effects.into_iter();
    let tells = effects.filter_map(|effect| {
        let Effect::Tell(tell) = effect else {
            return None;
        };
        Some(tell)
    });
    tells.collect()
}

/// The visit of the thread on screen that a server hears of by `out`: whether the user just
/// opened it, and by which query.
fn visit(out: &Out) -> Option<(bool, Option<String>)> {
    let mut visits = out.requests.iter().filter_map(|request| {
        let Request::Dispatch { command, .. } = request else {
            return None;
        };
        let ThreadCommand::ThreadVisit {
            opened,
            search_query,
            ..
        } = &**command
        else {
            return None;
        };
        Some((*opened, search_query.clone()))
    });
    let visit = visits.next();
    assert_eq!(visits.next(), None, "it hears once");
    visit
}

/// The rows of a server with its No project, as the server calls it, and a thread
/// as `status` has it.
fn rows(status: &str) -> Value {
    json!({ "kind": "snapshot", "snapshot": {
        "schemaVersion": 1, "snapshotSequence": 1,
        "projects": [{
            "id": "project", "title": "No project", "workspaceRoot": SCRATCH,
            "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
        }],
        "threads": [{
            "id": "a", "projectId": "project", "title": "a",
            "modelSelection": { "instanceId": "codex", "model": "fake-model" },
            "runtimeMode": "full-access", "interactionMode": "default",
            "lineage": { "relationshipToParent": null }, "status": status,
            "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
        }]
    } })
}

/// The project `id`, which is in `folder` now.
fn project(sequence: u64, id: &str, folder: &str) -> Value {
    json!({ "kind": "project.updated", "sequence": sequence, "project": {
        "id": id, "title": id, "workspaceRoot": folder,
        "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
    } })
}

fn config() -> Value {
    json!({ "scratchWorkspaceRoot": SCRATCH, "providers": [{
        "instanceId": "codex", "driver": "codex", "enabled": true, "installed": true,
        "status": "ready", "models": [],
        "usageLimits": { "checkedAt": "2026-12-01T12:00:00Z", "windows": [{
            "id": "session",
            "kind": "session", "label": "Session", "usedPercent": 90.0,
            "resetsAt": "2026-12-01T13:00:00Z", "windowDurationMins": 300
        }] }
    }] })
}

/// Has the server `id` say all of itself.
fn say_all(window: &mut Window, id: ServerId) {
    assert!(window.link(id, Link::Connected));
    assert!(window.shell(id, rows("running")));
    window.config(id, config());
}

#[test]
fn a_server_followed_again_at_its_address_has_nothing_of_the_one_before() {
    for dropped in [false, true] {
        let mut window = Window::new();
        let before = window.follow(HOME, "old");
        let away = window.follow(AWAY, "away");
        say_all(&mut window, before);
        let revision = window.server(HOME).settings_revision();
        if dropped {
            window.take(Input::ServerDropped(key(HOME)));
            assert_eq!(window.state.open().connected, [away]);
        }
        let after = window.follow(HOME, "new");
        assert_ne!(before, after);

        let is_new = |window: &Window| {
            let server = window.server(HOME);
            assert_eq!((server.id(), server.token()), (after, "new"));
            assert_eq!(server.link(), &Link::Connecting);
            assert!(server.shell().threads.is_empty() && !server.shell().synchronized);
            assert!(server.config().is_none());
            assert_ne!(server.settings_revision(), revision);
            // The connection before ends, as nothing names it.
            let connected = window.state.open().connected;
            assert!(connected.contains(&after) && !connected.contains(&before));
        };
        is_new(&window);

        // What the connection before still sent is not the new one's.
        assert_eq!(window.state.key_of(before), None);
        assert!(!window.link(before, Link::Connected));
        assert!(!window.shell(before, rows("running")));
        window.config(before, config());
        is_new(&window);
    }
}

#[test]
fn the_rows_and_the_config_stay_while_the_connection_is_down() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    say_all(&mut window, home);
    assert!(!window.link(home, Link::Connected), "it was already");
    let gone = Link::Disconnected("The network went.".into());
    assert!(window.link(home, gone.clone()));
    // Trying again changes nothing of whether it can be reached.
    assert!(!window.link(home, Link::Connecting));
    assert!(!window.link(home, gone.clone()));
    let server = window.server(HOME);
    assert_eq!((server.id(), server.link()), (home, &gone));
    assert_eq!(server.shell().threads.len(), 1);
    assert!(server.config().is_some());
}

#[test]
fn settings_that_come_again_make_an_open_question_void_also_when_they_are_equal() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    let mut before = window.server(HOME).settings_revision();
    let settings = || {
        let config: ServerConfig = serde_json::from_value(config()).unwrap();
        Box::new(config.settings)
    };
    for _ in 0..2 {
        window.config(home, config());
        let after = window.server(HOME).settings_revision();
        assert_ne!(before, after);
        window.take(Input::Settings {
            server: home,
            settings: settings(),
        });
        assert_ne!(after, window.server(HOME).settings_revision());
        before = window.server(HOME).settings_revision();
    }
    // News of the providers and the rows say nothing of them.
    let time = window.time();
    window.take(Input::Providers {
        server: home,
        providers: Vec::new(),
        time,
    });
    window.shell(home, rows("idle"));
    assert_eq!(before, window.server(HOME).settings_revision());
}

#[test]
fn the_no_project_has_the_windows_name_whichever_comes_first() {
    let title = |window: &Window| window.server(HOME).shell().projects[0].title.clone();
    for config_first in [true, false] {
        let mut window = Window::new();
        window.take(Input::Language(Locale::Korean));
        let home = window.follow(HOME, "token");
        if config_first {
            window.config(home, config());
            window.shell(home, rows("idle"));
        } else {
            window.shell(home, rows("idle"));
            assert_eq!(title(&window), "No project", "nothing says that it is one");
            window.config(home, config());
        }
        let korean = title(&window);
        assert_ne!(korean, "No project");
        let server = window.server(HOME);
        assert!(server.offers_no_project());
        assert!(server.is_no_project(&server.shell().projects[0]));
        window.take(Input::Language(Locale::English));
        assert_eq!(title(&window), "No project");
        window.take(Input::Language(Locale::Korean));
        assert_eq!(title(&window), korean);
    }
}

#[test]
fn a_thread_at_work_on_any_server_has_the_clock_go_by_the_second() {
    let mut window = Window::new();
    window.follow(HOME, "token");
    let away = window.follow(AWAY, "away");
    let (second, half_minute) = (Duration::from_secs(1), Duration::from_secs(30));
    let wakes = |window: &Window| window.state.wakes().earliest() - window.now;
    assert_eq!(wakes(&window), half_minute);
    window.shell(away, rows("running"));
    assert_eq!(wakes(&window), second);
    window.shell(away, rows("idle"));
    assert_eq!(wakes(&window), half_minute);
    window.shell(away, rows("running"));
    window.take(Input::ServerDropped(key(AWAY)));
    assert_eq!(wakes(&window), half_minute);
}

#[test]
fn a_star_shows_at_once_and_gives_way_to_the_servers_settings() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    let starred = |window: &Window| {
        let config = window.server(HOME).config().unwrap();
        config
            .settings
            .favorites
            .as_deref()
            .unwrap_or_default()
            .len()
    };
    let star = |favorite| {
        Input::Starred(FavoriteChange {
            provider: "codex".into(),
            model: "fake-model".into(),
            favorite,
        })
    };
    // Without a config there is nothing to star.
    window.take(star(true));
    window.config(home, config());
    assert_eq!(starred(&window), 0);
    window.take(star(true));
    assert_eq!(starred(&window), 1);
    window.take(star(false));
    assert_eq!(starred(&window), 0);
    window.take(star(true));
    window.config(home, config());
    assert_eq!(starred(&window), 0);
}

#[test]
fn a_usage_window_shows_as_reset_only_once_its_time_has_passed() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    let used = |window: &Window| {
        let config = window.server(HOME).config().unwrap();
        config.providers[0].usage_limits.as_ref().unwrap().windows[0].used_percent
    };
    // It is to reset an hour after the window opened.
    for (seconds, left) in [(3599, 90.0), (3600, 0.0)] {
        window.now = window.began + Duration::from_secs(seconds);
        window.config(home, config());
        assert_eq!(used(&window), left, "{seconds}");
    }
}

#[test]
fn only_what_can_change_a_project_is_of_projects() {
    let item = |item: Value| serde_json::from_value::<ShellStreamItem>(item).unwrap();
    assert!(super::is_of_projects(&item(rows("idle"))));
    assert!(super::is_of_projects(&item(
        json!({ "kind": "project.removed", "sequence": 2, "projectId": "project" })
    )));
    assert!(!super::is_of_projects(&item(
        json!({ "kind": "synchronized" })
    )));
}

#[test]
fn a_project_moved_only_when_it_is_there_before_and_after_in_another_folder() {
    let mut window = Window::new();
    let id = window.follow(HOME, "token");
    let mut moved = |item: Value| window.shell_out(id, item).moved;
    let to = |old: &str, new: &str| ProjectMoved {
        project: ProjectId("project".into()),
        old: old.into(),
        new: new.into(),
    };

    assert_eq!(moved(rows("idle")), [], "its first rows");
    assert_eq!(moved(project(2, "other", "/other")), [], "a new project");
    assert_eq!(moved(project(3, "project", SCRATCH)), [], "the same folder");
    assert_eq!(moved(project(4, "project", "/new")), [to(SCRATCH, "/new")]);
    // All rows come again after the connection was down, when it may have moved.
    assert_eq!(moved(rows("idle")), [to("/new", SCRATCH)]);
    let removed = json!({ "kind": "project.removed", "sequence": 5, "projectId": "project" });
    assert_eq!(moved(removed), [], "a project that is gone");
}

#[test]
fn a_missing_folder_is_said_until_its_own_project_has_another() {
    let of = |origin: &str, id: &str| ServerProject::new(key(origin), ProjectId(id.into()));
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    let away = window.follow(AWAY, "away");
    for server in [home, away] {
        window.shell(server, rows("idle"));
        window.shell(server, project(2, "other", "/other"));
    }
    window.take(Input::Failed(Failure {
        without_folder: Some(of(HOME, "project")),
        ..Failure::from("")
    }));
    let said = |window: &Window| window.state.failure().is_some();

    window.shell(home, project(3, "project", SCRATCH));
    window.shell(home, project(4, "other", "/new"));
    window.shell(away, project(3, "project", "/new"));
    assert!(said(&window));
    window.shell(home, project(5, "project", "/new"));
    assert!(!said(&window));

    // What says nothing of a folder stays when one changes.
    window.take(Input::Failed("other".into()));
    window.shell(home, project(6, "project", "/newer"));
    assert!(said(&window));
}

#[test]
fn the_window_wakes_once_as_a_thread_begins_to_work_and_then_each_second() {
    let second = Duration::from_secs(1);
    let mut window = Window::new();
    let id = window.follow(HOME, "one");
    window.link(id, Link::Connected);
    window.shell(id, rows("idle"));
    window.now += second * 7 + second / 2;
    window.shell(id, rows("running"));
    // The end of a second that nothing counted, for which it wakes at once.
    assert!(window.state.wakes().earliest() <= window.now);
    window.take(Input::Woke(Timestamp::UNIX_EPOCH));
    for seconds in 8..11 {
        let end = window.began + second * seconds;
        assert_eq!(window.state.wakes().earliest(), end);
        window.now = end;
        window.take(Input::Woke(Timestamp::UNIX_EPOCH));
    }
}

#[test]
fn thread_menu_offers_turn_into_project_only_for_a_no_project_thread_on_a_capable_server() {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    let snapshot = |status: &str, worktree: Option<&str>, project_root: &str| {
        json!({ "kind": "snapshot", "snapshot": {
            "schemaVersion": 1, "snapshotSequence": 1,
            "projects": [{
                "id": "project", "title": "No project", "workspaceRoot": project_root,
                "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
            }],
            "threads": [{
                "id": "a", "projectId": "project", "title": "a",
                "modelSelection": { "instanceId": "codex", "model": "fake-model" },
                "runtimeMode": "full-access", "interactionMode": "default",
                "lineage": { "relationshipToParent": null }, "status": status,
                "worktreePath": worktree,
                "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
            }]
        } })
    };
    let menu = |window: &Window| {
        window
            .state
            .thread_menu(
                &key(HOME),
                &tern_protocol::ids::ThreadId("a".into()),
                Timestamp::UNIX_EPOCH,
            )
            .unwrap()
            .turn_into_project
    };
    // Older server without `threadProjectFromScratch`: never offered.
    window.config(home, config());
    window.shell(home, snapshot("completed", Some("/harbor/t1"), SCRATCH));
    assert_eq!(menu(&window), None);

    // Capable server: offered and on when idle, off while running, absent for a regular project.
    let mut capable = config();
    capable["environment"] = json!({
        "environmentId": "env-1",
        "label": "Home",
        "capabilities": { "threadProjectFromScratch": true },
    });
    window.config(home, capable);
    assert_eq!(menu(&window), Some(true));

    window.shell(home, snapshot("running", Some("/harbor/t1"), SCRATCH));
    assert_eq!(menu(&window), Some(false));

    window.shell(home, snapshot("completed", Some("/work/app"), "/work/app"));
    assert_eq!(menu(&window), None);
}
