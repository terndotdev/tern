//! Adding a Claude account from the app: when the sign-in counts as done,
//! and what tern asks then.
//!
//! tern makes a new Claude Code config folder for the account
//! ([`crate::claude_folders`]) and runs Claude Code's own `claude auth login`
//! with it, in a terminal on the server, as upstream's onboarding runs it.
//! The sign-in is done when the folder's `.claude.json` names an account.
//! Claude keeps running in the folder it had meanwhile, so tern then asks
//! whether to switch to the new account. The design is in
//! `docs/accounts.md`.

use std::path::Path;

use tern_protocol::server::ServerConfig;

use crate::claude_folders;
use crate::claude_homes;
use crate::provider_settings::{self, Service};
use crate::shell::Shell;

/// The thread the sign-in terminal belongs to on the server, the one
/// upstream's onboarding opens its sign-in terminal under.
pub const TERMINAL_THREAD: &str = "onboarding-agent-setup";

/// What the terminal runs to sign the account folder `folder` in, with the
/// binary of the server whose settings are `config`, once it sent them.
pub fn sign_in_command(config: Option<&ServerConfig>, folder: &Path) -> Option<String> {
    let shell = Shell::of(config.and_then(|config| config.environment.as_ref()));
    let binary = config.and_then(claude_homes::binary);
    let login = provider_settings::login_command(Service::Claude, binary.as_deref(), shell)?;
    Some(claude_folders::in_own_folder(folder, &login, shell))
}

/// Where adding an account is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Making the account's folder.
    Preparing,
    /// `claude auth login` runs in the terminal, waiting for the browser.
    SigningIn,
    /// The folder names `added`, which tern is keeping.
    Keeping { added: String },
    /// tern keeps `added`; it asks whether to switch to it.
    Finished { added: String },
}

/// What the user answers when the sign-in is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Switch Claude to the account just added.
    Switch,
    /// Keep Claude on the account it runs with.
    Stay,
}

/// Adding a Claude account, from the click to the user's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddClaude {
    /// The account the user asked to sign in to again, when they did.
    again: Option<String>,
    /// The folder the sign-in runs in, once made.
    folder: Option<String>,
    phase: Phase,
}

impl AddClaude {
    /// Starts adding, or signing in again to account `again`.
    pub fn start(again: Option<&str>) -> Self {
        Self {
            again: again.map(str::to_owned),
            folder: None,
            phase: Phase::Preparing,
        }
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// The account the user asked to sign in to again.
    pub fn again(&self) -> Option<&str> {
        self.again.as_deref()
    }

    /// The folder the sign-in runs in.
    pub fn folder(&self) -> Option<&str> {
        self.folder.as_deref()
    }

    /// The folder is made: the sign-in starts in it.
    pub fn prepared(&mut self, folder: String) {
        if self.phase == Phase::Preparing {
            self.folder = Some(folder);
            self.phase = Phase::SigningIn;
        }
    }

    /// Takes in the account the folder's `.claude.json` names now, and
    /// returns it once it names one, which tern then keeps.
    pub fn signed_in(&mut self, now: Option<&str>) -> Option<String> {
        if self.phase != Phase::SigningIn {
            return None;
        }
        let added = now?.to_owned();
        self.phase = Phase::Keeping {
            added: added.clone(),
        };
        Some(added)
    }

    /// tern kept the account the sign-in added.
    pub fn kept(&mut self) {
        if let Phase::Keeping { added } = &self.phase {
            self.phase = Phase::Finished {
                added: added.clone(),
            };
        }
    }

    /// Stops adding, and returns the folder to settle: kept when it names an
    /// account by then, else removed. `None` while it is still being made,
    /// since it goes once made, and once it named an account, since that one
    /// is being kept.
    pub fn cancelled(self) -> Option<String> {
        self.folder.filter(|_| self.phase == Phase::SigningIn)
    }

    /// Whether the finish asks to switch: Claude runs with another account
    /// than the one added, `active`.
    pub fn can_switch(&self, active: Option<&str>) -> bool {
        match &self.phase {
            Phase::Finished { added } => active != Some(added.as_str()),
            _ => false,
        }
    }

    /// Ends with the user's answer, with `active` in use. Returns the
    /// account to switch to, if Claude is not on it already.
    pub fn choose(self, choice: Choice, active: Option<&str>) -> Option<String> {
        if choice == Choice::Stay || !self.can_switch(active) {
            return None;
        }
        match self.phase {
            Phase::Finished { added } => Some(added),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_in_once_the_folder_is_made_and_ends_when_it_names_an_account() {
        let mut add = AddClaude::start(None);
        assert_eq!(add.phase(), &Phase::Preparing);
        // Nothing to watch before the folder.
        assert_eq!(add.signed_in(Some("b")), None);
        add.prepared("account-1".into());
        assert_eq!(add.folder(), Some("account-1"));
        assert_eq!(add.phase(), &Phase::SigningIn);
        assert_eq!(add.signed_in(None), None);
        assert_eq!(add.signed_in(Some("b")), Some("b".into()));
        assert_eq!(add.phase(), &Phase::Keeping { added: "b".into() });
        // Once named, later changes are not the sign-in's.
        assert_eq!(add.signed_in(Some("c")), None);
        assert!(!add.can_switch(Some("a")), "not kept yet");
        add.kept();
        assert_eq!(add.phase(), &Phase::Finished { added: "b".into() });
    }

    #[test]
    fn cancelling_settles_only_a_folder_still_signing_in() {
        let mut add = AddClaude::start(None);
        assert_eq!(add.clone().cancelled(), None);
        add.prepared("account-1".into());
        assert_eq!(add.clone().cancelled(), Some("account-1".into()));
        add.signed_in(Some("b"));
        assert_eq!(add.clone().cancelled(), None);
        add.kept();
        assert_eq!(add.cancelled(), None);
    }

    #[test]
    fn the_answer_says_whether_claude_switches() {
        let finished = || {
            let mut add = AddClaude::start(Some("b"));
            add.prepared("account-1".into());
            add.signed_in(Some("b"));
            add.kept();
            add
        };
        assert_eq!(finished().again(), Some("b"));
        assert!(finished().can_switch(Some("a")));
        assert_eq!(
            finished().choose(Choice::Switch, Some("a")),
            Some("b".into())
        );
        assert_eq!(finished().choose(Choice::Stay, Some("a")), None);
        // Already on it, as with no other account in use.
        assert!(!finished().can_switch(Some("b")));
        assert_eq!(finished().choose(Choice::Switch, Some("b")), None);
        assert_eq!(finished().choose(Choice::Switch, None), Some("b".into()));
    }
}
