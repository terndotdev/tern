use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tern_server_store::secret_reference::{self, OnePassword};
use tern_server_store::settings::Settings;
use tokio::process::Command;
use tokio::sync::{Mutex, OnceCell};

use super::{Error, Host};
use crate::source_control::process::{Process, ProcessError};

const PROCESS_TIMEOUT: Duration = Duration::from_secs(10);
const SHELL_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_TOKEN_BYTES: usize = 8192;
const MAX_SHELL_OUTPUT_BYTES: usize = 64 * 1024;
/// How long a reference that could not be read waits before it is read again, so a locked
/// 1Password does not hold up every GitHub request behind its timeout.
const FAILED_READ_HOLD: Duration = Duration::from_secs(60);

pub struct Credentials {
    environment: HashMap<OsString, OsString>,
    working_directory: Option<PathBuf>,
    process: Process,
    login_path: Option<OnceCell<Option<OsString>>>,
    settings: Option<Arc<Settings>>,
    /// The secret references read so far. A read is held for the server's life, as upstream's
    /// `SecretResolver` holds it, so GitHub requests do not ask 1Password to unlock again; a
    /// failed one only for [`FAILED_READ_HOLD`]. The lock also keeps two reads from prompting at
    /// once.
    references: Mutex<HashMap<OnePassword, Read>>,
}

/// What reading a secret reference gave.
enum Read {
    Secret(String),
    Failed(Instant),
}

// The raw credential is neither printable nor serializable.
pub(super) struct Token(String);

enum SavedToken {
    Literal(Token),
    /// A secret reference (`{provider, reference}`), with the settings' `secretProviders`.
    Reference {
        value: Value,
        providers: Value,
    },
}

impl Token {
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

impl Credentials {
    pub fn from_environment() -> Self {
        Self {
            login_path: Some(OnceCell::new()),
            ..Self::new(std::env::vars_os(), None)
        }
    }

    pub fn new(
        environment: impl IntoIterator<Item = (OsString, OsString)>,
        working_directory: Option<PathBuf>,
    ) -> Self {
        Self {
            environment: environment.into_iter().collect(),
            working_directory,
            process: Process::default(),
            login_path: None,
            settings: None,
            references: Mutex::default(),
        }
    }

    pub(in crate::source_control) fn with_settings(mut self, settings: Arc<Settings>) -> Self {
        self.settings = Some(settings);
        self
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

    pub(super) async fn token(
        &self,
        host: &Host,
        app: impl AsyncFnOnce() -> Result<Option<Token>, Error>,
    ) -> Result<Token, Error> {
        let mut account = None;
        if let Some(settings) = &self.settings {
            let settings = settings.clone();
            let requested = host.clone();
            let (saved, choice) =
                tokio::task::spawn_blocking(move || saved_settings(&settings, &requested))
                    .await
                    .map_err(|_| Error::CredentialLookup(host.clone()))??;
            match saved {
                Some(SavedToken::Literal(saved)) => return Ok(saved),
                // A named secret that cannot be read fails rather than falling back to another
                // credential, which could switch accounts.
                Some(SavedToken::Reference { value, providers }) => {
                    return self.read_reference(&value, &providers).await;
                }
                None => {}
            }
            account = choice;
        }
        if let Some(token) = app().await? {
            return Ok(token);
        }
        if let Some(token) = self.environment_token(host) {
            return Ok(token);
        }
        if let Some(account) = account {
            match self.read_cli(host, Some(&account)).await {
                Err(Error::NotSignedIn(_)) => {}
                result => return result,
            }
        }
        self.read_cli(host, None).await
    }

    /// The secret `value` names, read through its 1Password provider, or why it could not be.
    async fn read_reference(&self, value: &Value, providers: &Value) -> Result<Token, Error> {
        let unresolved = || {
            Error::SecretUnresolved(secret_reference::unresolved(
                &secret_reference::provider_label(value, providers),
            ))
        };
        let read = OnePassword::from_settings(value, providers).ok_or_else(unresolved)?;
        let mut references = self.references.lock().await;
        match references.get(&read) {
            Some(Read::Secret(secret)) => return token(secret).ok_or_else(unresolved),
            Some(Read::Failed(at)) if at.elapsed() < FAILED_READ_HOLD => return Err(unresolved()),
            _ => {}
        }
        let args = read.args();
        let output = self
            .read_with_login_path(
                |path| {
                    let mut command = Command::new(secret_reference::PROGRAM);
                    command.args(&args).env_clear().envs(&self.environment);
                    if let Some(path) = path {
                        command.env("PATH", path);
                    }
                    command
                },
                secret_reference::READ_TIMEOUT,
                MAX_TOKEN_BYTES,
            )
            .await;
        let secret = output
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|secret| token(secret).is_some());
        match secret {
            Some(secret) => {
                let read_token = token(&secret).ok_or_else(unresolved);
                references.insert(read, Read::Secret(secret));
                read_token
            }
            None => {
                tracing::warn!("could not read a GitHub token from 1Password");
                references.insert(read, Read::Failed(Instant::now()));
                Err(unresolved())
            }
        }
    }

