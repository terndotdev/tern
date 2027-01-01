//! Bounded non-interactive OpenSSH commands. System SSH retains responsibility for host keys.

use std::ffi::OsStr;
use std::io;
use std::sync::LazyLock;
use std::time::Duration;

use futures_util::future::BoxFuture;
use regex::Regex;
use serde::Deserialize;
use tokio::process::Child;

use crate::hub::{HubCommands, ProcessLimits, ProcessOutput};
use crate::process::Processes;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Config {
    pub id: String,
    pub label: String,
    pub target: String,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
}

impl Config {
    pub fn validate(mut self) -> Option<Self> {
        self.id = self.id.trim().into();
        self.label = self.label.trim().into();
        self.target = self.target.trim().into();
        if self.id == "local"
            || self.id.len() > 128
            || !self
                .id
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || !self
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            || self.label.is_empty()
            || self.target.is_empty()
            || self.target.starts_with('-')
            || self
                .target
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
            || self.port == Some(0)
        {
            return None;
        }
        self.identity_file = match self.identity_file {
            Some(file) => {
                let file = file.trim();
                if file.is_empty() || file.chars().any(char::is_control) {
                    return None;
                }
                Some(file.into())
            }
            None => None,
        };
        Some(self)
    }
}

#[derive(Clone)]
pub(crate) struct Ssh {
    pub config: Config,
    pub processes: Processes,
    owner: String,
}

impl Ssh {
    pub fn new(config: Config, processes: Processes, owner: String) -> Self {
        Self {
            config,
            processes,
            owner,
        }
    }

    fn base_args(&self) -> Vec<String> {
        let mut args = [
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "RemoteCommand=none",
            "-o",
            "RequestTTY=no",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        if let Some(port) = self.config.port {
            args.extend(["-p".into(), port.to_string()]);
        }
        if let Some(identity) = &self.config.identity_file {
            args.extend(["-i".into(), identity.clone()]);
        }
        args
    }

    pub fn forward(&self, local: u16, remote: u16) -> io::Result<Child> {
        let mut args = self.base_args();
        args.extend(
            [
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "ControlMaster=no",
                "-o",
                "ControlPath=none",
                "-o",
                "ControlPersist=no",
                "-o",
                "ServerAliveInterval=10",
                "-o",
                "ServerAliveCountMax=3",
                "-T",
                "-L",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        args.extend([
            format!("127.0.0.1:{local}:127.0.0.1:{remote}"),
            "--".into(),
            self.config.target.clone(),
            "sh".into(),
            "-c".into(),
            quote("exec cat >/dev/null"),
        ]);
        // Keep the pipe open while the server owns this forward. EOF ends the remote cat.
        self.processes
            .start_with_stdin(OsStr::new("ssh"), &as_os(&args))
    }

    pub async fn effective_config(&self) -> io::Result<ProcessOutput> {
        self.execute(&["-G"], &[], limit(5), None).await
    }

    pub(super) async fn bootstrap(&self, mode: Mode) -> Result<ProcessOutput, String> {
        let args = shell(
            "command -v node >/dev/null 2>&1 || { echo 'Node is missing from the non-interactive SSH PATH' >&2; exit 1; }; exec node",
        );
        let script = super::script(&self.owner, mode);
        let seconds = match mode {
            Mode::Start | Mode::AgentStart => 1_300,
            Mode::Probe | Mode::Stop | Mode::StopAgent => 45,
        };
        let result = self
            .execute(&[], &args, limit(seconds), Some(script.as_bytes()))
            .await
            .map_err(|error| process_error(&error))?;
        if result.code == 0 {
            return Ok(result);
        }
        if result.code == 255 {
            return Err(
                connect_error(&self.config.target, &result.stderr).unwrap_or_else(|| {
                    format!(
                        "SSH closed the connection to {} before the device host answered.",
                        self.config.target
                    )
                }),
            );
        }
        if ((1..=254).contains(&result.code) || result.code == 9009) && self.is_windows().await {
            return Err("Connected over SSH, but this host runs Windows, and SSH device hosts currently need macOS or Linux. To use this machine's devices, run tern on it and connect to that environment.".into());
        }
        for message in [
            "Node is missing from the non-interactive SSH PATH",
            "Node 22.12 or newer is required on the device host.",
            "npm is missing from the non-interactive SSH PATH.",
        ] {
            if result.stderr.lines().any(|line| line.trim() == message) {
                return Err(message.into());
            }
        }
        Err(format!(
            "The remote device host failed while {} (exit code {}).",
            mode.label(),
            result.code
        ))
    }

    async fn is_windows(&self) -> bool {
        let reported = self
            .execute(&[], &["echo %OS% $env:OS".into()], limit(15), None)
            .await;
        if reported.is_ok_and(|output| {
            output.code == 0
                && output
                    .stdout
                    .split_whitespace()
                    .any(|word| word == "Windows_NT")
        }) {
            return true;
        }
        self.execute(&[], &["node -p process.platform".into()], limit(15), None)
            .await
            .is_ok_and(|output| output.code == 0 && output.stdout.trim() == "win32")
    }

    async fn execute(
        &self,
        options: &[&str],
        command: &[String],
        limits: ProcessLimits,
        input: Option<&[u8]>,
    ) -> io::Result<ProcessOutput> {
        let args = self.command_args(options, command);
        self.processes
            .capture_with_input(OsStr::new("ssh"), &as_os(&args), limits, input)
            .await
    }

    /// What `ssh` takes to run `command` on the host.
    fn command_args(&self, options: &[&str], command: &[String]) -> Vec<String> {
        let mut args = self.base_args();
        args.extend(
            [
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
            ]
            .into_iter()
            .chain(options.iter().copied())
            .map(str::to_owned),
        );
        args.extend(["--".into(), self.config.target.clone()]);
        args.extend_from_slice(command);
        args
    }
}

impl HubCommands for Ssh {
    fn run<'a>(
        &'a self,
        program: &'a str,
        args: &'a [&'a str],
        limits: ProcessLimits,
    ) -> BoxFuture<'a, io::Result<ProcessOutput>> {
        Box::pin(self.remote(program, args, limits, None))
    }

