use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::time::Duration;

use tokio::process::Command;

use super::{Error, Host};
use crate::source_control::process::{Process, ProcessError};

const PROCESS_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_TOKEN_BYTES: usize = 8192;

pub struct Credentials {
    environment: HashMap<OsString, OsString>,
    working_directory: Option<PathBuf>,
    process: Process,
}

// The raw credential is neither printable nor serializable.
pub(super) struct Token(String);

impl Token {
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

impl Credentials {
    pub fn from_environment() -> Self {
        Self::new(std::env::vars_os(), None)
    }

    pub fn new(
        environment: impl IntoIterator<Item = (OsString, OsString)>,
        working_directory: Option<PathBuf>,
    ) -> Self {
        Self {
            environment: environment.into_iter().collect(),
            working_directory,
            process: Process::default(),
        }
    }

    fn var(&self, name: &str) -> Option<&str> {
        self.environment.get(OsStr::new(name))?.to_str()
    }

    fn environment_token(&self, host: &Host) -> Option<Token> {
        let names = if host.dotcom() {
            ["GH_TOKEN", "GITHUB_TOKEN"]
        } else if self
            .var("GH_HOST")
            .is_some_and(|value| value.trim().eq_ignore_ascii_case(host.as_str()))
        {
            ["GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"]
        } else {
            return None;
        };
        names
            .into_iter()
            .filter_map(|name| self.var(name).and_then(token))
            .next()
    }

    pub(super) async fn token(&self, host: &Host) -> Result<Token, Error> {
        if let Some(token) = self.environment_token(host) {
            return Ok(token);
        }
        self.read_cli(host).await
    }

    async fn read_cli(&self, host: &Host) -> Result<Token, Error> {
        let mut command = Command::new("gh");
        if let Some(dir) = &self.working_directory {
            command.current_dir(dir);
        }
        command
            .args(["auth", "token", "--hostname", host.as_str()])
            .env_clear()
            .envs(&self.environment)
            .env("GH_DEBUG", "")
            .env("GH_PROMPT_DISABLED", "1")
            .env_remove("GH_ENTERPRISE_TOKEN")
            .env_remove("GITHUB_ENTERPRISE_TOKEN");
        let failed = || Error::CredentialLookup(host.clone());
        let bytes = self
            .process
            .read(command, PROCESS_TIMEOUT, MAX_TOKEN_BYTES)
            .await
            .map_err(|error| match error {
                ProcessError::Missing | ProcessError::Exit => Error::NotSignedIn(host.clone()),
                ProcessError::Timeout => Error::CredentialTimeout(host.clone()),
                ProcessError::Io | ProcessError::TooLarge => failed(),
            })?;
        let value = std::str::from_utf8(&bytes).map_err(|_| failed())?;
        token(value).ok_or_else(|| Error::NotSignedIn(host.clone()))
    }
}

fn token(value: &str) -> Option<Token> {
    let value = value.trim();
    (value.len() <= MAX_TOKEN_BYTES
        && !value.is_empty()
        && value.bytes().all(|byte| byte.is_ascii_graphic()))
    .then(|| Token(value.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_credentials_are_host_scoped() {
        let credentials = Credentials::new(
            [
                ("GH_HOST", "CORP.EXAMPLE"),
                ("GH_TOKEN", "public-token"),
                ("GH_ENTERPRISE_TOKEN", "enterprise-token"),
            ]
            .map(|(key, value)| (key.into(), value.into())),
            None,
        );
        let token_for = |host| credentials.environment_token(&Host::parse(host).unwrap());
        assert_eq!(token_for("github.com").unwrap().as_str(), "public-token");
        assert_eq!(
            token_for("corp.example").unwrap().as_str(),
            "enterprise-token"
        );
        assert!(token_for("other.example").is_none());
    }
}
