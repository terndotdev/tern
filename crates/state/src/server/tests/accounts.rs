//! The Claude accounts of this computer: the steps that change them, and what is read of
//! those not in use.

use tern_core::Ticket;
use tern_providers::claude_accounts::{AccountError, Accounts, Home, Identity};
use tern_providers::claude_auto_switch::Why;
use tern_providers::claude_usage::CheckFailure;

use super::super::super::accounts::Checked;
use super::super::super::{
    AccountAsk, AccountChange, AccountEffect, AccountRequest, AccountStep, AddingStep, Reading,
    Save, StepEnd, Stepped,
};
use super::*;

const SECOND: Duration = Duration::from_secs(1);
/// Another server on this computer.
const BESIDE: &str = "ws://localhost:3775";

fn identity(id: &str) -> Identity {
    Identity {
        id: id.into(),
        email: Some(format!("{id}@example.invalid")),
        organization: None,
    }
}

/// The default account `one`, and `two` and `three` in folders of their own.
fn three() -> Accounts {
    let mut accounts = Accounts::default();
    accounts.default_signed_in(Some(&identity("one")));
    for id in ["two", "three"] {
        accounts.add_in_folder(&identity(id), &folder(id));
    }
    accounts
}

/// The folder of the account `id`, by the name tern gives it.
fn folder(id: &str) -> String {
    format!("account-{id}")
}

fn claude(settings: Value) -> Value {
    json!({
        "providers": [{
            "instanceId": "claudeAgent", "driver": "claudeAgent", "enabled": true,
            "installed": true, "status": "ready", "models": []
        }],
        "settings": { "providerInstances": settings }
    })
}

struct Stepping {
    list: Accounts,
    step: AccountStep,
    ticket: Ticket<StepEnd>,
}

/// What `input` had the state ask for the accounts, and what it has the window do.
struct Went {
    requests: Vec<AccountRequest>,
    effects: Vec<AccountEffect>,
}

impl Went {
    fn step(self) -> Stepping {
        let [request] = <[_; 1]>::try_from(self.requests).ok().unwrap();
        let AccountRequest::Step { list, step, ticket } = request else {
            panic!("it is no step");
        };
        let list = *list;
        Stepping { list, step, ticket }
    }

    fn is_nothing(&self) -> bool {
        self.requests.is_empty() && self.effects.is_empty()
    }
}

impl Window {
    fn accounts(&mut self, change: AccountChange) -> Went {
        let time = Timestamp::UNIX_EPOCH + (self.now - self.began);
        self.goes(Input::Accounts { change, time })
    }

    fn goes(&mut self, input: Input) -> Went {
        let Out {
            requests, effects, ..
        } = self.take(input);
        let mut went = Went {
            requests: Vec::new(),
            effects: Vec::new(),
        };
        for request in requests {
            if let Request::Accounts(request) = request {
                went.requests.push(request);
            }
        }
        for effect in effects {
            if let Effect::Accounts(effect) = effect {
                went.effects.push(effect);
            }
        }
        went
    }

    fn asks_accounts(&mut self, ask: AccountAsk) -> Went {
        self.accounts(AccountChange::Asked(ask))
    }

    /// Ends the step as the window does, with the list as `change` left it.
    fn end_step(
        &mut self,
        step: Stepping,
        change: impl FnOnce(&mut Accounts),
        result: Result<Stepped, AccountError>,
    ) -> Went {
        let Stepping {
            mut list, ticket, ..
        } = step;
        change(&mut list);
        let answer = ticket.answer(Ok((list, result)));
        self.accounts(AccountChange::StepEnded(answer))
    }

    fn error(&self) -> Option<AccountError> {
        self.state.shown_accounts().error
    }
}

