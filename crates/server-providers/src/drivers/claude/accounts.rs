//! Reading the usage limits of a Claude account not in use (`docs/accounts.md`, "Checking the
//! other accounts"): the probe Claude's checks run, with Claude Code in the folder that account
//! is signed in to, so Claude Code itself asks with its own sign-in.
//!
//! - **Which folders** ([`AccountHomes`]). Only a folder tern made under `claude-profiles`, or
//!   the instance's own home: a client names the folder, and Claude Code must not be started in
//!   another.
//! - **To the end** ([`read`]). Claude Code may be renewing the folder's sign-in, and the new
//!   refresh token works once, so nothing stops it on the way: not the caller going, nor
//!   [`ANSWER_WAIT`], which only bounds how long the caller waits.
//! - **Alone** ([`Homes`]). One probe per folder at a time, and none while a turn runs there.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_claude::homes::Homes;
use tern_server_claude::pipe::{ClaudeSdk, Probe, SdkError};
use tern_server_provider::instance_environment::expand_home_path;
use tokio::time::Instant;

use super::{Settings, probe, status, usage};

/// How long a caller waits for the answer. A probe that takes longer goes on without it.
pub const ANSWER_WAIT: Duration = Duration::from_secs(60);

/// The folder in tern's that holds the accounts' folders (`claude_folders::PROFILES` in
/// `tern-providers`).
const PROFILES: &str = "claude-profiles";
/// The list of accounts in tern's folder, which the app keeps.
const ACCOUNTS: &str = "claude-accounts.json";

/// The variables that sign Claude Code in whatever its folder says. With one, every folder would
/// read the same account's limits.
const SIGN_IN_VARIABLES: [&str; 3] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
];

/// Why an account's limits were not read. Claude Code's own words stay out of it, since they
/// may hold private text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    SignedOut,
    Offline,
    RateLimited,
    /// Claude Code answered without limits, did not answer, or did not run.
    Unavailable,
    /// A turn runs in the folder.
    TurnRunning,
}

impl Failure {
    fn name(self) -> &'static str {
        match self {
            Self::SignedOut => "signedOut",
            Self::Offline => "offline",
            Self::RateLimited => "rateLimited",
            Self::Unavailable => "unavailable",
            Self::TurnRunning => "turnRunning",
        }
    }

    /// What Claude Code's error `text` says went wrong.
    pub(super) fn of(text: &str) -> Self {
        let text = text.to_lowercase();
        let word = |wanted: &str| {
            text.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| word == wanted)
        };
        let has = |phrases: &[&str]| phrases.iter().any(|phrase| text.contains(phrase));
        if word("429") || has(&["rate limit", "rate_limit", "too many requests"]) {
            Self::RateLimited
        } else if word("401")
            || has(&[
                "unauthorized",
                "invalid_grant",
                "authentication_error",
                "not logged in",
                "auth login",
                "oauth token",
            ])
        {
            Self::SignedOut
        } else if [
            "enotfound",
            "eai_again",
            "econnrefused",
            "econnreset",
            "econnaborted",
            "etimedout",
            "enetunreach",
            "enetdown",
            "ehostunreach",
        ]
        .iter()
        .any(|code| text.contains(code))
            || has(&[
                "network error",
                "fetch failed",
                "unable to connect",
                "connection error",
                "connection refused",
                "socket hang up",
                "timed out",
                "timeout of",
            ])
        {
            Self::Offline
        } else {
            Self::Unavailable
        }
    }
}

/// What a check of an account found.
#[derive(Debug, Clone, PartialEq)]
pub enum Reading {
    /// Its limits (`ServerProviderUsageLimits`), and the email Claude Code says it is signed in
    /// to.
    Limits {
        limits: Value,
        email: Option<String>,
    },
    Failed(Failure),
}

impl Reading {
    /// `server.checkClaudeAccount`'s answer.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Limits { limits, email } => {
                let mut answer = json!({ "limits": limits });
                if let Some(email) = email {
                    answer["email"] = json!(email);
                }
                answer
            }
            Self::Failed(failure) => json!({ "failure": failure.name() }),
        }
    }
}

/// The folders an account may be checked in.
pub(super) struct AccountHomes<'a> {
    /// The server's base folder, beside tern's other files.
    pub base_dir: &'a Path,
    /// The instance as its settings have it now.
    pub instance: &'a Settings,
}

