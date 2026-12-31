//! When a server reads the usage limits of its providers again, on screen or not, and for
//! how long the question about access to them counts.

use tern_providers::usage_access::{Source, Subject};
use tern_providers::usage_limits::{AFTER_RESET, AUTO_REFRESH_INTERVAL};

use super::super::super::{AccessId, LimitsRequest};
use super::*;

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);
/// When a window of [`config`] resets, and the hour before.
const RESET: &str = "2026-12-01T13:00:00Z";
const HOUR: Duration = Duration::from_secs(60 * 60);

/// What the window is to do about the limits.
#[derive(Debug, PartialEq)]
enum Does {
    Read(ServerId),
    Allow(ServerId, AccessId),
    /// To take in, with the Claude accounts, that a window reset.
    Reset(ServerId),
}
use Does::{Allow, Read, Reset};

impl Window {
    fn does(&mut self, input: Input) -> Vec<Does> {
        let out = self.take(input);
        let requests = out.requests.into_iter().filter_map(|request| {
            let Request::Limits { server, request } = request else {
                return None;
            };
            Some(match request {
                LimitsRequest::Refresh => Read(server),
                LimitsRequest::Allow { question, input } => {
                    assert!(input.provider_instance_mutation.is_some());
                    Allow(server, question)
                }
            })
        });
        let resets = out.effects.into_iter().filter_map(|effect| {
            let Effect::LimitsReset(server) = effect else {
                return None;
            };
            Some(Reset(server))
        });
        requests.chain(resets).collect()
    }

    /// The computer's time now, which is an hour before [`RESET`] as the window opens.
    fn computer_time(&self) -> Timestamp {
        let began: Timestamp = RESET.parse().unwrap();
        began - HOUR + (self.now - self.began)
    }

    fn limits_come(&mut self, server: ServerId) -> Vec<Does> {
        let time = self.computer_time();
        self.does(Input::Limits(LimitsChange::Came { server, time }))
    }

    fn end_read(&mut self, server: ServerId, result: Result<(), String>) -> Vec<Does> {
        self.does(Input::Limits(LimitsChange::Refreshed { server, result }))
    }

    /// Lets the time go by, awake whenever the state says so, and gives what that led to
    /// with how long it took since the window opened.
    fn wait(&mut self, wait: Duration) -> Vec<(Duration, Does)> {
        let ends = self.now + wait;
        let mut done = Vec::new();
        loop {
            let due = self.state.wakes().earliest();
            if due > ends {
                self.now = ends;
                return done;
            }
            self.now = self.now.max(due);
            let does = self.does(Input::Woke(self.computer_time()));
            let at = self.now - self.began;
            done.extend(does.into_iter().map(|does| (at, does)));
            assert!(self.state.wakes().earliest() > self.now, "it wakes once");
        }
    }

    /// Follows a server that is connected and said what it can run.
    fn connected(&mut self, origin: &str) -> ServerId {
        let server = self.follow(origin, "token");
        self.link(server, Link::Connected);
        self.config(server, config());
        server
    }

    fn used(&self, origin: &str) -> f64 {
        let config = self.server(origin).config().unwrap();
        config.providers[0].usage_limits.as_ref().unwrap().windows[0].used_percent
    }
}

fn failure(window: &Window) -> Option<&str> {
    let failure = window.state.failure();
    failure.map(|failure| failure.reason.as_str())
}

#[test]
fn each_server_reads_every_five_minutes_from_the_end_of_the_last_read() {
    let mut window = Window::new();
    let [home, away] = [HOME, AWAY].map(|origin| window.connected(origin));
    assert_eq!(window.limits_come(home), []);
    window.now += MINUTE;
    assert_eq!(window.limits_come(away), []);
    // Providers that come meanwhile put it off for neither.
    window.now += MINUTE;
    assert_eq!(window.limits_come(home), []);
    let first = AUTO_REFRESH_INTERVAL;
    let due = [(first, Read(home)), (first + MINUTE, Read(away))];
    assert_eq!(window.wait(first), due);

    // None goes beside one that is out.
    assert_eq!(window.wait(first * 2), []);
    assert_eq!(window.end_read(home, Ok(())), []);
    let ended = window.now - window.began;
    assert_eq!(window.wait(first), [(ended + first, Read(home))]);
}