    /// Runs the command `command` builds, and again with the login shell's `PATH` when the
    /// program was not found: a GUI launch can omit directories the login shell adds.
    async fn read_with_login_path(
        &self,
        command: impl Fn(Option<&OsStr>) -> Command,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ProcessError> {
        let cached_path = self.login_path.as_ref().and_then(OnceCell::get);
        let mut result = self
            .process
            .read(
                command(cached_path.and_then(Option::as_deref)),
                timeout,
                max_bytes,
            )
            .await;
        if matches!(result, Err(ProcessError::Missing))
            && cached_path.is_none()
            && let Some(cache) = &self.login_path
            && let Some(path) = cache.get_or_init(|| self.read_login_path()).await
        {
            result = self
                .process
                .read(command(Some(path)), timeout, max_bytes)
                .await;
        }
        result
    }

    async fn read_cli(&self, host: &Host, account: Option<&str>) -> Result<Token, Error> {
        let result = self
            .read_with_login_path(
                |path| self.cli_command(host, account, path),
                PROCESS_TIMEOUT,
                MAX_TOKEN_BYTES,
            )
            .await;
        let bytes = result.map_err(|error| match error {
            ProcessError::Missing | ProcessError::Exit => Error::NotSignedIn(host.clone()),
            ProcessError::Timeout => Error::CredentialTimeout(host.clone()),
            ProcessError::Io | ProcessError::TooLarge => Error::CredentialLookup(host.clone()),
        })?;
        let value =
            std::str::from_utf8(&bytes).map_err(|_| Error::CredentialLookup(host.clone()))?;
        token(value).ok_or_else(|| Error::NotSignedIn(host.clone()))
    }

    fn cli_command(&self, host: &Host, account: Option<&str>, path: Option<&OsStr>) -> Command {
        let mut command = Command::new("gh");
        if let Some(dir) = &self.working_directory {
            command.current_dir(dir);
        }
        command.args(["auth", "token", "--hostname", host.as_str()]);
        if let Some(account) = account {
            command.args(["--user", account]);
        }
        self.configure_gh(&mut command, path);
        command
    }

    fn configure_gh(&self, command: &mut Command, path: Option<&OsStr>) {
        command
            .env_clear()
            .envs(&self.environment)
            .env("GH_DEBUG", "")
            .env("GH_PROMPT_DISABLED", "1")
            .env_remove("GH_TOKEN")
            .env_remove("GITHUB_TOKEN")
            .env_remove("GH_ENTERPRISE_TOKEN")
            .env_remove("GITHUB_ENTERPRISE_TOKEN");
        if let Some(path) = path {
            command.env("PATH", path);
        }
    }

    pub(super) async fn gh(&self, args: &[&str]) -> Result<Vec<u8>, ProcessError> {
        self.read_with_login_path(
            |path| {
                let mut command = Command::new("gh");
                if let Some(dir) = &self.working_directory {
                    command.current_dir(dir);
                }
                self.configure_gh(&mut command, path);
                command.args(args);
                command
            },
            PROCESS_TIMEOUT,
            MAX_SHELL_OUTPUT_BYTES,
        )
        .await
    }

    async fn read_login_path(&self) -> Option<OsString> {
        let fallback = if cfg!(target_os = "macos") {
            "/bin/zsh"
        } else {
            "/bin/bash"
        };
        let shell = self
            .var("SHELL")
            .filter(|shell| Path::new(shell).is_absolute());
        for shell in [shell, (shell != Some(fallback)).then_some(fallback)]
            .into_iter()
            .flatten()
        {
            let mut command = Command::new(shell);
            command.env_clear().envs(
                [
                    "HOME",
                    "PATH",
                    "SHELL",
                    "USER",
                    "LOGNAME",
                    "XDG_CONFIG_HOME",
                    "LANG",
                    "LC_CTYPE",
                ]
                .into_iter()
                .filter_map(|name| {
                    self.environment
                        .get(OsStr::new(name))
                        .map(|value| (name, value))
                }),
            );
            command.args([
                "-ilc",
                "/usr/bin/printf '\\n__TERN_PATH_START__\\n'; /usr/bin/printenv PATH; /usr/bin/printf '__TERN_PATH_END__\\n'",
            ]);
            let Ok(output) = self
                .process
                .read(command, SHELL_TIMEOUT, MAX_SHELL_OUTPUT_BYTES)
                .await
            else {
                continue;
            };
            let Some(path) = login_path_from_output(&output) else {
                continue;
            };
            return Some(path);
        }
        None
    }
}

fn login_path_from_output(output: &[u8]) -> Option<OsString> {
    let mut lines = std::str::from_utf8(output).ok()?.lines();
    lines.find(|line| *line == "__TERN_PATH_START__")?;
    let path = lines.next()?;
    (lines.next() == Some("__TERN_PATH_END__")).then_some(())?;
    let paths = std::env::split_paths(OsStr::new(path)).filter(|path| path.is_absolute());
    std::env::join_paths(paths)
        .ok()
        .filter(|path| !path.is_empty())
}

fn saved_settings(
    settings: &Settings,
    host: &Host,
) -> Result<(Option<SavedToken>, Option<String>), Error> {
    let current = settings.current();
    let github = &current["sourceControlHosts"]["github"];
    let host_choice = &github["hosts"][host.as_str()];
    if host_choice["enabled"] == false {
        return Err(Error::NotSignedIn(host.clone()));
    }
    let account = host_choice["account"]
        .as_str()
        .map(str::trim)
        .filter(|account| !account.is_empty())
        .map(str::to_owned);
    let saved = &github["tokens"][host.as_str()];
    if saved.is_object() {
        let reference = SavedToken::Reference {
            value: saved.clone(),
            providers: current["secretProviders"].clone(),
        };
        return Ok((Some(reference), account));
    }
    let saved = if saved.is_null() {
        Value::Null
    } else {
        // Ask the existing settings credential store to materialize just this host.
        let scoped = json!({"sourceControlHosts":{"github":{"tokens":{(host.as_str()): saved}}}});
        settings.for_bridge(&scoped)["sourceControlHosts"]["github"]["tokens"][host.as_str()]
            .clone()
    };
    Ok((
        saved.as_str().and_then(token).map(SavedToken::Literal),
        account,
    ))
}

pub(super) fn token(value: &str) -> Option<Token> {
    let value = value.trim();
    tern_server_wire::github::token_text(value).then(|| Token(value.to_owned()))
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

    #[cfg(unix)]
    #[tokio::test]
    async fn finds_gh_through_the_login_shell_when_the_launcher_path_has_none() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let scratch = tempfile::tempdir().unwrap();
        let login_bin = scratch.path().join("login bin");
        fs::create_dir(&login_bin).unwrap();
        let shell = scratch.path().join("shell");
        for (path, script) in [
            (
                &shell,
                "#!/bin/sh\n[ \"$1\" = -ilc ] || exit 1\nexport PATH=\"${0%/*}/login bin\"\nprintf 'profile output\\n'\nexec /bin/sh -c \"$2\"\n",
            ),
            (
                &login_bin.join("gh"),
                "#!/bin/sh\n[ \"$*\" = 'auth token --hostname github.com' ] || exit 1\nprintf 'fake-login-token\\n'\n",
            ),
        ] {
            fs::write(path, script).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let credentials = Credentials {
            login_path: Some(OnceCell::new()),
            ..Credentials::new(
                [
                    (
                        "PATH".into(),
                        scratch.path().join("empty-bin").into_os_string(),
                    ),
                    ("SHELL".into(), shell.into_os_string()),
                    ("HOME".into(), scratch.path().as_os_str().to_owned()),
                ],
                None,
            )
        };
        assert_eq!(
            credentials
                .token(&Host::parse("github.com").unwrap(), async || Ok(None))
                .await
                .unwrap()
                .as_str(),
            "fake-login-token",
        );
    }

    #[tokio::test]
    async fn a_saved_reference_uses_only_its_host_and_cannot_fall_back() {
        let scratch = tempfile::tempdir().unwrap();
        let config = scratch.path().join("settings.json");
        std::fs::write(&config, json!({
            "sourceControlHosts": {"github": {
                "hosts": {"disabled.example": {"enabled": false}},
                "tokens": {"github.com": {"provider": "op", "reference": "op://test/example/token"}},
            }}
        }).to_string()).unwrap();
        let credentials = Credentials::new([("GH_TOKEN".into(), "environment-token".into())], None)
            .with_settings(Settings::open(config));
        let github = Host::parse("github.com").unwrap();
        // The settings name no provider "op", so the reference cannot be read.
        let Err(Error::SecretUnresolved(message)) =
            credentials.token(&github, async || Ok(None)).await
        else {
            panic!("a reference that cannot be read fails");
        };
        assert!(message.contains("secret provider \"op\""), "{message}");
        assert!(matches!(
            credentials
                .token(&Host::parse("disabled.example").unwrap(), async || Ok(None))
                .await,
            Err(Error::NotSignedIn(_))
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_reference_is_read_from_1password_once() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let scratch = tempfile::tempdir().unwrap();
        let bin = scratch.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let calls = scratch.path().join("calls");
        let op = bin.join("op");
        fs::write(
            &op,
            format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\nprintf 'ghp_from1password'\n",
                calls.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&op, fs::Permissions::from_mode(0o700)).unwrap();
        let config = scratch.path().join("settings.json");
        fs::write(&config, json!({
            "secretProviders": {"work": {"kind": "one_password", "label": "Work", "config": {"account": "me"}}},
            "sourceControlHosts": {"github": {
                "tokens": {"github.com": {"provider": "work", "reference": "op://vault/github/token"}},
            }}
        }).to_string()).unwrap();
        let credentials = Credentials::new([("PATH".into(), bin.into_os_string())], None)
            .with_settings(Settings::open(config));
        let github = Host::parse("github.com").unwrap();
        for _ in 0..2 {
            assert_eq!(
                credentials
                    .token(&github, async || Ok(None))
                    .await
                    .unwrap()
                    .as_str(),
                "ghp_from1password"
            );
        }
        assert_eq!(
            fs::read_to_string(&calls).unwrap(),
            "--cache=false read --account=me --no-newline op://vault/github/token\n"
        );
    }
}