/// A window that read the list and saw `one` signed in, with two servers on this computer
/// and one elsewhere, of which the first is on screen.
fn window() -> (Window, [ServerId; 3]) {
    let mut window = Window::new();
    let servers = [HOME, BESIDE, AWAY].map(|origin| {
        let server = window.follow(origin, "token");
        window.link(server, Link::Connected);
        window.config(server, claude(json!({})));
        server
    });
    window.accounts(AccountChange::Loaded(three()));
    window.accounts(AccountChange::SignedIn(Some("one".into())));
    (window, servers)
}

fn rename(account: &str) -> AccountAsk {
    AccountAsk::Rename {
        account: account.into(),
        label: "Work".into(),
    }
}

fn switch(to: &str) -> AccountAsk {
    AccountAsk::Switch {
        to: to.into(),
        resume: Vec::new(),
        why: Why::Hand,
    }
}

#[test]
fn a_step_is_taken_up_only_with_a_list_and_while_no_other_is_under_way() {
    let mut window = Window::new();
    assert!(window.asks_accounts(rename("two")).is_nothing());
    assert!(window.state.shown_accounts().loading);
    window.accounts(AccountChange::Loaded(three()));
    let first = window.asks_accounts(rename("two")).step();
    assert!(matches!(&first.step, AccountStep::Rename { account, .. } if account == "two"));
    assert!(window.state.shown_accounts().busy);
    assert!(window.asks_accounts(rename("three")).is_nothing());

    // It failed, which the next step that goes takes back.
    let failure = AccountError::Failed("the disk is full".into());
    window.end_step(first, |_| {}, Err(failure.clone()));
    assert_eq!(window.error(), Some(failure));
    assert!(!window.state.shown_accounts().busy);
    let second = window.asks_accounts(rename("three")).step();
    assert_eq!(window.error(), None);
    window.end_step(second, |_| {}, Ok(Stepped::Done));
}

#[test]
fn limits_that_come_during_a_step_are_kept_beside_what_it_changed() {
    let (mut window, [home, ..]) = window();
    let step = window.asks_accounts(rename("two")).step();
    let fresh = serde_json::from_value(json!({
        "checkedAt": "2026-12-01T12:00:00Z",
        "windows": [{ "id": "five_hour", "kind": "session", "label": "Session",
                      "usedPercent": 40, "resetsAt": "2026-12-01T13:00:00Z" }]
    }))
    .unwrap();
    let came = AccountChange::LimitsCame {
        server: home,
        fresh: vec![fresh],
        comparison: None,
    };
    let went = window.accounts(came);
    let [AccountRequest::Save(Save::Reading { signed_in, what })] = &went.requests[..] else {
        panic!("the reading is saved");
    };
    assert_eq!(signed_in.as_deref(), Some("one"));
    assert!(matches!(what, Reading::Limits(account) if account.id == "one"));
    window.end_step(step, |list| list.rename("two", "Work"), Ok(Stepped::Done));
    let list = window.state.claude_accounts().unwrap();
    assert!(list.get("one").unwrap().limits.is_some());
    assert_eq!(list.get("two").unwrap().name(), "Work");
}

#[test]
fn a_save_that_failed_is_said_only_of_the_account_it_was_of() {
    let (mut window, _) = window();
    let saved = |account: &str, failed| AccountChange::Saved {
        signed_in: Some(account.into()),
        failed,
    };
    window.accounts(saved("two", true));
    assert_eq!(window.error(), None);
    window.accounts(saved("one", true));
    assert_eq!(window.error(), Some(AccountError::SaveInterrupted));
    window.accounts(saved("one", false));
    assert_eq!(window.error(), None);
    window.accounts(saved("one", true));
    window.accounts(AccountChange::SignedIn(Some("two".into())));
    assert_eq!(window.error(), None);
    // What a step says of itself stays.
    let step = window.asks_accounts(rename("three")).step();
    window.accounts(saved("two", true));
    assert_eq!(window.error(), None);
    window.end_step(step, |_| {}, Err(AccountError::Unknown));
    window.accounts(saved("two", false));
    assert_eq!(window.error(), Some(AccountError::Unknown));
}