    fn run_with_input<'a>(
        &'a self,
        program: &'a str,
        args: &'a [&'a str],
        input: &'a [u8],
        limits: ProcessLimits,
    ) -> BoxFuture<'a, io::Result<ProcessOutput>> {
        Box::pin(self.remote(program, args, limits, Some(input)))
    }

    fn open(&self, program: &str, args: &[&str]) -> io::Result<Child> {
        let args = self.command_args(&[], &self.in_folder(program, args));
        self.processes
            .start_to_talk(OsStr::new("ssh"), &as_os(&args))
    }
}

impl Ssh {
    /// Runs `program` in this owner's folder on the remote host.
    async fn remote(
        &self,
        program: &str,
        args: &[&str],
        limits: ProcessLimits,
        input: Option<&[u8]>,
    ) -> io::Result<ProcessOutput> {
        self.execute(&[], &self.in_folder(program, args), limits, input)
            .await
    }

    fn in_folder(&self, program: &str, args: &[&str]) -> Vec<String> {
        let command = std::iter::once(program)
            .chain(args.iter().copied())
            .map(quote)
            .collect::<Vec<_>>()
            .join(" ");
        shell(&format!(
            "cd \"$HOME/.tern/device/hosts/{}\" && exec {command}",
            self.owner
        ))
    }
}

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Probe,
    Start,
    AgentStart,
    Stop,
    StopAgent,
}

impl Mode {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Probe => "probe",
            Self::Start => "start",
            Self::AgentStart => "agent-start",
            Self::Stop => "stop",
            Self::StopAgent => "stop-agent",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Probe => "probing tools",
            Self::Start => "starting the hub",
            Self::AgentStart => "starting the agent-device daemon",
            Self::Stop => "stopping the hub",
            Self::StopAgent => "stopping the agent-device daemon",
        }
    }
}

fn as_os(args: &[String]) -> Vec<&OsStr> {
    args.iter().map(OsStr::new).collect()
}

fn shell(command: &str) -> Vec<String> {
    vec![
        "sh".into(),
        "-c".into(),
        quote(&format!("{}{command}", include_str!("environment.sh"))),
    ]
}

pub(super) fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\"'\"'"))
}

fn limit(seconds: u64) -> ProcessLimits {
    ProcessLimits {
        timeout: Duration::from_secs(seconds),
        max_output_bytes: 1024 * 1024,
    }
}

fn process_error(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "OpenSSH (ssh) was not found on the server's PATH.",
        io::ErrorKind::TimedOut => "The SSH command timed out.",
        _ => "The SSH command could not be run.",
    }
    .into()
}

