//! Which Claude instances of a server run in the accounts' homes, so a
//! switch moves them: in the default home, as the user set it, or in a
//! folder tern made for an account (`crate::claude_folders`). An instance
//! with a home, or a sign-in, of its own is left alone.

use std::ffi::OsString;
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use tern_protocol::server::{AuthStatus, ServerConfig, ServerProvider};
use tern_protocol::shell::ThreadShell;

use crate::claude_accounts::{Account, AccountError, Accounts, Home};
use crate::claude_folders as folders;
use crate::claude_sign_in;
use crate::provider_settings::{self, Service};

/// Where the Claude homes are on this Mac.
#[derive(Debug, Clone, Default)]
pub struct Homes {
    /// The user's home folder.
    pub home: PathBuf,
    /// The folder of tern's account folders.
    pub profiles: Option<PathBuf>,
    /// The home the user set for the default account, `None` for Claude
    /// Code's own.
    pub default_home: Option<String>,
    /// `CLAUDE_CONFIG_DIR` as tern was started with it, which the server
    /// inherits.
    pub config_dir: Option<OsString>,
}

/// The config files the sign-in watch reads: the folder Claude runs with,
/// and the default home.
#[derive(Debug, Clone, PartialEq)]
pub struct Watched {
    pub in_use: PathBuf,
    pub default: PathBuf,
}

/// How long tern takes the home it wrote as the one in use before the
/// server's settings show it, after which the server's settings win.
const WRITTEN_FOR: SignedDuration = SignedDuration::from_secs(30);

/// The home tern wrote to the Claude instances on this Mac for a switch,
/// until their settings show it.
#[derive(Debug, Default)]
pub struct HomeWritten(Option<(Option<String>, Timestamp)>);

impl HomeWritten {
    /// Notes that tern wrote `home_path` at `now`, `None` for the
    /// instance's own home.
    pub fn wrote(&mut self, home_path: Option<String>, now: Timestamp) {
        let home_path = home_path.filter(|path| !path.is_empty());
        self.0 = Some((home_path, now));
    }

    /// The home Claude runs with at `now`, `None` for the instance's own:
    /// the one tern wrote, until `server` shows it, else `server`'s, else
    /// `last`, the one tern last saw. `server` is `None` while no server on
    /// this Mac has sent its settings.
    pub fn in_use(
        &mut self,
        server: Option<Option<String>>,
        last: Option<&str>,
        now: Timestamp,
    ) -> Option<String> {
        if let Some((written, at)) = &self.0 {
            let shown = server.as_ref() == Some(written);
            if !shown && now.duration_since(*at) < WRITTEN_FOR {
                return written.clone();
            }
            self.0 = None;
        }
        server.unwrap_or_else(|| last.map(str::to_owned))
    }

    /// Whether the server's settings may still show the home from before.
    pub fn waits(&self) -> bool {
        self.0.is_some()
    }
}

impl Homes {
    /// The account folder `home_path` names, when it names one tern made.
    pub fn profile(&self, home_path: &str) -> Option<String> {
        folders::profile_of(home_path, &self.home, self.profiles.as_deref()?)
    }

    /// Whether a Claude instance saved as `saved` runs in the accounts'
    /// homes, so switching moves it: in the default home, as the user set
    /// it, or in a folder tern made. An instance with a home of its own, or
    /// one its environment sets, keeps it.
    fn follows(&self, saved: Option<&serde_json::Value>) -> bool {
        let environment = saved.is_some_and(|saved| {
            saved["environment"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|variable| {
                    matches!(
                        variable["name"].as_str(),
                        Some("HOME" | "CLAUDE_CONFIG_DIR" | "CLAUDE_SECURESTORAGE_CONFIG_DIR")
                    )
                })
        });
        if environment {
            return false;
        }
        match provider_settings::home_path(saved) {
            None => self.default_home.is_none(),
            Some(path) => {
                self.profile(&path).is_some()
                    || self.default_home.as_deref().map(str::trim) == Some(path.as_str())
            }
        }
    }

