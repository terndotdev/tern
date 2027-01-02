//! Signing in again where Claude runs: the account the server finds signed out, and the
//! sign-in that keeps its folder, its name and its place.

use tern_providers::claude_accounts::{AccountError, Home, ShownName};
use tern_providers::claude_add::Phase;

use super::super::super::{AccountAsk, AccountChange, AccountStep, SetupSays, Stepped};
use super::accounts::{SECOND, folder, homes, rechecked, switch, window};
use super::*;

const CLAUDE: &str = "claudeAgent";

/// The config of a server that finds Claude `auth` in the home `home`.
fn claude(home: Option<&str>, auth: &str) -> Value {
    json!({
        "providers": [{
            "instanceId": CLAUDE, "driver": CLAUDE, "enabled": true, "installed": true,
            "status": "ready", "models": [], "auth": { "status": auth }
        }],
        "settings": { "providerInstances": {
            CLAUDE: { "driver": CLAUDE, "config": { "homePath": home } }
        } }
    })
}

fn signed_out(window: &Window) -> Option<String> {
    window.state.shown_accounts().signed_out
}

/// Switches to `two`, whose folder is tern's, and gives that folder's path once the server
/// shows it.
fn switch_to_two(window: &mut Window, home: ServerId, auth: &str) -> String {
    let step = window.asks_accounts(switch("two")).step();
    let ready = Stepped::Ready(Home::Profile {
        folder: folder("two"),
    });
    let went = window.end_step(step, |_| {}, Ok(ready));
    let path = homes(&went).into_iter().find_map(|(_, path)| path);
    let path = path.unwrap().to_owned();
    // The server still tells of the folder that was left.
    window.config(home, claude(None, "unauthenticated"));
    assert_eq!(signed_out(window), None);
    window.config(home, claude(Some(&path), auth));
    window.accounts(AccountChange::LookBegins);
    window.looks("two", None);
    path
}

/// Has the user sign in again on the card of Claude Code, and gives what its terminal runs.
fn sign_in(window: &mut Window) -> String {
    let instance = CLAUDE.to_owned();
    // No folder is made for it.
    let went = window.asks_accounts(AccountAsk::SignInHere { instance });
    assert!(went.is_nothing());
    let adding = window.state.shown_adding().unwrap();
    assert!(adding.here);
    assert_eq!(adding.phase, Phase::SigningIn);
    let [id] = window.state.open().setup_terminals[..] else {
        panic!("it has a terminal");
    };
    let terminal = window.state.setup_terminal(id).unwrap();
    assert_eq!(terminal.instance, CLAUDE);
    terminal.command.clone()
}

/// The shell ends, as it does by itself once the user signed in.
fn shell_ends(window: &mut Window) {
    let [terminal] = window.state.open().setup_terminals[..] else {
        panic!("it has a terminal");
    };
    let says = SetupSays::Ended;
    window.goes(Input::SetupTerminal { terminal, says });
    assert!(window.state.shown_adding().is_none());
}

// The card said that Claude was signed out, and the account under it that it was in use.
#[test]
fn the_account_in_use_is_signed_out_when_the_server_finds_it_so() {
    let (mut window, [home, _, away]) = window();
    assert_eq!(signed_out(&window), None);
    window.config(home, claude(None, "unauthenticated"));
    // Its folder goes on naming it.
    assert_eq!(window.state.claude_signed_in(), Some("one"));
    assert_eq!(signed_out(&window).as_deref(), Some("one"));
    window.config(home, claude(None, "authenticated"));
    assert_eq!(signed_out(&window), None);

    // After a switch, only of the folder that Claude was moved to.
    switch_to_two(&mut window, home, "unauthenticated");
    assert_eq!(signed_out(&window).as_deref(), Some("two"));

    // A server elsewhere says nothing of the accounts here.
    window.config(away, claude(None, "unauthenticated"));
    window.take(Input::ServerShown(key(AWAY)));
    assert_eq!(signed_out(&window), None);
}

// The card's sign-in made a new folder, which went again as the account was kept already.
#[test]
fn signing_in_again_in_the_default_home_changes_nothing_of_the_account() {
    let (mut window, [home, beside, _]) = window();
    window.config(home, claude(None, "unauthenticated"));
    let before = window.state.claude_accounts().unwrap().clone();
    assert_eq!(sign_in(&mut window), "claude auth login && exit");
    let again = window.state.shown_adding().unwrap().again.unwrap();
    assert_eq!(again.text, "one@example.invalid");

    shell_ends(&mut window);
    let went = window.wakes_within(SECOND);
    assert_eq!(rechecked(&went), [home, beside]);
    assert_eq!(went.requests.len(), 2);
    assert!(window.state.claude_accounts() == Some(&before));
    assert_eq!(window.error(), None);
}

#[test]
fn stopping_it_looks_at_the_sign_in_too_and_keeps_the_folder() {
    let (mut window, [home, beside, _]) = window();
    sign_in(&mut window);
    let went = window.asks_accounts(AccountAsk::CancelAdding);
    assert!(went.requests.is_empty());
    assert!(window.state.shown_adding().is_none());
    let went = window.wakes_within(SECOND);
    assert_eq!(rechecked(&went), [home, beside]);
    assert_eq!(went.requests.len(), 2);
}

#[test]
fn another_account_is_not_taken_for_the_one_whose_folder_it_is() {
    let (mut window, [home, ..]) = window();
    let path = switch_to_two(&mut window, home, "unauthenticated");
    let other = ShownName {
        text: "other@example.invalid".into(),
        email: true,
    };
    let another = AccountError::SignedInToAnother { other };
    for result in [Ok(Stepped::Done), Err(another)] {
        assert!(sign_in(&mut window).contains(&path));
        shell_ends(&mut window);
        let step = window.wakes_within(SECOND).step();
        let AccountStep::KeepAccountIn {
            folder: kept,
            account,
            ..
        } = &step.step
        else {
            panic!("its folder is looked at");
        };
        assert_eq!((kept, account.as_str()), (&folder("two"), "two"));
        let error = result.as_ref().err().cloned();
        let went = window.end_step(step, |_| {}, result);
        assert!(rechecked(&went).contains(&home));
        assert_eq!(window.error(), error);
        // Claude runs there, so the account goes on with it.
        let list = window.state.claude_accounts().unwrap();
        assert_eq!(list.get("two").unwrap().folder(), Some(&*folder("two")));
    }
}

#[test]
fn only_a_server_here_signs_in_and_one_sign_in_at_a_time() {
    let (mut window, _) = window();
    let ask = || AccountAsk::SignInHere {
        instance: CLAUDE.into(),
    };
    window.take(Input::ServerShown(key(AWAY)));
    window.asks_accounts(ask());
    assert!(window.state.shown_adding().is_none());

    window.take(Input::ServerShown(key(HOME)));
    sign_in(&mut window);
    let open = window.state.open().setup_terminals;
    window.asks_accounts(ask());
    window.asks_accounts(AccountAsk::Add);
    assert!(window.state.open().setup_terminals == open);
}
