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
use crate::claude_homes::{self, Homes};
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

/// What the terminal runs to sign in again where `instance` of `config` runs
/// Claude, after which its shell ends.
///
/// The folder may name the account all along, so only the end of the shell
/// says that the user signed in. An instance with no home of its own gets no
/// `CLAUDE_CONFIG_DIR`: Claude Code takes `~/.claude` named there for another
/// folder than the one it uses by itself, with another sign-in.
pub fn sign_in_here_command(
    config: &ServerConfig,
    homes: &Homes,
    instance: &str,
) -> Option<String> {
    let shell = Shell::of(config.environment.as_ref());
    let binary = claude_homes::binary_of(config, instance);
    let login = provider_settings::login_command(Service::Claude, binary.as_deref(), shell)?;
    let login = match claude_homes::home_of(config, instance) {
        None => login,
        Some(path) => {
            let folder = claude_folders::expand(&path, &homes.home);
            if homes.profile(&path).is_some() {
                claude_folders::in_own_folder(&folder, &login, shell)
            } else {
                claude_folders::in_folder(&folder, &login, shell)
            }
        }
    };
    Some(shell.then_exit(&login))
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
    /// Whether it runs where Claude does, which needs no folder.
    here: bool,
    phase: Phase,
}

impl AddClaude {
    /// Starts adding, or signing in again to account `again`.
    pub fn start(again: Option<&str>) -> Self {
        Self {
            again: again.map(str::to_owned),
            folder: None,
            here: false,
            phase: Phase::Preparing,
        }
    }

    /// Starts signing in again where Claude runs, which was signed in to
    /// `account`, if tern knows which. It ends with the sign-in's shell.
    pub fn here(account: Option<&str>) -> Self {
        Self {
            here: true,
            phase: Phase::SigningIn,
            ..Self::start(account)
        }
    }

    pub fn is_here(&self) -> bool {
        self.here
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
    /// since it goes once made, once it named an account, since that one is
    /// being kept, and where Claude runs, whose folder stays.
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
    use serde_json::json;

    use super::*;

    #[test]
    fn signing_in_again_runs_in_the_folder_claude_runs_in_and_ends_the_shell() {
        let config = |os: &str, home: Option<&str>| -> ServerConfig {
            serde_json::from_value(json!({
                "environment": { "environmentId": "e", "platform": { "os": os } },
                "providers": [],
                "settings": { "providerInstances": {
                    "claudeAgent": { "driver": "claudeAgent", "config": { "homePath": home } },
                    "work": { "driver": "claudeAgent", "config": {
                        "homePath": "/work", "binaryPath": "/bin/other" } }
                } }
            }))
            .unwrap()
        };
        let homes = Homes {
            home: "/me".into(),
            profiles: Some("/me/tern/claude-profiles".into()),
            ..Homes::default()
        };
        let command = |config: &ServerConfig, instance: &str| {
            sign_in_here_command(config, &homes, instance).unwrap()
        };
        // Claude Code finds its own folder itself.
        let own = config("darwin", None);
        assert_eq!(command(&own, "claudeAgent"), "claude auth login && exit");
        assert_eq!(
            command(&config("windows", None), "claudeAgent"),
            "claude auth login; if ($LASTEXITCODE -eq 0) { exit }"
        );
        assert_eq!(
            command(&own, "work"),
            "CLAUDE_CONFIG_DIR='/work' /bin/other auth login && exit"
        );
        let folder = "/me/tern/claude-profiles/account-1";
        assert_eq!(
            command(&config("darwin", Some(folder)), "claudeAgent"),
            format!(
                "CLAUDE_CONFIG_DIR='{folder}' ANTHROPIC_CONFIG_DIR='{folder}' \
                 claude auth login && exit"
            )
        );
    }

    #[test]
    fn signing_in_where_claude_runs_has_no_folder_to_settle() {
        let here = AddClaude::here(Some("a"));
        assert!(here.is_here());
        assert_eq!(here.phase(), &Phase::SigningIn);
        assert_eq!((here.again(), here.folder()), (Some("a"), None));
        assert_eq!(here.cancelled(), None);
    }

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