#[test]
fn a_connection_that_drops_takes_the_next_read_along_but_not_the_reset() {
    let mut window = Window::new();
    let home = window.connected(HOME);
    window.limits_come(home);
    window.link(home, Link::Disconnected("gone".into()));
    let reset = HOUR + AFTER_RESET;
    assert_eq!(window.wait(HOUR + MINUTE), [(reset, Reset(home))]);
    assert_eq!(window.limits_come(home), []);
    assert_eq!(window.used(HOME), 0.0);
    // The read is owed until the server can be asked, and then goes at once.
    window.link(home, Link::Connected);
    window.config(home, config());
    assert_eq!(window.limits_come(home), [Read(home)]);
    assert_eq!(window.limits_come(home), []);
}

#[test]
fn a_reset_is_read_a_moment_after_it_though_the_providers_come_again_until_then() {
    let mut window = Window::new();
    let home = window.connected(HOME);
    window.limits_come(home);
    let times = window.wait(HOUR - SECOND);
    assert_eq!(times, [(AUTO_REFRESH_INTERVAL, Read(home))]);
    window.end_read(home, Ok(()));
    assert_eq!(window.used(HOME), 90.0);

    // The computer's time has come, and that shows as something comes.
    window.now += SECOND;
    assert_eq!(window.limits_come(home), []);
    assert_eq!(window.used(HOME), 0.0);
    let reset = HOUR + AFTER_RESET;
    assert_eq!(window.wait(AFTER_RESET), [(reset, Reset(home))]);
    assert_eq!(window.limits_come(home), [Read(home)]);
    assert_eq!(window.wait(HOUR), [], "it reset once, and the read is out");
}

#[test]
fn one_read_does_for_a_reset_and_for_what_was_due_while_the_computer_slept() {
    let mut window = Window::new();
    let home = window.connected(HOME);
    window.limits_come(home);
    window.now += HOUR * 2;
    let time = window.computer_time();
    let woke = window.does(Input::Woke(time));
    assert_eq!(woke, [Read(home), Reset(home)]);
    assert_eq!(window.limits_come(home), []);
    assert_eq!(window.end_read(home, Ok(())), []);
}

#[test]
fn a_reset_during_a_read_is_read_after_it() {
    let mut window = Window::new();
    let home = window.connected(HOME);
    window.limits_come(home);
    let last = window.wait(HOUR + MINUTE).pop();
    assert_eq!(last, Some((HOUR + AFTER_RESET, Reset(home))));
    assert_eq!(window.limits_come(home), []);
    // The one that is out may have been answered before the reset.
    assert_eq!(window.end_read(home, Ok(())), [Read(home)]);
    assert_eq!(window.end_read(home, Ok(())), []);
}