    /// Takes in `home_path`, the home a server on this Mac runs the original
    /// instance in: the one in use, and the user's own unless it is a folder
    /// tern made, which tern goes back to for the default account. Returns
    /// whether `accounts` changed.
    pub fn home_seen(&self, accounts: &mut Accounts, home_path: Option<String>) -> bool {
        let mut changed = false;
        let own = home_path
            .as_deref()
            .is_none_or(|path| self.profile(path).is_none());
        if own && accounts.default_home != home_path {
            accounts.default_home.clone_from(&home_path);
            changed = true;
        }
        if accounts.home_in_use != home_path {
            accounts.home_in_use = home_path;
            changed = true;
        }
        changed
    }

    /// The default home's folder, which account folders share from.
    pub fn default_dir(&self) -> PathBuf {
        folders::default_home(
            &self.home,
            self.default_home.as_deref(),
            self.config_dir.as_deref(),
        )
    }

    /// The default home's `.claude.json`.
    fn default_config(&self) -> PathBuf {
        folders::default_config(
            &self.home,
            self.default_home.as_deref(),
            self.config_dir.as_deref(),
        )
    }

    /// The `.claude.json` Claude runs with when the instance's home is
    /// `home_path`.
    pub fn config_for(&self, home_path: Option<&str>) -> PathBuf {
        match home_path.map(str::trim).filter(|path| !path.is_empty()) {
            None => claude_sign_in::config_path(&self.home, self.config_dir.as_deref()),
            Some(path) => folders::expand(path, &self.home).join(".claude.json"),
        }
    }