pub(super) fn connect_error(target: &str, stderr: &str) -> Option<String> {
    static AUTH: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(
            r"^(?:\S+: (?:Permission denied \([a-zA-Z0-9,_-]+\)\.?|No supported authentication methods.*)|.*: Too many authentication failures)$",
        )
    });
    let server = "the machine running this tern server";
    if stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        return Some(format!(
            "SSH encountered a changed host key while connecting to {target} from {server}. Connect once with ssh from there to identify the affected host. If the change is expected, remove that host's old key with `ssh-keygen -R`, then verify and accept its new key."
        ));
    }
    for line in stderr.lines().map(str::trim) {
        // Apple's ssh reads `UseKeychain`; another OpenSSH first on PATH, such as
        // Homebrew's, stops at it before connecting.
        if let Some((_, option)) = line.split_once("Bad configuration option: ") {
            return Some(if option.trim().eq_ignore_ascii_case("usekeychain") {
                format!(
                    "SSH on {server} stopped at `UseKeychain` in its SSH config, an option only Apple's ssh knows. Put `IgnoreUnknown UseKeychain` above it in that config, or make /usr/bin/ssh the ssh found first, then retry."
                )
            } else {
                format!(
                    "SSH on {server} could not read its SSH config: it has an option this ssh does not know ({}). Fix or remove it, then retry.",
                    option.trim()
                )
            });
        }
        if line == "Host key verification failed." {
            return Some(format!(
                "SSH encountered an untrusted host key while connecting to {target} from {server}. Connect once with ssh from there to identify the host and verify its key before accepting it."
            ));
        }
        if AUTH.as_ref().is_ok_and(|pattern| pattern.is_match(line)) {
            return Some(format!(
                "SSH login failed while connecting to {target}. SSH from {server} must log in without a prompt."
            ));
        }
        if line.starts_with("ssh: Could not resolve hostname ") {
            return Some(format!(
                "Could not resolve the host name {target} from {server}."
            ));
        }
        if line.starts_with("ssh: connect to host ") {
            return Some(format!(
                "Could not reach {target} from {server}. Check that the host is on, its SSH server is running, and the address and port are right."
            ));
        }
    }
    None
}

// Not on Windows: the shell of a Mac or a Linux computer runs this script, never this computer's.
#[cfg(all(test, unix))]
mod tests {
    use std::ffi::OsStr;
    use std::path::Path;

    use crate::hub::ProcessLimits;
    use crate::process::Processes;

    /// The SDK an SSH host's commands get when no variable names one: Android Studio's folder,
    /// then Homebrew's `android-commandlinetools`, with its tools first on `PATH`.
    #[tokio::test]
    async fn a_remote_homebrew_sdk_is_chosen_after_android_studios() {
        let home = tempfile::tempdir().unwrap();
        let homebrew = home.path().join("homebrew/share/android-commandlinetools");
        std::fs::create_dir_all(&homebrew).unwrap();
        // The script's own prefixes are the developer's real ones.
        let script = include_str!("environment.sh")
            .replace(
                "/opt/homebrew/share/android-commandlinetools",
                &homebrew.display().to_string(),
            )
            .replace(
                "/usr/local/share/android-commandlinetools",
                &home.path().join("missing").display().to_string(),
            );
        let command = format!("{script}printf '%s\\n%s' \"$ANDROID_HOME\" \"$PATH\"");
        let mut processes = Processes::new(home.path());
        processes.env.clear();
        processes
            .env
            .insert("HOME".into(), home.path().as_os_str().to_owned());
        processes.env.insert("PATH".into(), "/usr/bin:/bin".into());
        let chosen = async || {
            let output = processes
                .capture(
                    OsStr::new("/bin/sh"),
                    &[OsStr::new("-c"), OsStr::new(&command)],
                    ProcessLimits {
                        timeout: crate::PATIENCE,
                        max_output_bytes: 64 * 1024,
                    },
                )
                .await
                .unwrap();
            assert_eq!(output.code, 0, "{}", output.stderr);
            let (sdk, path) = output.stdout.split_once('\n').unwrap();
            assert!(path.contains(&format!("{sdk}/platform-tools:{sdk}/emulator:")));
            sdk.to_owned()
        };
        assert_eq!(Path::new(&chosen().await), homebrew);
        let studio = home.path().join("Library/Android/sdk");
        std::fs::create_dir_all(&studio).unwrap();
        assert_eq!(Path::new(&chosen().await), studio);
    }
}
