//! When the window has a server read the providers' limits again, and when the
//! question whether to allow that is over.

use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::{Context, Entity, SharedString, TestAppContext, VisualTestContext, Window};
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus, Event, Recorded, RecordedLive};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_protocol::server::{ServerConfig, ServerProvider};
use tern_providers::usage_access::{Source, Subject};
use tern_providers::usage_limits::AUTO_REFRESH_INTERVAL;

use crate::workspace::Workspace;
use crate::workspace::test_support::{self, SERVER, open_window};

/// A second server, which is not on screen.
const OTHER: &str = "wss://other.invalid";
const SECOND: Duration = Duration::from_secs(1);
const HOUR: SignedDuration = SignedDuration::from_hours(1);

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// A provider whose session window resets at `resets_at`.
fn limited(resets_at: Timestamp) -> ServerConfig {
    serde_json::from_value(json!({ "providers": [{
        "instanceId": "codex", "driver": "codex", "enabled": true, "installed": true,
        "status": "ready", "models": [],
        "usageLimits": {
            "checkedAt": "2026-12-01T12:00:00Z",
            "windows": [{
                "id": "primary", "kind": "session", "label": "Session",
                "usedPercent": 40, "resetsAt": resets_at.to_string(),
            }],
        },
    }] }))
    .unwrap()
}

struct Server {
    key: ServerKey,
    recorded: Box<dyn FnMut() -> Vec<Recorded>>,
}

struct Desk<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
}

/// A window on [`SERVER`], which follows [`OTHER`] too.
fn desk(cx: &mut TestAppContext) -> (Desk<'_>, [Server; 2]) {
    let (workspace, cx) = open_window(cx);
    let mut desk = Desk { workspace, cx };
    let servers = [SERVER, OTHER].map(|origin| {
        let key = ServerKey(origin.into());
        let (backend, recorded) = Backend::record_requests();
        desk.update(|this, _, cx| {
            if this.servers().contains(&key) {
                this.answer_by(backend);
            } else {
                this.add_server(&key, backend, Shell::default(), cx);
            }
            assert!(this.servers().is_active(&ServerKey(SERVER.into())));
        });
        let recorded = Box::new(recorded);
        Server { key, recorded }
    });
    (desk, servers)
}

impl Desk<'_> {
    fn update<R>(
        &mut self,
        update: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let done = self
            .cx
            .update(|window, cx| workspace.update(cx, |this, cx| update(this, window, cx)));
        self.cx.run_until_parked();
        done
    }

    fn receive(&mut self, from: &ServerKey, event: Event) {
        self.update(|this, _, cx| this.receive(from, event, cx));
    }

    /// Has the connection to `server` be as `status` says.
    fn link(&mut self, server: &Server, status: ConnectionStatus) {
        self.receive(&server.key, Event::Status(status));
    }

    fn wait(&mut self, wait: Duration) {
        self.cx.executor().advance_clock(wait);
        self.cx.run_until_parked();
    }

    fn end_read(&mut self, server: &Server, result: Result<(), &str>) {
        let result = result.map_err(str::to_owned);
        self.receive(&server.key, Event::LimitsRefreshed(result));
    }

    /// What the sidebar's footer says that failed.
    fn failure(&mut self) -> Option<String> {
        self.workspace.read_with(self.cx, |this, _| {
            let failure = this.state.failure();
            failure.map(|failure| failure.reason.clone())
        })
    }

    /// Whether the thread panel's limits show a read that the user asked for.
    fn shows_read(&mut self) -> bool {
        self.workspace.read_with(self.cx, |this, cx| {
            this.limits_section(cx).unwrap().refreshing
        })
    }
}

impl Server {
    /// How often it was asked to read the limits again since the last time.
    fn reads(&mut self) -> usize {
        let recorded = (self.recorded)().into_iter();
        recorded
            .filter(|recorded| matches!(recorded, Recorded::RefreshLimits))
            .count()
    }
}