    /// The account whose home `home_path` is, as an instance is saved with
    /// it, `None` for its own.
    pub fn account_in<'a>(
        &self,
        accounts: &'a Accounts,
        home_path: Option<&str>,
    ) -> Option<&'a Account> {
        let folder = home_path.and_then(|path| self.profile(path));
        let home = folder.map_or(Home::Default, |folder| Home::Profile { folder });
        let mut accounts = accounts.accounts.iter();
        accounts.find(|account| account.home == home)
    }

    /// Whether the server of `config` finds the original Claude instance
    /// signed out in the accounts' homes, whatever its `.claude.json` names:
    /// that goes on naming the account whose sign-in expired.
    pub fn finds_signed_out(&self, config: &ServerConfig) -> bool {
        let instance = Service::Claude.default_instance();
        provider_settings::provider(&config.providers, instance).is_some_and(|provider| {
            let auth = provider.auth.as_ref().map(|auth| auth.status);
            provider.enabled
                && is_claude_provider(provider)
                && auth == Some(AuthStatus::Unauthenticated)
                && self.shares_sign_in(provider, config)
        })
    }

    /// The config files to watch while Claude runs with `home_path`.
    pub fn watched(&self, home_path: Option<&str>) -> Watched {
        Watched {
            in_use: self.config_for(home_path),
            default: self.default_config(),
        }
    }

    /// The home to write for an account in `home`.
    pub fn home_path(&self, home: &Home) -> Result<Option<String>, AccountError> {
        match home {
            Home::Default => Ok(self.default_home.clone()),
            Home::Profile { folder } => Ok(Some(
                folders::profile_path(self.profiles.as_deref(), folder)?
                    .to_string_lossy()
                    .into_owned(),
            )),
            Home::SignedOut => Err(AccountError::NeedsSignIn),
        }
    }

    /// Whether `provider`, a Claude instance of `config`, runs in the
    /// accounts' homes with their sign-in, so a switch moves it.
    pub fn shares_sign_in(&self, provider: &ServerProvider, config: &ServerConfig) -> bool {
        let saved = config
            .settings
            .provider_instances
            .get(&provider.instance_id);
        self.follows(saved)
            && !matches!(
                provider.auth.as_ref().and_then(|auth| auth.kind.as_deref()),
                Some("apiKey" | "bedrock" | "customEndpoint")
            )
    }

    /// Whether `thread` runs on a Claude instance a switch moves.
    pub fn moves(&self, thread: &ThreadShell, config: Option<&ServerConfig>) -> bool {
        config.is_some_and(|config| {
            claude_provider(thread, config)
                .is_some_and(|provider| self.shares_sign_in(provider, config))
        })
    }

    /// The Claude instances of `config` a switch moves.
    pub fn instances<'a>(
        &'a self,
        config: &'a ServerConfig,
    ) -> impl Iterator<Item = &'a ServerProvider> {
        config.providers.iter().filter(|provider| {
            is_claude_provider(provider) && self.shares_sign_in(provider, config)
        })
    }

    /// The Claude instance whose settings the accounts are checked with: one
    /// that runs in the accounts' homes, the original first.
    pub fn checking_instance(&self, config: &ServerConfig) -> Option<String> {
        let checks = |provider: &&ServerProvider| {
            let saved = config
                .settings
                .provider_instances
                .get(&provider.instance_id);
            is_claude_provider(provider) && provider.enabled && self.follows(saved)
        };
        provider_settings::provider(&config.providers, Service::Claude.default_instance())
            .filter(checks)
            .or_else(|| config.providers.iter().find(checks))
            .map(|provider| provider.instance_id.clone())
    }

    /// The original Claude instance of `config`, when the server reports
    /// that it is signed in to `in_use`, the account Claude runs with. An
    /// email two accounts have does not say which of them it is.
    pub fn signed_in_provider<'a>(
        &self,
        accounts: &Accounts,
        in_use: &str,
        config: &'a ServerConfig,
    ) -> Option<&'a ServerProvider> {
        let email = accounts.get(in_use)?.email.as_deref()?;
        let same = |other: &str| other.eq_ignore_ascii_case(email);
        if accounts
            .accounts
            .iter()
            .any(|account| account.id != in_use && account.email.as_deref().is_some_and(same))
        {
            return None;
        }
        let instance = Service::Claude.default_instance();
        let provider = provider_settings::provider(&config.providers, instance)?;
        let auth = provider.auth.as_ref()?;
        (provider.enabled
            && is_claude_provider(provider)
            && auth.status == AuthStatus::Authenticated
            && auth.email.as_deref().is_some_and(same)
            && self.shares_sign_in(provider, config))
        .then_some(provider)
    }

    /// The plan the server reads for the account in use.
    pub fn plan_in_use(&self, config: &ServerConfig) -> Option<String> {
        provider_settings::provider(&config.providers, Service::Claude.default_instance())
            .filter(|provider| self.shares_sign_in(provider, config))
            .and_then(|provider| provider.auth.as_ref())
            .filter(|auth| auth.status == AuthStatus::Authenticated)
            .and_then(|auth| auth.kind.clone())
    }
}

/// The home the original Claude instance of `config` is saved with, `None`
/// for its own.
pub fn saved_home(config: &ServerConfig) -> Option<String> {
    home_of(config, Service::Claude.default_instance())
}

/// [`saved_home`] for `instance`.
pub fn home_of(config: &ServerConfig, instance: &str) -> Option<String> {
    provider_settings::home_path(config.settings.provider_instances.get(instance))
}

/// The Claude Code binary of the original instance of `config`: the one the
/// user set, else the one the server found.
pub fn binary(config: &ServerConfig) -> Option<String> {
    binary_of(config, Service::Claude.default_instance())
}

/// [`binary`] for `instance`.
pub fn binary_of(config: &ServerConfig, instance: &str) -> Option<String> {
    provider_settings::run_binary(
        config.settings.provider_instances.get(instance),
        provider_settings::provider(&config.providers, instance),
    )
}

fn is_claude_provider(provider: &ServerProvider) -> bool {
    provider.driver.as_deref() == Some(Service::Claude.driver())
}

fn claude_provider<'a>(
    thread: &ThreadShell,
    config: &'a ServerConfig,
) -> Option<&'a ServerProvider> {
    let instance = thread
        .provider_instance_id
        .as_deref()
        .or_else(|| thread.model_selection.0.get("instanceId")?.as_str())?;
    provider_settings::provider(&config.providers, instance)
        .filter(|provider| is_claude_provider(provider))
}