/// The servers whose Claude instance is given a home, with that home.
fn homes(went: &Went) -> Vec<(ServerId, Option<&str>)> {
    let saves = went.requests.iter().filter_map(|request| {
        let AccountRequest::SaveInstance {
            server, settings, ..
        } = request
        else {
            return None;
        };
        Some((*server, settings["config"]["homePath"].as_str()))
    });
    saves.collect()
}

fn rechecked(went: &Went) -> Vec<ServerId> {
    let rechecks = went.requests.iter().filter_map(|request| {
        let AccountRequest::RecheckSignIn { server, .. } = request else {
            return None;
        };
        Some(*server)
    });
    rechecks.collect()
}

#[test]
fn a_switch_has_every_connected_server_here_run_in_the_accounts_folder() {
    let (mut window, [home, beside, _]) = window();
    window.link(beside, Link::Disconnected("gone".into()));
    let step = window.asks_accounts(switch("two")).step();
    let AccountStep::Switch { to, active, .. } = &step.step else {
        panic!("it is a switch");
    };
    assert_eq!((to.as_str(), active.as_deref()), ("two", Some("one")));
    let ready = Stepped::Ready(Home::Profile {
        folder: folder("two"),
    });
    let went = window.end_step(step, |_| {}, Ok(ready));
    let [(server, Some(path))] = homes(&went)[..] else {
        panic!("one server is connected");
    };
    assert_eq!(server, home);
    assert!(path.ends_with(&folder("two")), "{path}");
    assert_eq!(rechecked(&went), [home]);
    let switched = went.effects.iter().find_map(|effect| {
        let AccountEffect::Switched { to, left, .. } = effect else {
            return None;
        };
        Some((to.as_str(), left.as_deref()))
    });
    assert_eq!(switched, Some(("two", Some("one"))));
    assert_eq!(window.state.claude_signed_in(), Some("two"));
    let path = path.to_owned();

    // The window looks at that folder though the settings do not show it yet, for half a
    // minute at the most.
    let looks_there = |window: &mut Window| {
        window.accounts(AccountChange::LookBegins);
        let files = window.state.sign_in_files().unwrap();
        files.in_use.starts_with(&path)
    };
    assert!(looks_there(&mut window));
    window.now += SECOND * 31;
    assert!(!looks_there(&mut window));
    let saved = json!({ "claudeAgent": {
        "driver": "claudeAgent", "config": { "homePath": path }
    } });
    window.config(home, claude(saved));
    assert!(looks_there(&mut window));

    // With nobody to run Claude there, it stays where it is.
    window.link(home, Link::Connecting);
    let step = window.asks_accounts(switch("three")).step();
    let ready = Stepped::Ready(Home::Profile {
        folder: folder("three"),
    });
    let went = window.end_step(step, |_| {}, Ok(ready));
    assert!(homes(&went).is_empty());
    assert_eq!(window.error(), Some(AccountError::NoServer));
    assert_eq!(window.state.claude_signed_in(), Some("two"));
}

#[test]
fn what_an_added_account_needs_waits_for_other_steps_in_its_order() {
    let (mut window, _) = window();
    let for_adding = |step| AccountAsk::ForAdding(step);
    let other = window.asks_accounts(rename("two")).step();
    let make = for_adding(AddingStep::MakeFolder);
    assert!(
        window.asks_accounts(make).is_nothing(),
        "the user can ask again"
    );
    let settle = AddingStep::Settle {
        folder: folder("stopped"),
        binary: "claude".into(),
    };
    for step in [AddingStep::Keep(folder("new")), settle] {
        assert!(window.asks_accounts(for_adding(step)).is_nothing());
    }
    let keep = window.end_step(other, |_| {}, Ok(Stepped::Done)).step();
    assert!(matches!(&keep.step, AccountStep::Keep { folder: kept, .. } if *kept == folder("new")));
    let failed = window.end_step(keep, |_| {}, Err(AccountError::AlreadyKept));
    let tells = |effect: &AccountEffect| matches!(effect, AccountEffect::Added { kept: false });
    assert!(failed.effects.iter().any(tells));
    assert_eq!(
        window.state.shown_accounts().error,
        None,
        "the next one began"
    );
    let settle = Went {
        effects: Vec::new(),
        ..failed
    };
    assert!(matches!(settle.step().step, AccountStep::Settle { .. }));
}

