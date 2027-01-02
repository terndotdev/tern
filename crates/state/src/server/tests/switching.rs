//! When Claude switches to another account by itself, and which of the runs that a usage
//! limit stopped go on, when and how often.

use tern_providers::claude_accounts::{AccountError, Accounts, Home, RESUME_AFTER, ShownName};
use tern_providers::claude_auto_switch::Rules;

use super::super::super::{
    AccountAsk, AccountChange, AccountEffect, AccountNews, AccountRequest, AccountStep, Computer,
    Notice, Stepped,
};
use super::accounts::{BESIDE, SECOND, Went, claude, folder, identity, switch, went};
use super::*;

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);
/// How long after its reset an account has room.
const AFTER: Duration = Duration::from_secs(30);
const LIMIT: Option<&str> = Some("usage_limit");

/// Limits read at `read` of an account that has used that much until `resets`, both counted
/// from [`BEGAN`].
fn limits(used: f64, read: Duration, resets: Duration) -> Value {
    let began: Timestamp = BEGAN.parse().unwrap();
    json!({
        "checkedAt": (began + read).to_string(),
        "windows": [{ "id": "five_hour", "kind": "session", "label": "Session",
                      "usedPercent": used, "resetsAt": (began + resets).to_string() }]
    })
}

/// Accounts that used that much until then, of which the first is the default one.
fn accounts(used: &[(&str, f64, Duration)]) -> Accounts {
    let mut accounts = Accounts::default();
    for (index, (id, used, resets)) in used.iter().enumerate() {
        if index == 0 {
            accounts.default_signed_in(Some(&identity(id)));
        } else {
            accounts.add_in_folder(&identity(id), &folder(id));
        }
        let limits = limits(*used, Duration::ZERO, *resets);
        accounts.record(id, &serde_json::from_value(limits).unwrap());
    }
    accounts
}

fn prefs(on: bool) -> AccountPrefs {
    AccountPrefs {
        rules: Rules {
            on,
            return_to_higher: true,
        },
        own_server: HOME.into(),
    }
}

/// A window that has read nothing of the accounts yet, with two servers on this computer
/// and one elsewhere, of which the first is on screen. Claude is to switch by itself if
/// that is `on`.
fn servers(on: bool) -> (Window, [ServerId; 3]) {
    let mut window = Window::launched(Launch {
        computer: Some(Computer {
            accounts: prefs(on),
            ..Computer::plain()
        }),
        ..Launch::plain()
    });
    window.now += SECOND;
    let servers = [HOME, BESIDE, AWAY].map(|origin| {
        let server = window.follow(origin, "token");
        window.link(server, Link::Connected);
        window.config(server, claude(json!({})));
        server
    });
    (window, servers)
}

/// The same with these accounts, of which `one` is in use, and no threads yet.
fn desk(on: bool, used: &[(&str, f64, Duration)]) -> (Window, [ServerId; 3]) {
    let (mut window, servers) = servers(on);
    window.accounts(AccountChange::Loaded(accounts(used)));
    for server in servers {
        window.threads(server, &[]);
    }
    window.looks("one", None);
    (window, servers)
}

/// Three accounts with room.
const ROOM: [(&str, f64, Duration); 3] =
    [("one", 10., HOUR), ("two", 10., HOUR), ("three", 10., HOUR)];

/// A thread on Claude by its status and what failed, whose run is named for it.
fn thread(id: &str, status: &str, failed: Option<&str>) -> Value {
    json!({
        "id": id, "projectId": "project", "title": id,
        "modelSelection": { "instanceId": "claudeAgent", "model": "fake-model" },
        "runtimeMode": "full-access", "interactionMode": "default",
        "lineage": { "relationshipToParent": null }, "status": status,
        "latestRunId": format!("run-{id}"), "lastErrorClass": failed,
        "createdAt": BEGAN, "updatedAt": BEGAN
    })
}