/// Whether `thread` runs on a Claude provider of `config`.
pub fn is_claude(thread: &ThreadShell, config: Option<&ServerConfig>) -> bool {
    config.is_some_and(|config| claude_provider(thread, config).is_some())
}

/// The Claude providers of `config`.
pub fn providers(config: &ServerConfig) -> impl Iterator<Item = &ServerProvider> {
    let providers = config.providers.iter();
    providers.filter(|provider| is_claude_provider(provider))
}

/// The Claude providers of `config` that sent limits.
pub fn with_limits(config: &ServerConfig) -> impl Iterator<Item = &ServerProvider> {
    config
        .providers
        .iter()
        .filter(|provider| is_claude_provider(provider) && provider.usage_limits.is_some())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::claude_accounts::Identity;

    fn homes(default_home: Option<&str>) -> Homes {
        Homes {
            home: "/Users/me".into(),
            profiles: Some("/Users/me/tern/claude-profiles".into()),
            default_home: default_home.map(str::to_owned),
            config_dir: None,
        }
    }

    /// Claude instances with their saved settings and sign-ins, the first
    /// named as the server names its own, beside a Codex one.
    fn config(instances: &[(&str, Value, Value)]) -> ServerConfig {
        let provider = |id: &str, driver: &str, auth: &Value| {
            json!({ "instanceId": id, "driver": driver, "enabled": true, "installed": true,
                    "status": "ready", "auth": auth, "models": [] })
        };
        let mut providers = vec![provider("codex", "codex", &json!(null))];
        providers.extend(
            instances
                .iter()
                .map(|(id, _, auth)| provider(id, "claudeAgent", auth)),
        );
        let saved: serde_json::Map<_, _> = instances
            .iter()
            .map(|(id, saved, _)| ((*id).to_owned(), saved.clone()))
            .collect();
        serde_json::from_value(json!({
            "providers": providers, "settings": { "providerInstances": saved }
        }))
        .unwrap()
    }

    fn in_home(path: &str) -> Value {
        json!({ "driver": "claudeAgent", "config": { "homePath": path } })
    }

    fn signed_in(email: &str) -> Value {
        json!({ "status": "authenticated", "type": "max", "email": email })
    }

    #[test]
    fn a_switch_moves_only_the_instances_in_the_accounts_homes() {
        let none = json!(null);
        let config = config(&[
            ("claudeAgent", json!({}), none.clone()),
            (
                "in-a-folder",
                in_home("~/tern/claude-profiles/account-1"),
                none.clone(),
            ),
            ("own-home", in_home("/Users/me/work"), none.clone()),
            (
                "own-environment",
                json!({ "environment": [{ "name": "CLAUDE_CONFIG_DIR", "value": "/x" }] }),
                none,
            ),
            (
                "own-key",
                json!({}),
                json!({ "status": "authenticated", "type": "apiKey" }),
            ),
        ]);
        let moved = |homes: Homes| -> Vec<String> {
            homes
                .instances(&config)
                .map(|provider| provider.instance_id.clone())
                .collect()
        };
        assert_eq!(moved(homes(None)), ["claudeAgent", "in-a-folder"]);
        // The user's own default home takes the place of Claude Code's.
        assert_eq!(
            moved(homes(Some(" /Users/me/work "))),
            ["in-a-folder", "own-home"]
        );
    }

    #[test]
    fn claude_is_found_signed_out_only_in_the_accounts_homes() {
        let signed_out = || json!({ "status": "unauthenticated" });
        let found = |saved: Value, auth: Value| {
            homes(None).finds_signed_out(&config(&[("claudeAgent", saved, auth)]))
        };
        assert!(found(json!({}), signed_out()));
        assert!(found(
            in_home("~/tern/claude-profiles/account-1"),
            signed_out()
        ));
        assert!(!found(in_home("/Users/me/work"), signed_out()));
        assert!(!found(json!({}), signed_in("me@example.com")));
        // Not checked yet.
        assert!(!found(json!({}), json!({ "status": "unknown" })));
        assert!(!found(json!({}), json!(null)));
    }

    #[test]
    fn a_home_is_the_account_that_was_signed_in_to_it() {
        let identity = |id: &str| Identity {
            id: id.to_owned(),
            email: None,
            organization: None,
        };
        let mut accounts = Accounts::default();
        accounts.add_in_folder(&identity("b"), "account-b");
        let found = |accounts: &Accounts, path: Option<&str>| {
            let account = homes(None).account_in(accounts, path)?.id.clone();
            Some(account)
        };
        assert_eq!(found(&accounts, None), None);
        accounts.default_signed_in(Some(&identity("a")));
        assert_eq!(found(&accounts, None).as_deref(), Some("a"));
        let path = |name| format!("/Users/me/tern/claude-profiles/{name}");
        let of = |name| found(&accounts, Some(&path(name)));
        assert_eq!(of("account-b").as_deref(), Some("b"));
        assert_eq!(of("account-gone"), None);
    }

    #[test]
    fn a_home_tern_wrote_is_in_use_until_the_server_shows_it() {
        let at = |seconds| Timestamp::UNIX_EPOCH + SignedDuration::from_secs(seconds);
        let home = |path: &str| Some(path.to_owned());
        let mut written = HomeWritten::default();
        // Nothing written: the server's, or the one last seen before it
        // sends its settings.
        assert_eq!(written.in_use(Some(None), Some("/last"), at(0)), None);
        assert_eq!(written.in_use(None, Some("/last"), at(0)), home("/last"));
        written.wrote(home("/new"), at(0));
        assert_eq!(
            written.in_use(Some(home("/old")), None, at(29)),
            home("/new")
        );
        assert!(written.waits());
        // Shown, a later change on the server counts at once.
        assert_eq!(
            written.in_use(Some(home("/new")), None, at(29)),
            home("/new")
        );
        assert!(!written.waits());
        assert_eq!(
            written.in_use(Some(home("/old")), None, at(29)),
            home("/old")
        );
        // Never shown, the server wins in the end.
        written.wrote(None, at(100));
        assert_eq!(written.in_use(Some(home("/old")), None, at(129)), None);
        assert_eq!(
            written.in_use(Some(home("/old")), None, at(130)),
            home("/old")
        );
    }

    #[test]
    fn a_folder_tern_made_never_becomes_the_default_home() {
        let homes = homes(None);
        let mut accounts = Accounts::default();
        let own = Some("/Users/me/work".to_owned());
        let made = Some("/Users/me/tern/claude-profiles/account-1".to_owned());
        assert!(homes.home_seen(&mut accounts, own.clone()));
        assert!(!homes.home_seen(&mut accounts, own.clone()));
        assert!(homes.home_seen(&mut accounts, made.clone()));
        assert_eq!((accounts.default_home, accounts.home_in_use), (own, made));
    }

    #[test]
    fn the_provider_in_use_is_known_by_an_email_only_one_account_has() {
        let accounts = |emails: &[(&str, &str)]| {
            let mut accounts = Accounts::default();
            for (id, email) in emails {
                let identity = Identity {
                    id: (*id).to_owned(),
                    email: Some((*email).to_owned()),
                    organization: None,
                };
                accounts.add_in_folder(&identity, &format!("account-{id}"));
            }
            accounts
        };
        let config = config(&[("claudeAgent", json!({}), signed_in("Me@example.com"))]);
        let homes = homes(None);
        let found = |accounts: &Accounts, in_use: &str| {
            homes
                .signed_in_provider(accounts, in_use, &config)
                .is_some()
        };
        let one = accounts(&[("a", "me@example.com"), ("b", "other@example.com")]);
        assert!(found(&one, "a"));
        assert!(!found(&one, "b"), "the server names another account");
        assert!(!found(&one, "gone"));
        // The same email in two organizations.
        let two = accounts(&[("a", "me@example.com"), ("b", "ME@example.com")]);
        assert!(!found(&two, "a"));
    }
}
