//! The Claude accounts of this computer: the steps that change them, the one that is
//! added, and what is read of the others.

use tern_core::Ticket;
use tern_protocol::command::Command;
use tern_providers::claude_accounts::{AccountError, Accounts, Home, Identity};
use tern_providers::claude_add::{Choice, Phase};
use tern_providers::claude_usage::CheckFailure;

use super::super::super::accounts::Checked;
use super::super::super::{
    AccountAsk, AccountChange, AccountEffect, AccountRequest, AccountStep, Looked, Reading, Save,
    SetupSays, StepEnd, Stepped,
};
use super::*;

pub(super) const SECOND: Duration = Duration::from_secs(1);
/// Another server on this computer.
pub(super) const BESIDE: &str = "ws://localhost:3775";

pub(super) fn identity(id: &str) -> Identity {
    Identity {
        id: id.into(),
        email: Some(format!("{id}@example.invalid")),
        organization: None,
    }
}

/// The default account `one`, and `two` and `three` in folders of their own.
pub(super) fn three() -> Accounts {
    let mut accounts = Accounts::default();
    accounts.default_signed_in(Some(&identity("one")));
    for id in ["two", "three"] {
        accounts.add_in_folder(&identity(id), &folder(id));
    }
    accounts
}

/// The folder of the account `id`, by the name tern gives it.
pub(super) fn folder(id: &str) -> String {
    format!("account-{id}")
}

pub(super) fn claude(settings: Value) -> Value {
    json!({
        "providers": [{
            "instanceId": "claudeAgent", "driver": "claudeAgent", "enabled": true,
            "installed": true, "status": "ready", "models": []
        }],
        "settings": { "providerInstances": settings }
    })
}

pub(super) struct Stepping {
    list: Accounts,
    pub(super) step: AccountStep,
    ticket: Ticket<StepEnd>,
}

/// What `input` had the state ask for the accounts, and what it has the window do.
#[derive(Default)]
pub(super) struct Went {
    pub(super) requests: Vec<AccountRequest>,
    pub(super) effects: Vec<AccountEffect>,
    /// The names of the terminals whose shells end.
    closed: Vec<String>,
    /// The threads whose stopped run goes on, by the server.
    pub(super) resumed: Vec<(ServerId, String)>,
}

impl Went {
    pub(super) fn step(self) -> Stepping {
        let [request] = <[_; 1]>::try_from(self.requests).ok().unwrap();
        let AccountRequest::Step { list, step, ticket } = request else {
            panic!("it is no step");
        };
        let list = *list;
        Stepping { list, step, ticket }
    }

    pub(super) fn is_nothing(&self) -> bool {
        let Self {
            requests,
            effects,
            closed,
            resumed,
        } = self;
        requests.is_empty() && effects.is_empty() && closed.is_empty() && resumed.is_empty()
    }
}

pub(super) fn went(out: Out) -> Went {
    let mut went = Went::default();
    for request in out.requests {
        if let Request::Accounts(request) = request {
            went.requests.push(request);
        } else if let Request::CloseTerminal { terminal, .. } = request {
            went.closed.push(terminal);
        } else if let Request::Dispatch { server, command } = request
            && let Command::MessageDispatch {
                thread_id,
                manual_continuation_of_run_id: Some(run),
                ..
            } = *command
        {
            assert_eq!(run.0, format!("run-{}", thread_id.0));
            went.resumed.push((server, thread_id.0));
        }
    }
    for effect in out.effects {
        if let Effect::Accounts(effect) = effect {
            went.effects.push(effect);
        }
    }
    went
}

impl Window {
    pub(super) fn accounts(&mut self, change: AccountChange) -> Went {
        let time = self.time();
        self.goes(Input::Accounts { change, time })
    }

    pub(super) fn goes(&mut self, input: Input) -> Went {
        went(self.take(input))
    }

    /// Looks at who is signed in to the folder in use, and to the default home if that
    /// `default` read.
    pub(super) fn looks(&mut self, signed_in: &str, default: Option<Option<Identity>>) -> Went {
        let looked = Looked {
            checked_at: self.time(),
            signed_in: Some(signed_in.into()),
            default,
            changed: false,
        };
        self.accounts(AccountChange::Looked(looked))
    }

    pub(super) fn asks_accounts(&mut self, ask: AccountAsk) -> Went {
        self.accounts(AccountChange::Asked(ask))
    }