impl AccountHomes<'_> {
    /// Whether Claude Code may run in `path`: a folder tern made for an account, the home the
    /// instance is set to, or the one the user set for it, which the app keeps while the
    /// instance runs in an account's folder. Links are followed first, so none leads elsewhere.
    pub fn allow(&self, path: &str) -> bool {
        let path = self.expanded(path);
        if !path.is_absolute() {
            return false;
        }
        let Ok(folder) = tern_server_paths::canonicalize(path) else {
            return false;
        };
        folder.is_dir()
            && (self.is_profile(&folder)
                || self
                    .own_homes()
                    .iter()
                    .filter_map(|home| tern_server_paths::canonicalize(home).ok())
                    .any(|home| home == folder))
    }

    /// Every folder an account may be in: the one the instance runs with, the one the user set for
    /// it, and those tern made. Some may not be there.
    pub fn all(&self) -> Vec<PathBuf> {
        let tern = self.base_dir.parent();
        let profiles = tern.and_then(|tern| std::fs::read_dir(tern.join(PROFILES)).ok());
        std::iter::once(PathBuf::from(&self.instance.claude_home))
            .chain(self.own_homes())
            .chain(
                profiles
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|entry| entry.path()),
            )
            .collect()
    }

    /// `path` with a leading `~` as the instance's home.
    fn expanded(&self, path: &str) -> PathBuf {
        expand_home_path(path, Path::new(&self.instance.home)).into()
    }

    fn is_profile(&self, folder: &Path) -> bool {
        let profiles = self
            .base_dir
            .parent()
            .and_then(|tern| tern_server_paths::canonicalize(tern.join(PROFILES)).ok());
        profiles.is_some() && folder.parent() == profiles.as_deref()
    }

    fn own_homes(&self) -> Vec<PathBuf> {
        let kept = self
            .base_dir
            .parent()
            .and_then(|tern| std::fs::read(tern.join(ACCOUNTS)).ok())
            .and_then(|text| serde_json::from_slice::<Value>(&text).ok())
            .and_then(|list| list["defaultHome"].as_str().map(str::to_owned));
        [Some(self.instance.settings.home_path.clone()), kept]
            .into_iter()
            .flatten()
            .map(|path| path.trim().to_owned())
            .filter(|path| !path.is_empty())
            .map(|path| self.expanded(&path))
            .collect()
    }
}

/// `settings` without what signs Claude Code in past its folder's own sign-in.
pub(super) fn on_its_own_sign_in(mut settings: Settings) -> Settings {
    for name in SIGN_IN_VARIABLES {
        settings.environment.remove(name);
    }
    settings
}

/// Reads the limits of the account `settings`' Claude home is signed in to.
pub(super) async fn read(
    sdk: Arc<dyn ClaudeSdk>,
    homes: Arc<Homes>,
    settings: Settings,
    cwd: String,
) -> Reading {
    let deadline = Instant::now() + ANSWER_WAIT;
    // Waiting for another probe stops with the caller; only a started one goes on.
    let hold = match tokio::time::timeout_at(deadline, homes.account(&settings.claude_home)).await {
        Ok(Ok(hold)) => hold,
        Ok(Err(_)) => return Reading::Failed(Failure::TurnRunning),
        Err(_) => return Reading::Failed(Failure::Unavailable),
    };
    let running = tokio::spawn(async move {
        // The answer comes once Claude Code exited, later than it read the limits, so the
        // reading is dated by its start: it must not pass for newer than it is.
        let checked_at = super::now();
        let answer = sdk
            .probe(Probe {
                options: probe::options(&settings, &cwd),
                usage: true,
                settings: false,
                finish: true,
            })
            .await;
        drop(hold);
        reading(answer, &checked_at)
    });
    let reading = match tokio::time::timeout_at(deadline, running).await {
        Ok(Ok(reading)) => reading,
        Ok(Err(_)) | Err(_) => Reading::Failed(Failure::Unavailable),
    };
    if let Reading::Failed(failure) = &reading {
        tracing::warn!(?failure, "a Claude account's limits were not read");
    }
    reading
}

/// What the probe's `answer` says, its limits mapped as the account in use's are.
fn reading(answer: Result<Value, SdkError>, checked_at: &str) -> Reading {
    let answer = match answer {
        Ok(answer) => answer,
        Err(SdkError::Failed { message, .. }) => return Reading::Failed(Failure::of(&message)),
        Err(_) => return Reading::Failed(Failure::Unavailable),
    };
    let found = probe::read(&answer, checked_at);
    if !status::signed_in(&found) {
        return Reading::Failed(Failure::SignedOut);
    }
    let Some(response) = &found.usage else {
        let error = answer["usage"]["error"].as_str().unwrap_or_default();
        return Reading::Failed(Failure::of(error));
    };
    let (limits, _) = usage::limits(response, checked_at);
    if limits["windows"].as_array().is_none_or(Vec::is_empty) {
        return Reading::Failed(Failure::Unavailable);
    }
    Reading::Limits {
        limits,
        email: found.email.filter(|email| !email.is_empty()),
    }
}

#[cfg(test)]
mod tests;