impl Window {
    /// The server lists these threads now, and has sent all of them.
    fn threads(&mut self, server: ServerId, threads: &[Value]) -> Went {
        let snapshot = json!({ "kind": "snapshot", "snapshot": {
            "schemaVersion": 1, "snapshotSequence": 1, "projects": [], "threads": threads
        } });
        let first = went(self.shell_out(server, snapshot));
        let last = self.shell_out(server, json!({ "kind": "synchronized" }));
        assert!(went(last).resumed.is_empty(), "it was all said before");
        first
    }

    fn limits(&mut self, server: ServerId, limits: Value) -> Went {
        let mut config = claude(json!({}));
        config["providers"][0]["usageLimits"] = limits;
        went(self.config_out(server, config))
    }

    /// Lets the time go by, awake whenever the state says so and with a look at the sign-in
    /// every other second, and gives what went but for lines of the log, by how long it
    /// took.
    fn pass(&mut self, time: Duration) -> Vec<(Duration, Went)> {
        let (from, ends) = (self.now, self.now + time);
        let mut went = Vec::new();
        while self.now < ends {
            let due = self.state.wakes().earliest();
            self.now = due.min(self.now + SECOND * 2).min(ends);
            if due <= self.now {
                went.push((self.now - from, self.goes(Input::Woke(self.time()))));
            }
            let signed_in = self.state.claude_signed_in().unwrap().to_owned();
            went.push((self.now - from, self.looks(&signed_in, None)));
        }
        let is_log = |effect: &AccountEffect| matches!(effect, AccountEffect::Log(_));
        for (_, went) in &mut went {
            went.effects.retain(|effect| !is_log(effect));
        }
        went.retain(|(_, went)| !went.is_nothing());
        went
    }

    /// Does the step of the switch that `went` has begun, and gives the account and what
    /// follows.
    fn switches(&mut self, mut went: Went) -> (String, Went) {
        // Limits that came are saved too.
        let is_step = |request: &AccountRequest| matches!(request, AccountRequest::Step { .. });
        went.requests.retain(is_step);
        let step = went.step();
        let AccountStep::Switch { to, .. } = &step.step else {
            panic!("it is no switch");
        };
        let to = to.clone();
        let list = self.state.claude_accounts().unwrap();
        let home = list.get(&to).unwrap().home.clone();
        assert_ne!(home, Home::SignedOut);
        let after = self.end_step(step, |_| {}, Ok(Stepped::Ready(home)));
        assert_eq!(self.state.claude_signed_in(), Some(&*to));
        (to, after)
    }
}

fn name(id: &str) -> ShownName {
    ShownName {
        text: identity(id).email.unwrap(),
        email: true,
    }
}

/// What the user hears of it.
fn news(went: &Went) -> Vec<&AccountNews> {
    let news = went.effects.iter().filter_map(|effect| match effect {
        AccountEffect::Tell(news) => Some(news),
        AccountEffect::Log(_) => None,
    });
    news.collect()
}

fn logs(went: &Went, said: &str) -> bool {
    let mut effects = went.effects.iter();
    effects.any(|effect| matches!(effect, AccountEffect::Log(line) if line.contains(said)))
}

/// The threads that went on over a while, with when.
fn resumed(went: Vec<(Duration, Went)>) -> Vec<(Duration, String)> {
    let resumed = went.into_iter().flat_map(|(at, went)| {
        let threads = went.resumed.into_iter();
        threads.map(move |(_, thread)| (at, thread))
    });
    resumed.collect()
}

#[test]
fn a_limit_on_a_server_off_screen_switches_once_and_what_it_stopped_goes_on_after_it() {
    let (mut window, [home, beside, _]) = desk(true, &ROOM);
    window.threads(home, &[thread("a", "running", None)]);
    window.threads(beside, &[thread("b", "running", None)]);
    let went = window.threads(beside, &[thread("b", "failed", LIMIT)]);
    assert!(news(&went).is_empty() && went.resumed.is_empty());
    let (to, went) = window.switches(went);
    assert_eq!(to, "two");
    assert_eq!(news(&went), [&AccountNews::SwitchedResuming(name("two"))]);
    assert!(went.resumed.is_empty());

    // This one ran on through the switch, on the account that was left.
    assert!(window.pass(SECOND).is_empty());
    let went = window.threads(home, &[thread("a", "failed", LIMIT)]);
    assert!(went.requests.is_empty() && went.resumed.is_empty());
    let mut went = resumed(window.pass(MINUTE));
    went.sort();
    let at = RESUME_AFTER - SECOND;
    assert_eq!(went, [(at, "a".to_owned()), (at, "b".to_owned())]);
}