#[test]
fn only_a_read_the_user_asked_for_shows_and_fails_for_them() {
    let mut window = Window::new();
    let refresh = || Input::Limits(LimitsChange::Refresh);
    assert_eq!(window.does(refresh()), [], "there is no server");
    let [home, away] = [HOME, AWAY].map(|origin| window.connected(origin));
    assert_eq!(window.does(refresh()), [Read(home)]);
    assert_eq!(window.does(refresh()), []);
    assert!(window.server(HOME).reads_limits());
    assert!(!window.server(AWAY).reads_limits());
    window.end_read(away, Err("away".into()));
    assert_eq!(failure(&window), None);
    window.end_read(home, Err("home".into()));
    assert_eq!(failure(&window), Some("home"));
    assert!(!window.server(HOME).reads_limits());

    // A panel that opens asks by itself, so nobody hears of its end.
    window.take(Input::FailureGone);
    window.now += AUTO_REFRESH_INTERVAL;
    let panel = |open| Input::ThreadPanel { open };
    assert_eq!(window.does(panel(true)), [Read(home)]);
    assert!(!window.server(HOME).reads_limits());
    window.end_read(home, Err("home".into()));
    assert_eq!(failure(&window), None);
    for open in [true, false, true] {
        assert_eq!(window.does(panel(open)), [], "it was read a moment ago");
    }

    // Nor does anybody once the server is off screen, or can it be asked while it is
    // out of reach.
    assert_eq!(window.does(refresh()), [Read(home)]);
    window.take(Input::ServerShown(key(AWAY)));
    window.end_read(home, Err("home".into()));
    assert_eq!(failure(&window), None);
    window.link(away, Link::Connecting);
    assert_eq!(window.does(refresh()), []);
    assert!(!window.server(AWAY).reads_limits());
}

/// The provider `work`, which says whether it `needs` the user to allow it.
fn needing(needs: bool, label: &str) -> Value {
    json!({
        "providers": [{
            "instanceId": "work", "driver": "codex", "enabled": true, "installed": true,
            "status": "ready", "models": [],
            "usageLimits": { "checkedAt": "2026-12-17T00:00:00Z", "needsUsageAccess": needs },
        }],
        "settings": { "providerInstances": { "work": { "driver": "codex", "label": label } } },
    })
}

#[test]
fn a_question_about_access_is_answered_once_and_not_after_a_later_one() {
    let mut window = Window::new();
    let ask = |server, question, instance: &str| {
        let subject = Subject {
            source: Source::Thread,
            instance: instance.into(),
            driver: "codex".into(),
        };
        Input::Limits(LimitsChange::AskAccess {
            server,
            question,
            subject,
        })
    };
    let allow = |server, question| Input::Limits(LimitsChange::Allowed { server, question });
    let [first, second, third] = [(); 3].map(|()| AccessId::fresh());
    let home = window.follow(HOME, "token");
    window.config(home, needing(true, "one"));
    window.take(ask(home, first, "work"));
    assert!(!window.state.asks_access(home, first), "it is out of reach");
    window.link(home, Link::Connected);
    window.take(ask(home, first, "work"));
    window.take(ask(home, second, "work"));
    // One that asks nothing leaves the one before.
    window.take(ask(home, third, "gone"));
    let asked = [first, second, third].map(|question| window.state.asks_access(home, question));
    assert_eq!(asked, [false, true, false]);
    assert_eq!(window.does(allow(home, first)), []);
    assert_eq!(window.does(allow(home, second)), [Allow(home, second)]);
    assert_eq!(window.does(allow(home, second)), []);

    // Each of these ends it, and what the server says again does not.
    let server = home;
    let settings = |label| {
        let config: ServerConfig = serde_json::from_value(needing(true, label)).unwrap();
        let settings = Box::new(config.settings);
        Input::Settings { server, settings }
    };
    let providers = |needs| {
        let config: ServerConfig = serde_json::from_value(needing(needs, "one")).unwrap();
        let providers = config.providers;
        Input::Providers { server, providers }
    };
    let link = |link| Input::Linked { server, link };
    for (input, counts) in [
        (settings("one"), true),
        (providers(true), true),
        (link(Link::Connected), true),
        (settings("two"), false),
        (providers(false), false),
        (link(Link::Connecting), false),
    ] {
        window.link(home, Link::Connected);
        window.config(home, needing(true, "one"));
        window.take(ask(home, third, "work"));
        window.take(input);
        assert_eq!(window.state.asks_access(home, third), counts);
        let allowed = window.does(allow(home, third));
        assert_eq!(!allowed.is_empty(), counts);
    }
}