fn checks(went: Went) -> Vec<(String, Ticket<Checked>)> {
    let checks = went.requests.into_iter().map(|request| {
        let AccountRequest::Check {
            account, ticket, ..
        } = request
        else {
            panic!("only checks go");
        };
        (account.id, ticket)
    });
    checks.collect()
}

#[test]
fn the_accounts_not_in_use_are_checked_once_each_by_a_server_here() {
    let (mut window, [home, ..]) = window();
    window.take(Input::ServerShown(key(AWAY)));
    assert!(window.asks_accounts(AccountAsk::Check).is_nothing());
    window.take(Input::ServerShown(key(HOME)));
    window.link(home, Link::Connecting);
    assert!(window.asks_accounts(AccountAsk::Check).is_nothing());
    window.link(home, Link::Connected);

    let checking = checks(window.asks_accounts(AccountAsk::Check));
    let of: Vec<&str> = checking.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(of, ["two", "three"]);
    assert!(window.asks_accounts(AccountAsk::Check).is_nothing());
    let mut ended = 0;
    for (account, ticket) in checking {
        assert_eq!(ended, 0, "only the last one ends them");
        let answer = ticket.answer(Ok(Err(CheckFailure::Offline)));
        let went = window.accounts(AccountChange::Checked { account, answer });
        let ends = |effect: &&AccountEffect| matches!(effect, AccountEffect::AllChecked);
        ended += went.effects.iter().filter(ends).count();
    }
    assert_eq!(ended, 1);
    let shown = window.state.shown_accounts();
    let two = window.state.claude_accounts().unwrap().get("two").unwrap();
    assert_eq!(shown.checks.failure(two), Some(CheckFailure::Offline));

    // One that the user removed meanwhile says nothing of the one added in its place.
    let mut checking = checks(window.asks_accounts(AccountAsk::Check));
    let remove = AccountAsk::Remove {
        account: "two".into(),
        in_use: false,
    };
    let step = window.asks_accounts(remove).step();
    window.end_step(step, |list| list.remove("two"), Ok(Stepped::Done));
    let (account, ticket) = checking.remove(0);
    let answer = ticket.answer(Ok(Err(CheckFailure::Offline)));
    assert!(
        window
            .accounts(AccountChange::Checked { account, answer })
            .is_nothing()
    );
}

// The window looks every other second, and draws only what is another by that.
#[test]
fn a_look_that_finds_nothing_new_shows_the_same() {
    let (mut window, _) = window();
    window.accounts(AccountChange::LookBegins);
    window.accounts(AccountChange::DefaultSeen(Some(identity("one"))));
    let shown = window.state.shown();
    for _ in 0..3 {
        window.now += SECOND / 4;
        assert!(window.accounts(AccountChange::LookBegins).is_nothing());
        let seen = AccountChange::DefaultSeen(Some(identity("one")));
        assert!(window.accounts(seen).is_nothing());
    }
    assert!(window.state.shown() == shown);
    let went = window.accounts(AccountChange::DefaultSeen(Some(identity("four"))));
    assert!(matches!(
        &went.requests[..],
        [AccountRequest::Save(Save::List(_))]
    ));
    assert!(window.state.shown() != shown);
    // Signed in to another account, the default home has none of the one before.
    let list = window.state.claude_accounts().unwrap();
    assert_eq!(list.get("one").unwrap().home, Home::SignedOut);
}