#[test]
fn a_run_that_waits_goes_on_only_if_it_is_still_the_one_and_its_server_can_be_asked() {
    let stopped = || thread("a", "failed", LIMIT);
    let another = || {
        let mut thread = thread("a", "running", None);
        thread["latestRunId"] = "run-later".into();
        thread
    };
    let of_workflow = || {
        let mut thread = stopped();
        thread["lineage"]["workflowStep"] = true.into();
        thread
    };
    let gone = || Link::Disconnected("gone".into());
    type Change<'a> = &'a dyn Fn(&mut Window, ServerId);
    let changes: [(Change<'_>, usize); 7] = [
        (&|_, _| {}, 1),
        (
            &|window, server| drop(window.threads(server, &[stopped()])),
            1,
        ),
        (&|window, server| drop(window.threads(server, &[])), 0),
        (
            &|window, server| drop(window.threads(server, &[another()])),
            0,
        ),
        (
            &|window, server| drop(window.threads(server, &[of_workflow()])),
            0,
        ),
        (&|window, server| assert!(window.link(server, gone())), 0),
        (
            &|window, _| drop(window.take(Input::ServerDropped(key(BESIDE)))),
            0,
        ),
    ];
    for by_hand in [false, true] {
        for (index, (change, goes)) in changes.iter().enumerate() {
            let (mut window, [_, beside, _]) = desk(!by_hand, &ROOM);
            window.threads(beside, &[thread("a", "running", None)]);
            let mut went = window.threads(beside, &[stopped()]);
            if by_hand {
                assert!(went.requests.is_empty());
                went = window.asks_accounts(switch("two"));
            }
            window.switches(went);
            change(&mut window, beside);
            let went = resumed(window.pass(MINUTE));
            assert_eq!(went.len(), *goes, "change {index}, by hand: {by_hand}");
        }
    }
}

#[test]
fn another_switch_puts_off_what_waits_and_a_sign_in_outside_drops_it() {
    let begins = || {
        let (mut window, [home, ..]) = desk(false, &ROOM);
        let threads = |a, b| [thread("a", a, LIMIT), thread("b", b, LIMIT)];
        window.threads(home, &threads("running", "running"));
        window.threads(home, &threads("failed", "running"));
        let step = window.asks_accounts(switch("two"));
        window.switches(step);
        assert!(window.pass(SECOND).is_empty());
        // This one stops just after the switch, and waits by itself.
        window.threads(home, &threads("failed", "failed"));
        assert!(window.pass(RESUME_AFTER - SECOND * 2).is_empty());
        window
    };
    let both = |at| [(at, "a".to_owned()), (at, "b".to_owned())];
    let went = |window: &mut Window| {
        let mut went = resumed(window.pass(MINUTE));
        went.sort();
        went
    };
    assert_eq!(went(&mut begins()), both(SECOND));
    let mut window = begins();
    let step = window.asks_accounts(switch("three"));
    window.switches(step);
    assert_eq!(went(&mut window), both(RESUME_AFTER));

    let mut window = begins();
    let seen = window.looks("three", None);
    assert!(logs(&seen, "outside tern"));
    assert_eq!(went(&mut window), []);
}

#[test]
fn a_turn_from_before_a_switch_that_stops_long_after_it_goes_on_at_once() {
    let (mut window, [home, ..]) = desk(false, &ROOM);
    let step = window.asks_accounts(switch("two"));
    let (_, went) = window.switches(step);
    assert!(news(&went).is_empty());
    let running = [thread("a", "running", None)];
    window.threads(home, &running);
    let step = window.asks_accounts(switch("three"));
    let (_, went) = window.switches(step);
    let runs_on = AccountNews::SwitchedWhileRunning(name("three"));
    assert_eq!(news(&went), [&runs_on]);
    let notice = |window: &Window| window.state.shown_accounts().running_notice;
    assert_eq!(notice(&window), Some(name("three")));

    // Its account stays until it ends.
    window.pass(MINUTE * 2);
    let remove = || AccountAsk::Remove("two".into());
    assert!(window.asks_accounts(remove()).is_nothing());
    assert_eq!(window.error(), Some(AccountError::StillRunning));
    let went = window.threads(home, &[thread("a", "failed", LIMIT)]);
    assert_eq!(went.resumed, [(home, "a".to_owned())]);
    assert_eq!(notice(&window), None);
    let step = window.asks_accounts(remove()).step();
    assert!(matches!(step.step, AccountStep::Remove { .. }));
    assert_eq!(resumed(window.pass(MINUTE)), []);
}

#[test]
fn with_every_account_full_it_stays_awake_until_the_first_one_has_room() {
    for (one, two) in [(HOUR, HOUR * 2), (HOUR * 2, HOUR)] {
        let used = [("one", 100., one), ("two", 100., two)];
        let (mut window, [_, beside, _]) = desk(true, &used);
        window.threads(beside, &[thread("a", "running", None)]);
        assert!(!window.state.open().awake);
        let went = window.threads(beside, &[thread("a", "failed", LIMIT)]);
        let until = BEGAN.parse::<Timestamp>().unwrap() + HOUR + AFTER;
        assert_eq!(news(&went), [&AccountNews::AllLimited(Some(until))]);
        assert!(went.requests.is_empty() && went.resumed.is_empty());
        assert!(window.state.open().awake);
        let limited = |window: &Window| window.state.shown_accounts().all_limited;
        assert_eq!(limited(&window), Some(Some(until)));

        let passed = window.now - window.began;
        assert!(window.pass(HOUR + AFTER - passed - SECOND).is_empty());
        let mut went = window.pass(SECOND);
        let (at, first) = went.remove(0);
        assert_eq!(at, SECOND);
        if one < two {
            let reset = AccountNews::LimitReset { resumes: true };
            assert_eq!(news(&first), [&reset]);
            assert_eq!(first.resumed, [(beside, "a".to_owned())]);
        } else {
            window.switches(first);
            let went = resumed(window.pass(MINUTE));
            assert_eq!(went, [(RESUME_AFTER, "a".to_owned())]);
        }
        assert!(!window.state.open().awake);
        assert_eq!(limited(&window), None);
    }
}

#[test]
fn a_reset_during_another_step_is_seen_to_once_that_is_over() {
    let used = [("one", 100., HOUR), ("two", 100., HOUR * 2)];
    let (mut window, [home, ..]) = desk(true, &used);
    window.threads(home, &[thread("a", "running", None)]);
    window.threads(home, &[thread("a", "failed", LIMIT)]);
    let rename = AccountAsk::Rename {
        account: "two".into(),
        label: "Work".into(),
    };
    let step = window.asks_accounts(rename).step();
    assert!(window.pass(HOUR + MINUTE).is_empty());
    assert!(window.state.wakes().earliest() > window.now, "it woke once");
    window.end_step(step, |_| {}, Ok(Stepped::Done));
    let went = resumed(window.pass(MINUTE));
    assert_eq!(went, [(SECOND * 2, "a".to_owned())]);
}

#[test]
fn the_wait_goes_on_after_a_restart_whichever_was_read_first() {
    let full = [("one", 100., HOUR), ("two", 100., HOUR * 2)];
    for (on, list_first) in [(true, true), (true, false), (false, true)] {
        let (mut window, [home, ..]) = servers(on);
        let stopped = [thread("a", "failed", LIMIT)];
        if !list_first {
            assert!(window.threads(home, &stopped).is_nothing());
        }
        window.accounts(AccountChange::Loaded(accounts(&full)));
        if list_first {
            window.threads(home, &stopped);
        }
        let went = window.looks("one", None);
        assert_eq!(!news(&went).is_empty(), on);
        assert_eq!(window.state.open().awake, on);
        let went = resumed(window.pass(HOUR + MINUTE));
        let threads: Vec<_> = went.iter().map(|(_, thread)| thread.as_str()).collect();
        assert_eq!(threads, if on { vec!["a"] } else { Vec::new() });
    }
}

#[test]
fn it_goes_back_up_the_order_once_the_turns_ended_or_after_ten_minutes() {
    for ends in [true, false] {
        let used = [("one", 100., MINUTE), ("two", 10., HOUR)];
        let (mut window, [_, beside, _]) = desk(false, &used);
        let step = window.asks_accounts(switch("two"));
        window.switches(step);
        window.threads(beside, &[thread("a", "running", None)]);
        assert!(
            window
                .accounts(AccountChange::Set(prefs(true)))
                .is_nothing()
        );
        window.pass(MINUTE * 2);
        let (to, until) = window.state.going_back().unwrap();
        assert_eq!(to, name("one"));
        let shown = window.state.shown_accounts().waiting;
        assert_eq!(shown, Some((to, until)));

        let word = |window: &mut Window, says: Option<&str>| {
            let notice = says.map(Notice::from);
            window.accounts(AccountChange::GoingBackWorded(notice.clone()));
            assert_eq!(window.state.said_going_back(), notice.as_ref());
        };
        word(&mut window, Some("until tonight"));
        word(&mut window, Some("until tomorrow"));
        let says = |window: &Window| window.state.notice().map(|notice| notice.says.clone());
        assert_eq!(says(&window).as_deref(), Some("until tomorrow"));
        let went = if ends {
            window.threads(beside, &[thread("a", "completed", None)])
        } else {
            let left = until.duration_since(window.time());
            let left = Duration::try_from(left).unwrap();
            assert!(window.pass(left - SECOND * 3).is_empty());
            // What else the footer says by now stays.
            window.take(Input::Notice(Some("else".into())));
            window.pass(SECOND * 3).remove(0).1
        };
        assert_eq!(window.state.going_back(), None);
        word(&mut window, None);
        assert_eq!(says(&window).as_deref(), (!ends).then_some("else"));
        let (to, went) = window.switches(went);
        assert_eq!(to, "one");
        assert_eq!(news(&went), [&AccountNews::WentBack(name("one"))]);
    }
}

#[test]
fn only_limits_of_the_account_in_use_on_this_computer_count() {
    let (mut window, [home, beside, away]) = desk(true, &ROOM);
    let full = |read| limits(100., read, HOUR);
    window.threads(away, &[thread("a", "running", None)]);
    let went = window.threads(away, &[thread("a", "failed", LIMIT)]);
    assert!(went.requests.is_empty() && went.resumed.is_empty());
    assert!(logs(&went, "not on this computer"));
    assert!(window.limits(away, full(SECOND)).is_nothing());

    let went = window.limits(home, full(SECOND));
    let (to, went) = window.switches(went);
    assert_eq!(to, "two");
    assert_eq!(news(&went), [&AccountNews::Switched(name("two"))]);

    // The other server read the same before the switch, and says so after it.
    window.pass(MINUTE * 2);
    assert!(window.limits(beside, full(SECOND)).is_nothing());
    let went = window.limits(beside, full(MINUTE * 2));
    assert_eq!(window.switches(went).0, "three");
}

#[test]
fn turning_it_on_switches_nothing_until_a_limit_comes() {
    let (mut window, [home, ..]) = desk(false, &ROOM);
    window.threads(home, &[thread("a", "running", None)]);
    let went = window.threads(home, &[thread("a", "failed", LIMIT)]);
    assert!(logs(&went, "automatic switching is off"));
    assert!(
        window
            .accounts(AccountChange::Set(prefs(true)))
            .is_nothing()
    );
    assert!(window.pass(MINUTE).is_empty());
    let went = window.limits(home, limits(100., MINUTE, HOUR));
    assert_eq!(window.switches(went).0, "two");
}