#[test]
fn each_connected_server_reads_its_limits_again_on_screen_or_not() {
    run("each_server_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn each_server_in_scratch(cx: &mut TestAppContext) {
    let (mut desk, mut servers) = desk(cx);
    let far = Timestamp::now() + HOUR * 100;
    for server in &servers {
        desk.receive(&server.key, Event::Config(limited(far)));
    }
    desk.wait(AUTO_REFRESH_INTERVAL - SECOND);
    assert_eq!(servers.each_mut().map(Server::reads), [0, 0]);
    desk.wait(SECOND);
    assert_eq!(servers.each_mut().map(Server::reads), [1, 1]);

    // The next one counts from the end of this one, and none starts beside it.
    desk.wait(AUTO_REFRESH_INTERVAL);
    assert_eq!(servers.each_mut().map(Server::reads), [0, 0]);
    let [shown, other] = &mut servers;
    desk.end_read(other, Err("no"));
    assert_eq!(desk.failure(), None, "nobody asked for it");
    desk.wait(AUTO_REFRESH_INTERVAL);
    assert_eq!((shown.reads(), other.reads()), (0, 1));
    desk.end_read(shown, Ok(()));
    desk.end_read(other, Ok(()));

    // A connection that drops takes the next one along, and what comes back goes on
    // from when the last one ended.
    desk.link(other, ConnectionStatus::Disconnected("gone".into()));
    desk.wait(AUTO_REFRESH_INTERVAL);
    assert_eq!((shown.reads(), other.reads()), (1, 0));
    desk.end_read(shown, Ok(()));
    desk.link(other, ConnectionStatus::Connected);
    desk.wait(SECOND);
    assert_eq!(other.reads(), 0, "it has yet to say what it can run");
    desk.receive(&other.key, Event::Config(limited(far)));
    desk.wait(SECOND);
    assert_eq!((shown.reads(), other.reads()), (0, 1));
}

#[test]
fn a_reset_has_the_limits_read_at_once_or_as_soon_as_the_server_is_back() {
    run("reset_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn reset_in_scratch(cx: &mut TestAppContext) {
    let (mut desk, mut servers) = desk(cx);
    let [shown, other] = &mut servers;
    let minute = SECOND * 60;
    let reset = Timestamp::now() + HOUR;
    for server in [&*shown, &*other] {
        desk.receive(&server.key, Event::Config(limited(reset)));
    }
    desk.link(other, ConnectionStatus::Disconnected("gone".into()));
    desk.wait(minute * 59);
    assert_eq!(shown.reads(), 1, "the one of every five minutes");
    desk.end_read(shown, Ok(()));
    // What comes shortly before keeps the time.
    desk.receive(&shown.key, Event::Config(limited(reset)));
    desk.wait(minute + SECOND * 2);
    assert_eq!(shown.reads(), 1, "five minutes are not over yet");

    // The other one goes by the clock while it cannot be asked.
    assert_eq!(other.reads(), 0);
    desk.link(other, ConnectionStatus::Connected);
    assert_eq!(other.reads(), 0);
    desk.receive(&other.key, Event::Config(limited(reset + HOUR)));
    assert_eq!(other.reads(), 1);
}

#[test]
fn a_read_the_user_asks_for_shows_and_says_that_it_failed() {
    run("asked_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn asked_in_scratch(cx: &mut TestAppContext) {
    let (mut desk, mut servers) = desk(cx);
    let [shown, other] = &mut servers;
    for server in [&*shown, &*other] {
        let config = limited(Timestamp::now() + HOUR * 100);
        desk.receive(&server.key, Event::Config(config));
    }
    for _ in 0..2 {
        desk.update(|this, _, cx| this.refresh_limits(cx));
        assert!(desk.shows_read());
    }
    assert_eq!((shown.reads(), other.reads()), (1, 0));
    desk.end_read(shown, Err("the server said no"));
    assert!(!desk.shows_read());
    assert_eq!(desk.failure().as_deref(), Some("the server said no"));

    // One that is out already is theirs from then on.
    desk.update(|this, _, cx| this.forget_failure(cx));
    desk.wait(AUTO_REFRESH_INTERVAL);
    assert_eq!(shown.reads(), 1);
    assert!(!desk.shows_read());
    desk.update(|this, _, cx| this.refresh_limits(cx));
    assert_eq!(shown.reads(), 0);
    assert!(desk.shows_read());

    // It is said of the server on screen alone.
    desk.update(|this, _, cx| this.switch_to(&other.key, cx));
    desk.end_read(shown, Err("the server said no"));
    assert_eq!(desk.failure(), None);

    // There is nothing to ask while the connection is down.
    desk.link(other, ConnectionStatus::Disconnected("gone".into()));
    desk.update(|this, _, cx| this.refresh_limits(cx));
    assert!(!desk.shows_read());
}

#[test]
fn the_thread_panel_reads_the_limits_as_it_opens_unless_that_was_just_done() {
    run("panel_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn panel_in_scratch(cx: &mut TestAppContext) {
    let (mut desk, mut servers) = desk(cx);
    let [shown, other] = &mut servers;
    let toggle = |desk: &mut Desk| desk.update(|this, _, cx| this.toggle_thread_panel(cx));
    toggle(&mut desk);
    assert_eq!((shown.reads(), other.reads()), (1, 0));
    desk.end_read(shown, Err("no"));
    assert_eq!(desk.failure(), None);
    for _ in 0..2 {
        toggle(&mut desk);
        assert_eq!(shown.reads(), 0);
    }
    desk.wait(AUTO_REFRESH_INTERVAL);
    let _ = shown.reads();
    desk.end_read(shown, Ok(()));

    // A reset credit that was used has them read again whenever that was.
    let used = json!({ "outcome": "reset" });
    let used = serde_json::from_value(used).unwrap();
    desk.receive(&shown.key, Event::ResetCreditUsed(Ok(used)));
    assert_eq!(shown.reads(), 1);
    assert!(desk.shows_notice());
}

impl Desk<'_> {
    fn shows_notice(&mut self) -> bool {
        self.workspace.read_with(self.cx, |this, cx| {
            this.sidebar_footer(None, cx).notice.is_some()
        })
    }
}

/// What [`access_in_scratch`] does before the user agrees.
type Meanwhile = fn(&mut Desk, &RecordedLive);

#[test]
fn a_question_about_usage_access_counts_until_what_it_is_about_changes() {
    run("access_in_scratch");
}

/// A provider that shows no limits until the user allows it, called `label`.
fn without_access(label: &str) -> ServerConfig {
    serde_json::from_value(json!({
        "providers": without_access_providers(),
        "settings": { "providerInstances": { "work": { "driver": "codex", "label": label } } },
    }))
    .unwrap()
}

fn without_access_providers() -> serde_json::Value {
    json!([{
        "instanceId": "work", "driver": "codex", "enabled": true, "installed": true,
        "status": "ready", "models": [],
        "usageLimits": { "checkedAt": "2026-12-17T00:00:00Z", "needsUsageAccess": true },
    }])
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn access_in_scratch(cx: &mut TestAppContext) {
    let server = || ServerKey(SERVER.into());
    let (workspace, cx) = open_window(cx);
    let mut desk = Desk { workspace, cx };
    let (backend, mut live) = Backend::record_live();
    desk.update(|this, _, _| this.answer_by(backend));
    let nothing: Meanwhile = |_, _| {};
    let same: Meanwhile = |desk, _| {
        // What the server says again changes nothing.
        let settings = without_access("one").settings;
        desk.receive(&ServerKey(SERVER.into()), Event::Settings(settings));
    };
    let settings: Meanwhile = |desk, _| {
        let settings = without_access("two").settings;
        desk.receive(&ServerKey(SERVER.into()), Event::Settings(settings));
    };
    let config: Meanwhile = |desk, _| {
        desk.receive(
            &ServerKey(SERVER.into()),
            Event::Config(without_access("two")),
        );
    };
    let allowed: Meanwhile = |desk, _| {
        let mut providers = without_access_providers();
        providers[0]["usageLimits"]["needsUsageAccess"] = json!(false);
        let providers: Vec<ServerProvider> = serde_json::from_value(providers).unwrap();
        desk.receive(&ServerKey(SERVER.into()), Event::Providers(providers));
    };
    let dropped: Meanwhile = |desk, _| {
        let gone = ConnectionStatus::Disconnected("gone".into());
        desk.receive(&ServerKey(SERVER.into()), Event::Status(gone));
    };
    // Its status has not come yet.
    let replaced: Meanwhile = |_, live| live.connect();
    for (meanwhile, source, calls) in [
        (nothing, Source::Thread, 1),
        (same, Source::Thread, 1),
        (settings, Source::Thread, 0),
        (config, Source::Page, 0),
        (allowed, Source::Thread, 0),
        // The Usage page asks for the transcripts too, whatever the limits say.
        (allowed, Source::Page, 1),
        (dropped, Source::Page, 0),
        (replaced, Source::Page, 0),
    ] {
        live.connect();
        desk.receive(&server(), Event::Status(ConnectionStatus::Connected));
        desk.receive(&server(), Event::Config(without_access("one")));
        let _ = live.asked();
        desk.update(|this, window, cx| {
            let subject = Subject {
                source,
                instance: "work".into(),
                driver: "codex".into(),
            };
            this.allow_access_dialog(&server(), subject, "Codex", window, cx);
            assert!(window.has_active_dialog(cx));
        });
        meanwhile(&mut desk, &live);
        let _ = live.asked();
        desk.cx.simulate_keystrokes("enter");
        desk.cx.run_until_parked();
        assert_eq!(live.asked(), calls);
        assert!(!desk.update(|_, window, cx| window.has_active_dialog(cx)));
    }
}

#[test]
fn a_notice_stays_until_the_user_puts_it_away() {
    run("notice_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn notice_in_scratch(cx: &mut TestAppContext) {
    use tern_connections_view::host::Host as _;
    use tern_sidebar_view::footer::Host as _;
    let (mut desk, [_, other]) = desk(cx);
    let [said, another] = ["one", "two"].map(SharedString::from);
    desk.update(|this, _, cx| this.show_notice(said.clone(), cx));
    desk.update(|this, _, cx| this.switch_to(&other.key, cx));
    assert!(desk.shows_notice());
    // Whoever said something takes back that alone.
    desk.update(|this, _, cx| this.withdraw_notice(&another, cx));
    assert!(desk.shows_notice());
    desk.update(|this, _, cx| this.withdraw_notice(&said, cx));
    assert!(!desk.shows_notice());
    desk.update(|this, _, cx| this.show_notice(said, cx));
    desk.update(|this, _, cx| this.dismiss_notice(cx));
    assert!(!desk.shows_notice());
}