    /// Ends the step as the window does, with the list as `change` left it.
    pub(super) fn end_step(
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

    /// Wakes as the state asks, if that is within `wait`, else gives nothing.
    pub(super) fn wakes_within(&mut self, wait: Duration) -> Went {
        self.now += wait;
        self.goes(Input::Woke(self.time()))
    }

    fn names(&self) -> Vec<&str> {
        let accounts = self.state.claude_accounts().unwrap();
        let ids = accounts.accounts.iter().map(|account| account.id.as_str());
        ids.collect()
    }

    pub(super) fn error(&self) -> Option<AccountError> {
        self.state.shown_accounts().error
    }
}

/// A window that read the list and saw `one` signed in, with two servers on this computer
/// and one elsewhere, of which the first is on screen.
pub(super) fn window() -> (Window, [ServerId; 3]) {
    let mut window = Window::new();
    let servers = [HOME, BESIDE, AWAY].map(|origin| {
        let server = window.follow(origin, "token");
        window.link(server, Link::Connected);
        window.config(server, claude(json!({})));
        server
    });
    window.accounts(AccountChange::Loaded(three()));
    window.looks("one", None);
    (window, servers)
}

fn rename(account: &str) -> AccountAsk {
    AccountAsk::Rename {
        account: account.into(),
        label: "Work".into(),
    }
}

pub(super) fn switch(to: &str) -> AccountAsk {
    AccountAsk::Switch(to.into())
}

#[test]
fn a_step_is_taken_up_only_with_a_list_and_while_no_other_is_under_way() {
    let mut window = Window::new();
    assert!(window.asks_accounts(rename("two")).is_nothing());
    assert!(window.asks_accounts(AccountAsk::Add).is_nothing());
    assert!(window.state.shown_accounts().loading);
    window.accounts(AccountChange::Loaded(three()));
    let first = window.asks_accounts(rename("two")).step();
    assert!(matches!(&first.step, AccountStep::Rename { account, .. } if account == "two"));
    assert!(window.state.shown_accounts().busy);
    assert!(window.asks_accounts(rename("three")).is_nothing());
    assert!(window.asks_accounts(AccountAsk::Add).is_nothing());
    assert!(window.state.shown_adding().is_none());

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
    let mut config = claude(json!({}));
    config["providers"][0]["usageLimits"] = json!({
        "checkedAt": BEGAN,
        "windows": [{ "id": "five_hour", "kind": "session", "label": "Session",
                      "usedPercent": 40, "resetsAt": "2026-12-01T13:00:00Z" }]
    });
    let went = went(window.config_out(home, config));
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
    window.looks("two", None);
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
pub(super) fn homes(went: &Went) -> Vec<(ServerId, Option<&str>)> {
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

pub(super) fn rechecked(went: &Went) -> Vec<ServerId> {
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

/// Has the user begin to add an account, whose folder is made, and gives the ticket of the
/// look at it.
fn sign_in(window: &mut Window) -> Ticket<String> {
    let step = window.asks_accounts(AccountAsk::Add).step();
    assert!(matches!(step.step, AccountStep::MakeFolder { .. }));
    assert_eq!(phase(window), Some(Phase::Preparing));
    let went = window.end_step(step, |_| {}, Ok(Stepped::Made(folder("new"))));
    let [request] = <[_; 1]>::try_from(went.requests).ok().unwrap();
    let AccountRequest::AwaitSignIn { config, ticket } = request else {
        panic!("the folder is looked at");
    };
    assert!(config.ends_with(format!("{}/.claude.json", folder("new"))));
    assert_eq!(phase(window), Some(Phase::SigningIn));
    ticket
}

fn phase(window: &Window) -> Option<Phase> {
    window.state.shown_adding().map(|adding| adding.phase)
}

/// What the terminal of the sign-in is called on its server.
fn terminal(window: &Window) -> Option<&str> {
    let [id] = window.state.open().setup_terminals[..] else {
        return None;
    };
    let terminal = window.state.setup_terminal(id).unwrap();
    assert!(terminal.command.contains(&folder("new")));
    Some(&terminal.name)
}

fn named(ticket: Ticket<String>, account: &str) -> AccountChange {
    AccountChange::AddedSignedIn(ticket.answer(Ok(account.into())))
}

#[test]
fn an_added_account_is_kept_a_moment_after_its_folder_names_it() {
    let (mut window, _) = window();
    let ticket = sign_in(&mut window);
    let name = terminal(&window).unwrap().to_owned();
    // The server is paired again meanwhile, and has the terminal still.
    let again = window.follow(HOME, "again");
    window.link(again, Link::Connected);
    let went = window.accounts(named(ticket, "new"));
    assert_eq!(went.closed, [name]);
    assert_eq!(terminal(&window), None);
    let added = "new".to_owned();
    let keeping = Phase::Keeping {
        added: added.clone(),
    };
    assert_eq!(phase(&window), Some(keeping));

    // Another step takes a while, and the user goes on without waiting for either.
    assert!(window.wakes_within(SECOND * 2 - SECOND / 10).is_nothing());
    let other = window.asks_accounts(rename("two")).step();
    assert!(window.wakes_within(SECOND / 10).is_nothing());
    assert!(window.asks_accounts(AccountAsk::CancelAdding).is_nothing());
    assert_eq!(phase(&window), None);
    let keep = window.end_step(other, |_| {}, Ok(Stepped::Done)).step();
    assert!(matches!(&keep.step, AccountStep::Keep { folder: kept, .. } if *kept == folder("new")));
    let keeps = |list: &mut Accounts| {
        list.add_in_folder(&identity("new"), &folder("new"));
    };
    window.end_step(keep, keeps, Ok(Stepped::Kept(added)));
    assert_eq!(window.names(), ["one", "two", "three", "new"]);
    assert_eq!(window.error(), None);
}

#[test]
fn an_account_that_is_kept_or_not_says_nothing_of_the_one_added_after_it() {
    let account = "new".to_owned();
    let failed = Err(AccountError::AlreadyKept { account });
    for result in [Ok(Stepped::Kept("new".into())), failed] {
        let (mut window, _) = window();
        let ticket = sign_in(&mut window);
        window.accounts(named(ticket, "new"));
        window.asks_accounts(AccountAsk::CancelAdding);
        // Keeping the first one waits until the folder for another is made.
        let next = window.asks_accounts(AccountAsk::Add).step();
        assert!(window.wakes_within(SECOND * 2).is_nothing());
        let mut went = window.end_step(next, |_| {}, Ok(Stepped::Made(folder("other"))));
        let is_step = |request: &AccountRequest| matches!(request, AccountRequest::Step { .. });
        went.requests.retain(is_step);
        let keep = went.step();
        assert!(
            matches!(&keep.step, AccountStep::Keep { folder: kept, .. } if *kept == folder("new"))
        );
        let error = result.as_ref().err().cloned();
        assert!(window.end_step(keep, |_| {}, result).closed.is_empty());
        assert_eq!(window.error(), error);
        assert_eq!(phase(&window), Some(Phase::SigningIn));
        assert_eq!(window.state.open().setup_terminals.len(), 1);
    }
}

#[test]
fn an_added_account_is_switched_to_only_as_the_user_says() {
    for (choice, switches) in [(Choice::Switch, true), (Choice::Stay, false)] {
        let (mut window, _) = window();
        let ticket = sign_in(&mut window);
        window.accounts(named(ticket, "new"));
        let keep = window.wakes_within(SECOND * 2).step();
        let keeps = |list: &mut Accounts| {
            list.add_in_folder(&identity("new"), &folder("new"));
        };
        window.end_step(keep, keeps, Ok(Stepped::Kept("new".into())));
        assert!(window.state.shown_adding().unwrap().can_switch);
        assert_eq!(window.state.claude_signed_in(), Some("one"));
        let went = window.asks_accounts(AccountAsk::FinishAdding(choice));
        assert_eq!(phase(&window), None);
        assert_eq!(!went.is_nothing(), switches);
        if switches {
            let step = went.step().step;
            assert!(matches!(step, AccountStep::Switch { to, .. } if to == "new"));
        }
    }
}

#[test]
fn a_stopped_sign_in_is_settled_after_what_waits_before_it() {
    let (mut window, _) = window();
    let mut settles = Vec::new();
    for _ in 0..2 {
        let ticket = sign_in(&mut window);
        let name = terminal(&window).unwrap().to_owned();
        let went = window.asks_accounts(AccountAsk::CancelAdding);
        assert_eq!(went.closed, [name]);
        // The look ended with it, and an answer on its way says nothing any more.
        assert!(window.accounts(named(ticket, "new")).is_nothing());
        assert_eq!(phase(&window), None);
        settles.push(window.now);
    }
    let other = window.asks_accounts(rename("two")).step();
    assert!(window.wakes_within(SECOND / 2).is_nothing());
    let mut next = window.end_step(other, |_| {}, Ok(Stepped::Done));
    for _ in settles {
        let settle = next.step();
        assert!(matches!(settle.step, AccountStep::Settle { .. }));
        next = window.end_step(settle, |_| {}, Ok(Stepped::Done));
    }
    assert!(next.requests.is_empty());
}

#[test]
fn a_folder_nobody_waits_for_or_can_sign_in_to_goes() {
    // Stopped while it was made.
    let (mut window, _) = window();
    let step = window.asks_accounts(AccountAsk::Add).step();
    assert!(window.asks_accounts(AccountAsk::CancelAdding).is_nothing());
    let removes = |went: Went| matches!(&went.requests[..], [AccountRequest::RemoveFolder(name)] if *name == folder("new"));
    let made = || Ok(Stepped::Made(folder("new")));
    assert!(removes(window.end_step(step, |_| {}, made())));

    // No server is there to sign in on.
    let mut window = Window::new();
    window.accounts(AccountChange::Loaded(three()));
    let step = window.asks_accounts(AccountAsk::Add).step();
    assert!(removes(window.end_step(step, |_| {}, made())));
    assert_eq!(phase(&window), None);
}

#[test]
fn only_the_end_of_the_sign_ins_own_shell_stops_it() {
    let (mut window, _) = window();
    let ended = |terminal| Input::SetupTerminal {
        terminal,
        says: SetupSays::Ended,
    };
    let _look = sign_in(&mut window);
    let [first] = window.state.open().setup_terminals[..] else {
        panic!("it has a terminal");
    };
    window.asks_accounts(AccountAsk::CancelAdding);
    let settle = window.wakes_within(SECOND).step();
    window.end_step(settle, |_| {}, Ok(Stepped::Done));
    let _look = sign_in(&mut window);
    window.goes(ended(first));
    assert_eq!(phase(&window), Some(Phase::SigningIn));
    let [second] = window.state.open().setup_terminals[..] else {
        panic!("it has a terminal");
    };
    window.goes(ended(second));
    assert_eq!(phase(&window), None);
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
    for (account, ticket) in checking {
        assert!(window.state.shown_accounts().checks.running());
        let answer = ticket.answer(Ok(Err(CheckFailure::Offline)));
        window.accounts(AccountChange::Checked { account, answer });
    }
    assert!(!window.state.shown_accounts().checks.running());
    let shown = window.state.shown_accounts();
    let two = window.state.claude_accounts().unwrap().get("two").unwrap();
    assert_eq!(shown.checks.failure(two), Some(CheckFailure::Offline));

    // One that the user removed meanwhile says nothing of the one added in its place.
    let mut checking = checks(window.asks_accounts(AccountAsk::Check));
    let remove = AccountAsk::Remove("two".into());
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

/// A page that `tern-server` serves at a loopback address is on a computer it knows nothing of.
#[test]
fn without_a_computer_no_server_is_on_it() {
    let mut window = Window::launched(Launch {
        computer: None,
        ..Launch::plain()
    });
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    let went = window.config_out(server, claude(json!({})));
    let accounts = |request: &Request| matches!(request, Request::Accounts(_));
    assert!(!went.requests.iter().any(accounts));
    assert!(!window.state.is_on_this_computer());
    let shown = window.state.shown_accounts();
    assert!(!shown.local && !shown.loading);
    assert!(window.asks_accounts(AccountAsk::Check).is_nothing());
}

// The window looks every other second, and draws only what is another by that.
#[test]
fn a_look_that_finds_nothing_new_shows_the_same() {
    let (mut window, _) = window();
    window.accounts(AccountChange::LookBegins);
    window.looks("one", Some(Some(identity("one"))));
    let shown = window.state.shown();
    for _ in 0..3 {
        window.now += SECOND / 4;
        assert!(window.accounts(AccountChange::LookBegins).is_nothing());
        assert!(
            window
                .looks("one", Some(Some(identity("one"))))
                .is_nothing()
        );
    }
    assert!(window.state.shown() == shown);
    let went = window.looks("one", Some(Some(identity("four"))));
    assert!(matches!(
        &went.requests[..],
        [AccountRequest::Save(Save::List(_))]
    ));
    assert!(window.state.shown() != shown);
    // Signed in to another account, the default home has none of the one before.
    let list = window.state.claude_accounts().unwrap();
    assert_eq!(list.get("one").unwrap().home, Home::SignedOut);
}
