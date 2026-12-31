//! Docker containers as the Docker tab shows them: where to find the
//! `docker` CLI, how to read what it prints, how containers group by compose
//! project, how a state reads, which ports open in the browser, and how much
//! of a container's log is kept.
//!
//! The tab drives the CLI rather than the engine's API, so it follows the
//! user's own setup: `docker context`, `DOCKER_HOST` and the compose plugin.
//! [`cli`] runs the commands off the UI thread, and this module builds their
//! arguments and reads their JSON.

pub mod cli;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

use std::path::{Path, PathBuf};

use jiff::Timestamp;

use tern_command_output::{CommandOutput, Line};
use tern_core::cli::candidates;
use tern_core::tone::Tone;

/// The label compose puts on a container with the project it belongs to.
pub const PROJECT_LABEL: &str = "com.docker.compose.project";
/// The label compose puts on a container with the folder it was started in.
pub const WORKING_DIR_LABEL: &str = "com.docker.compose.project.working_dir";
/// The label compose puts on a container with the compose files, separated
/// by commas.
pub const CONFIG_FILES_LABEL: &str = "com.docker.compose.project.config_files";
/// The label compose puts on a container with the environment files,
/// separated by commas.
pub const ENV_FILE_LABEL: &str = "com.docker.compose.project.environment_file";

#[cfg(unix)]
mod platform {
    use std::path::{Path, PathBuf};

    /// Where Docker Desktop, Homebrew, OrbStack and Rancher Desktop put the
    /// CLI, for a Mac where it is not on `PATH`, as when tern starts from
    /// Finder.
    const KNOWN_BINARIES: [&str; 3] = [
        "/Applications/Docker.app/Contents/Resources/bin/docker",
        "/opt/homebrew/bin/docker",
        "/usr/local/bin/docker",
    ];
    /// The same, under the user's home folder.
    const KNOWN_HOME_BINARIES: [&str; 2] = [".orbstack/bin/docker", ".rd/bin/docker"];

    pub(super) fn known_binaries(home: Option<&Path>) -> Vec<PathBuf> {
        let under_home = home
            .into_iter()
            .flat_map(|home| KNOWN_HOME_BINARIES.map(|known| home.join(known)));
        KNOWN_BINARIES
            .into_iter()
            .map(PathBuf::from)
            .chain(under_home)
            .collect()
    }
}

#[cfg(windows)]
mod platform {
    use std::path::{Path, PathBuf};

    use tern_core::dirs;

    /// Where Docker Desktop and Rancher Desktop put the CLI, installed for
    /// everyone or for one user.
    pub(super) fn known_binaries(_home: Option<&Path>) -> Vec<PathBuf> {
        let programs = dirs::local_app_data().map(|folder| folder.join("Programs"));
        let known = [
            (
                Some(dirs::program_files()),
                r"Docker\Docker\resources\bin\docker.exe",
            ),
            (programs.clone(), r"DockerDesktop\resources\bin\docker.exe"),
            (
                Some(dirs::program_files()),
                r"Rancher Desktop\resources\resources\win32\bin\docker.exe",
            ),
            (
                programs,
                r"Rancher Desktop\resources\resources\win32\bin\docker.exe",
            ),
        ];
        known
            .into_iter()
            .filter_map(|(folder, binary)| Some(folder?.join(binary)))
            .collect()
    }
}

/// The places to look for the `docker` CLI, in the order to try them: the
/// path the user chose, then each folder on `PATH`, then where the usual
/// installers put it. A place named twice is tried once.
pub fn binary_candidates(
    chosen: Option<&str>,
    path: Option<&str>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    candidates("docker", chosen, path, home, platform::known_binaries(home))
}

/// What `docker version --format json` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub client: String,
    /// The engine's version, `None` when the CLI could not reach it.
    pub server: Option<String>,
}

/// Reads what `docker version --format json` prints. It prints the client's
/// part even when the engine does not answer, and exits with an error then.
pub fn parse_version(text: &str) -> Option<Version> {
    #[derive(serde::Deserialize)]
    struct Part {
        #[serde(rename = "Version")]
        version: String,
    }
    #[derive(serde::Deserialize)]
    struct Versions {
        #[serde(rename = "Client")]
        client: Part,
        #[serde(rename = "Server")]
        server: Option<Part>,
    }
    let versions: Versions = serde_json::from_str(text.trim()).ok()?;
    Some(Version {
        client: versions.client.version,
        server: versions.server.map(|server| server.version),
    })
}

/// The ids `docker ps --format json` lists, one JSON object to a line. A
/// line that does not read is passed over.
pub fn parse_ps(text: &str) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Row {
        #[serde(rename = "ID")]
        id: String,
    }
    text.lines()
        .filter_map(|line| serde_json::from_str::<Row>(line).ok())
        .map(|row| row.id)
        .collect()
}

/// The containers `docker inspect` describes. An entry that does not read
/// is passed over.
pub fn parse_inspect(text: &str) -> Vec<Container> {
    let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(text.trim()) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter_map(|entry| serde_json::from_value::<inspect::Entry>(entry).ok())
        .filter_map(inspect::Entry::into_container)
        .collect()
}

/// The shape of what `docker inspect` prints, as far as tern reads it.
mod inspect {
    use std::collections::HashMap;

    use serde::Deserialize;

    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    pub(super) struct Entry {
        id: String,
        name: String,
        state: State,
        config: Config,
        network_settings: Option<NetworkSettings>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct State {
        status: String,
        exit_code: Option<i64>,
        started_at: Option<String>,
        health: Option<HealthState>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct HealthState {
        status: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Config {
        image: String,
        labels: Option<HashMap<String, String>>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct NetworkSettings {
        ports: Option<HashMap<String, Option<Vec<Binding>>>>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Binding {
        host_ip: Option<String>,
        host_port: Option<String>,
    }

    /// A list label, such as the compose files, whose entries are separated
    /// by commas.
    fn list(labels: &HashMap<String, String>, name: &str) -> Vec<String> {
        labels
            .get(name)
            .map(|value| {
                value
                    .split(',')
                    .filter(|entry| !entry.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    impl Entry {
        pub(super) fn into_container(self) -> Option<Container> {
            let state = RunState::parse(&self.state.status)?;
            let labels = self.config.labels.unwrap_or_default();
            let mut ports = Vec::new();
            for (key, bindings) in self
                .network_settings
                .and_then(|settings| settings.ports)
                .unwrap_or_default()
            {
                let (number, protocol) = key.split_once('/').unwrap_or((key.as_str(), "tcp"));
                let protocol = match protocol {
                    "udp" => Protocol::Udp,
                    "sctp" => Protocol::Sctp,
                    _ => Protocol::Tcp,
                };
                let Ok(container_port) = number.parse::<u16>() else {
                    continue;
                };
                for binding in bindings.unwrap_or_default() {
                    let Some(host_port) = binding.host_port.and_then(|port| port.parse().ok())
                    else {
                        continue;
                    };
                    ports.push(Port {
                        host_ip: binding.host_ip.unwrap_or_default(),
                        host_port,
                        container_port,
                        protocol,
                    });
                }
            }
            // The engine writes a zero time for a container that never ran.
            let started_at = self
                .state
                .started_at
                .and_then(|at| at.parse::<Timestamp>().ok())
                .filter(|at| at.as_second() > 0);
            Some(Container {
                name: self.name.trim_start_matches('/').to_owned(),
                id: self.id,
                image: self.config.image,
                state,
                health: self
                    .state
                    .health
                    .and_then(|health| Health::parse(&health.status)),
                exit_code: self.state.exit_code,
                started_at,
                ports: published(ports),
                project: labels.get(PROJECT_LABEL).cloned(),
                working_dir: labels.get(WORKING_DIR_LABEL).cloned(),
                config_files: list(&labels, CONFIG_FILES_LABEL),
                env_files: list(&labels, ENV_FILE_LABEL),
            })
        }
    }
}

/// What a line of `docker events --format json` is about: a container and
/// what happened to it, such as `start` or `health_status: healthy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub id: String,
    pub action: String,
}

impl Event {
    /// Whether the container's process started, so its log goes on.
    pub fn started(&self) -> bool {
        self.action == "start" || self.action == "restart"
    }
}

/// Reads one line of `docker events --format json`, if it is about a
/// container.
pub fn parse_event(line: &str) -> Option<Event> {
    #[derive(serde::Deserialize)]
    struct Actor {
        #[serde(rename = "ID")]
        id: String,
    }
    #[derive(serde::Deserialize)]
    struct Line {
        #[serde(rename = "Type")]
        kind: Option<String>,
        #[serde(rename = "Action")]
        action: String,
        #[serde(rename = "Actor")]
        actor: Actor,
    }
    let line: Line = serde_json::from_str(line.trim()).ok()?;
    (line.kind.as_deref().unwrap_or("container") == "container").then_some(Event {
        id: line.actor.id,
        action: line.action,
    })
}

/// What the tab can do to one container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
    /// Removes it, stopping it first if it runs.
    Remove,
}

impl ContainerAction {
    /// The `docker` arguments that do it to the container `id`.
    pub fn args(self, id: &str) -> Vec<String> {
        let verb: &[&str] = match self {
            Self::Start => &["start"],
            Self::Stop => &["stop"],
            Self::Restart => &["restart"],
            Self::Remove => &["rm", "--force"],
        };
        verb.iter()
            .copied()
            .chain([id])
            .map(str::to_owned)
            .collect()
    }
}

/// A compose project, as its containers' labels describe it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    /// The folder compose was started in.
    pub working_dir: Option<String>,
    /// The compose files it was started from.
    pub config_files: Vec<String>,
    /// The environment files it was started with.
    pub env_files: Vec<String>,
}

/// What the tab can do to a whole compose project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeAction {
    /// Starts every service, creating what is missing, in the background.
    Up,
    Stop,
    /// Stops and removes its containers and networks.
    Down,
}

impl ComposeAction {
    /// The `docker` arguments that do it to `project`. Bringing a project up
    /// needs its files, which compose reads again from where it was started;
    /// the others find its containers by the project's name.
    pub fn args(self, project: &Project) -> Vec<String> {
        let mut args: Vec<String> = vec!["compose".into(), "-p".into(), project.name.clone()];
        match self {
            Self::Up => {
                if let Some(dir) = &project.working_dir {
                    args.extend(["--project-directory".into(), dir.clone()]);
                }
                for file in &project.config_files {
                    args.extend(["-f".into(), file.clone()]);
                }
                for file in &project.env_files {
                    args.extend(["--env-file".into(), file.clone()]);
                }
                args.extend(["up".into(), "-d".into()]);
            }
            Self::Stop => args.push("stop".into()),
            Self::Down => args.push("down".into()),
        }
        args
    }
}

/// What the engine says a container is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Created,
    Running,
    Paused,
    Restarting,
    Removing,
    Exited,
    Dead,
}

impl RunState {
    /// The state the engine names, or `None` for one tern does not know.
    pub fn parse(state: &str) -> Option<Self> {
        Some(match state {
            "created" => Self::Created,
            "running" => Self::Running,
            "paused" => Self::Paused,
            "restarting" => Self::Restarting,
            "removing" => Self::Removing,
            "exited" | "stopped" => Self::Exited,
            "dead" => Self::Dead,
            _ => return None,
        })
    }

    /// Whether the container has a process the user can stop or restart.
    pub fn is_up(self) -> bool {
        matches!(self, Self::Running | Self::Paused | Self::Restarting)
    }
}

/// What a container's health check last said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Starting,
    Healthy,
    Unhealthy,
}

impl Health {
    /// The health the engine names. `none`, or one tern does not know, is
    /// no health check.
    pub fn parse(health: &str) -> Option<Self> {
        Some(match health {
            "starting" => Self::Starting,
            "healthy" => Self::Healthy,
            "unhealthy" => Self::Unhealthy,
            _ => return None,
        })
    }
}

/// How a port is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Protocol {
    Tcp,
    Udp,
    Sctp,
}

/// A container port published on the Mac.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    /// The address it is bound to, empty or a wildcard for every address.
    pub host_ip: String,
    pub host_port: u16,
    pub container_port: u16,
    pub protocol: Protocol,
}

impl Port {
    /// The host a browser reaches it at: `localhost` for every address or
    /// the loopback one, else its own address.
    fn host(&self) -> String {
        match self.host_ip.as_str() {
            "" | "0.0.0.0" | "::" | "127.0.0.1" | "::1" | "localhost" => "localhost".into(),
            ip if ip.contains(':') => format!("[{ip}]"),
            ip => ip.to_owned(),
        }
    }

    /// The address that opens it in a browser. A UDP or SCTP port has none.
    pub fn url(&self) -> Option<String> {
        (self.protocol == Protocol::Tcp)
            .then(|| format!("http://{}:{}", self.host(), self.host_port))
    }
}

/// The ports to show for a container: only published ones, once each,
/// though the engine lists a port bound on every IPv4 and IPv6 address
/// twice, in the order of their numbers on the Mac.
pub fn published(ports: impl IntoIterator<Item = Port>) -> Vec<Port> {
    let mut shown: Vec<Port> = Vec::new();
    for port in ports {
        if port.host_port == 0 {
            continue;
        }
        let same = |other: &Port| {
            other.host_port == port.host_port
                && other.protocol == port.protocol
                && other.host() == port.host()
        };
        if !shown.iter().any(same) {
            shown.push(port);
        }
    }
    shown.sort_by(|a, b| {
        (a.host_port, a.protocol, a.container_port).cmp(&(
            b.host_port,
            b.protocol,
            b.container_port,
        ))
    });
    shown
}

/// A container as the tab shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub id: String,
    /// Its name, without the slash the engine puts before it.
    pub name: String,
    pub image: String,
    pub state: RunState,
    pub health: Option<Health>,
    /// How its last run ended, once it has ended.
    pub exit_code: Option<i64>,
    /// When its current run started, while it runs.
    pub started_at: Option<Timestamp>,
    /// Its published ports, as [`published`] gives them.
    pub ports: Vec<Port>,
    /// The compose project it belongs to.
    pub project: Option<String>,
    /// The folder compose started the project in.
    pub working_dir: Option<String>,
    /// The compose files the project was started from.
    pub config_files: Vec<String>,
    /// The environment files the project was started with.
    pub env_files: Vec<String>,
}

impl Container {
    pub fn status(&self) -> Status {
        Status::of(self.state, self.health, self.exit_code)
    }

    /// How long it has been running, while it runs.
    pub fn uptime(&self, now: Timestamp) -> Option<Elapsed> {
        if self.state != RunState::Running {
            return None;
        }
        Some(Elapsed::between(self.started_at?, now))
    }
}

/// How a container's state reads, with its health folded in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Running,
    /// Running, and its health check has not passed yet.
    Starting,
    /// Running, and its health check fails.
    Unhealthy,
    Restarting,
    Paused,
    Created,
    /// Stopped, with how its last run ended when known.
    Exited(Option<i64>),
    Dead,
    Removing,
}

impl Status {
    pub fn of(state: RunState, health: Option<Health>, exit_code: Option<i64>) -> Self {
        match state {
            RunState::Running => match health {
                Some(Health::Unhealthy) => Self::Unhealthy,
                Some(Health::Starting) => Self::Starting,
                Some(Health::Healthy) | None => Self::Running,
            },
            RunState::Restarting => Self::Restarting,
            RunState::Paused => Self::Paused,
            RunState::Created => Self::Created,
            RunState::Exited => Self::Exited(exit_code),
            RunState::Dead => Self::Dead,
            RunState::Removing => Self::Removing,
        }
    }

    /// The color of its dot. A run that ended in failure reads as one.
    pub fn tone(self) -> Tone {
        match self {
            Self::Running => Tone::Success,
            Self::Starting | Self::Restarting | Self::Paused => Tone::Warning,
            Self::Unhealthy | Self::Dead => Tone::Danger,
            Self::Exited(Some(code)) if code != 0 => Tone::Danger,
            Self::Exited(_) | Self::Created | Self::Removing => Tone::Muted,
        }
    }
}

/// A span of time, in the largest whole unit that fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elapsed {
    Seconds(u64),
    Minutes(u64),
    Hours(u64),
    Days(u64),
}

impl Elapsed {
    /// The time from `since` to `now`, none when `since` is later.
    pub fn between(since: Timestamp, now: Timestamp) -> Self {
        let seconds = now.as_second().saturating_sub(since.as_second()).max(0) as u64;
        match seconds {
            0..60 => Self::Seconds(seconds),
            60..3600 => Self::Minutes(seconds / 60),
            3600..86400 => Self::Hours(seconds / 3600),
            _ => Self::Days(seconds / 86400),
        }
    }
}

/// The containers of one compose project, or those of none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group<'a> {
    /// The project's name, `None` for containers no project started.
    pub project: Option<&'a str>,
    /// Whether the project was started in the thread's folder.
    pub here: bool,
    pub containers: Vec<&'a Container>,
}

impl Group<'_> {
    /// The compose project, as its first container that names its files
    /// describes it.
    pub fn compose_project(&self) -> Option<Project> {
        let name = self.project?;
        let described = self
            .containers
            .iter()
            .find(|container| !container.config_files.is_empty())
            .or(self.containers.first())?;
        Some(Project {
            name: name.to_owned(),
            working_dir: described.working_dir.clone(),
            config_files: described.config_files.clone(),
            env_files: described.env_files.clone(),
        })
    }
}

/// How closely a project's folder matches the thread's folders: by the
/// place of the first folder it is, or is inside of.
fn closeness(working_dir: Option<&str>, folders: &[&str]) -> Option<usize> {
    let working_dir = Path::new(working_dir?);
    folders
        .iter()
        .position(|folder| !folder.is_empty() && working_dir.starts_with(folder))
}

/// `containers` grouped by compose project. Projects started in one of
/// `folders`, the thread's worktree and then its project's folder, come
/// first and are marked, the closest match first; then the other projects
/// by name; then containers of no project. Containers go by name in each.
pub fn group<'a>(containers: &'a [Container], folders: &[&str]) -> Vec<Group<'a>> {
    let mut groups: Vec<(Option<usize>, Group<'a>)> = Vec::new();
    for container in containers {
        let project = container.project.as_deref();
        match groups
            .iter_mut()
            .find(|(_, group)| group.project == project)
        {
            Some((closest, group)) => {
                let close = closeness(container.working_dir.as_deref(), folders);
                if project.is_some() && close.is_some() && (closest.is_none() || close < *closest) {
                    *closest = close;
                }
                group.containers.push(container);
            }
            None => {
                let close = project.and(closeness(container.working_dir.as_deref(), folders));
                groups.push((
                    close,
                    Group {
                        project,
                        here: false,
                        containers: vec![container],
                    },
                ));
            }
        }
    }
    groups.sort_by(|(a_close, a), (b_close, b)| {
        let rank = |close: &Option<usize>, group: &Group| match (close, group.project) {
            (Some(close), _) => (0, *close),
            (None, Some(_)) => (1, 0),
            (None, None) => (2, 0),
        };
        rank(a_close, a)
            .cmp(&rank(b_close, b))
            .then_with(|| a.project.cmp(&b.project))
    });
    groups
        .into_iter()
        .map(|(close, mut group)| {
            group.here = close.is_some();
            group
                .containers
                .sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
            group
        })
        .collect()
}

/// How much of a container's log is kept, in UTF-16 units: older output is
/// dropped past it.
pub const LOG_LIMIT: usize = 256 * 1024;

/// The log of one container as it streams in, in its colors, kept within a
/// limit.
#[derive(Debug, Clone)]
pub struct LogBuffer {
    output: CommandOutput,
    /// The start of a character the last chunk ended in the middle of.
    partial: Vec<u8>,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::with_limit(LOG_LIMIT)
    }
}

impl LogBuffer {
    pub fn with_limit(max_units: usize) -> Self {
        Self {
            output: CommandOutput::with_limit(max_units),
            partial: Vec::new(),
        }
    }

    /// Adds a chunk of the log as the engine sent it. A character split
    /// between chunks is kept until the rest of it arrives.
    pub fn push(&mut self, bytes: &[u8]) {
        let mut input = std::mem::take(&mut self.partial);
        input.extend_from_slice(bytes);
        let mut text = String::with_capacity(input.len());
        let mut rest = input.as_slice();
        loop {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    text.push_str(valid);
                    break;
                }
                Err(error) => {
                    let (valid, after) = rest.split_at(error.valid_up_to());
                    // Checked just above.
                    text.push_str(std::str::from_utf8(valid).unwrap_or_default());
                    match error.error_len() {
                        Some(len) => {
                            text.push(char::REPLACEMENT_CHARACTER);
                            rest = &after[len..];
                        }
                        None => {
                            self.partial = after.to_vec();
                            break;
                        }
                    }
                }
            }
        }
        self.output.push(&text);
    }

    /// The lines to show, oldest first, without the empty line after the
    /// last newline.
    pub fn lines(&self) -> impl Iterator<Item = &Line> {
        self.output.lines().take(self.line_count())
    }

    /// How many lines [`Self::lines`] gives.
    pub fn line_count(&self) -> usize {
        let count = self.output.line_count();
        match self.output.lines().last() {
            Some(last) if last.runs().is_empty() => count - 1,
            _ => count,
        }
    }

    /// Whether older output was dropped to stay within the limit.
    pub fn truncated(&self) -> bool {
        self.output.truncated()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(name: &str, project: Option<(&str, &str)>) -> Container {
        Container {
            id: format!("id-{name}"),
            name: name.into(),
            image: "alpine".into(),
            state: RunState::Running,
            health: None,
            exit_code: None,
            started_at: None,
            ports: Vec::new(),
            project: project.map(|(project, _)| project.to_owned()),
            working_dir: project.map(|(_, dir)| dir.to_owned()),
            config_files: Vec::new(),
            env_files: Vec::new(),
        }
    }

    fn shown<'a>(groups: &[Group<'a>]) -> Vec<(Option<&'a str>, bool, Vec<&'a str>)> {
        groups
            .iter()
            .map(|group| {
                let names = group.containers.iter().map(|c| c.name.as_str()).collect();
                (group.project, group.here, names)
            })
            .collect()
    }

    #[test]
    fn groups_by_project_with_loose_containers_last() {
        let containers = [
            container("redis", None),
            container("web-2", Some(("web", "/code/web"))),
            container("api-db", Some(("api", "/code/api"))),
            container("web-1", Some(("web", "/code/web"))),
            container("adminer", None),
        ];
        assert_eq!(
            shown(&group(&containers, &[])),
            [
                (Some("api"), false, vec!["api-db"]),
                (Some("web"), false, vec!["web-1", "web-2"]),
                (None, false, vec!["adminer", "redis"]),
            ]
        );
    }

    #[test]
    fn the_threads_project_comes_first_and_is_marked() {
        let containers = [
            container("api-db", Some(("api", "/code/api"))),
            container("shop-db", Some(("shop", "/code/shop/docker"))),
            container("loose", None),
        ];
        // The compose file sits in a folder inside the thread's.
        assert_eq!(
            shown(&group(&containers, &["/code/shop/"])),
            [
                (Some("shop"), true, vec!["shop-db"]),
                (Some("api"), false, vec!["api-db"]),
                (None, false, vec!["loose"]),
            ]
        );
        // A folder that only shares a prefix is not the project's.
        assert_eq!(
            shown(&group(&containers, &["/code/sho"]))[0],
            (Some("api"), false, vec!["api-db"])
        );
    }

    #[test]
    fn the_worktree_comes_before_the_projects_folder() {
        let containers = [
            container("main-db", Some(("main", "/code/app"))),
            container("feature-db", Some(("feature", "/wt/app/feature"))),
            container("other-db", Some(("other", "/code/other"))),
        ];
        assert_eq!(
            shown(&group(&containers, &["/wt/app/feature", "/code/app"])),
            [
                (Some("feature"), true, vec!["feature-db"]),
                (Some("main"), true, vec!["main-db"]),
                (Some("other"), false, vec!["other-db"]),
            ]
        );
    }

    #[test]
    fn loose_containers_never_match_the_thread() {
        let mut loose = container("loose", None);
        loose.working_dir = Some("/code/app".into());
        let containers = [loose, container("api", Some(("api", "/code/api")))];
        assert_eq!(
            shown(&group(&containers, &["/code/app"])),
            [
                (Some("api"), false, vec!["api"]),
                (None, false, vec!["loose"]),
            ]
        );
    }

    #[test]
    fn health_folds_into_a_running_state() {
        let status = |state, health| Status::of(state, health, None);
        assert_eq!(status(RunState::Running, None), Status::Running);
        assert_eq!(
            status(RunState::Running, Some(Health::Healthy)),
            Status::Running
        );
        assert_eq!(
            status(RunState::Running, Some(Health::Starting)),
            Status::Starting
        );
        assert_eq!(
            status(RunState::Running, Some(Health::Unhealthy)),
            Status::Unhealthy
        );
        // A stopped container's last health no longer counts.
        assert_eq!(
            Status::of(RunState::Exited, Some(Health::Unhealthy), Some(0)),
            Status::Exited(Some(0))
        );
        assert_eq!(
            status(RunState::Restarting, Some(Health::Healthy)),
            Status::Restarting
        );
    }

    #[test]
    fn each_status_has_a_tone() {
        assert_eq!(Status::Running.tone(), Tone::Success);
        assert_eq!(Status::Starting.tone(), Tone::Warning);
        assert_eq!(Status::Restarting.tone(), Tone::Warning);
        assert_eq!(Status::Unhealthy.tone(), Tone::Danger);
        assert_eq!(Status::Exited(Some(0)).tone(), Tone::Muted);
        assert_eq!(Status::Exited(None).tone(), Tone::Muted);
        assert_eq!(Status::Exited(Some(137)).tone(), Tone::Danger);
        assert_eq!(Status::Created.tone(), Tone::Muted);
    }

    #[test]
    fn uptime_counts_only_while_running() {
        let started: Timestamp = "2026-11-30T09:00:00Z".parse().unwrap();
        let mut running = container("web", None);
        running.started_at = Some(started);
        let at = |time: &str| time.parse::<Timestamp>().unwrap();
        assert_eq!(
            running.uptime(at("2026-11-30T09:00:42Z")),
            Some(Elapsed::Seconds(42))
        );
        assert_eq!(
            running.uptime(at("2026-11-30T09:59:59Z")),
            Some(Elapsed::Minutes(59))
        );
        assert_eq!(
            running.uptime(at("2026-11-30T12:30:00Z")),
            Some(Elapsed::Hours(3))
        );
        assert_eq!(
            running.uptime(at("2026-12-02T10:00:00Z")),
            Some(Elapsed::Days(2))
        );
        // A clock behind the engine's reads as just started.
        assert_eq!(
            running.uptime(at("2026-11-30T08:59:00Z")),
            Some(Elapsed::Seconds(0))
        );
        running.state = RunState::Exited;
        assert_eq!(running.uptime(at("2026-11-30T10:00:00Z")), None);
    }

    fn port(ip: &str, host: u16, container: u16, protocol: Protocol) -> Port {
        Port {
            host_ip: ip.into(),
            host_port: host,
            container_port: container,
            protocol,
        }
    }

    #[test]
    fn a_port_opens_on_localhost_unless_bound_elsewhere() {
        let url = |ip, protocol| port(ip, 8080, 80, protocol).url();
        assert_eq!(
            url("0.0.0.0", Protocol::Tcp).as_deref(),
            Some("http://localhost:8080")
        );
        assert_eq!(
            url("::", Protocol::Tcp).as_deref(),
            Some("http://localhost:8080")
        );
        assert_eq!(
            url("127.0.0.1", Protocol::Tcp).as_deref(),
            Some("http://localhost:8080")
        );
        assert_eq!(
            url("", Protocol::Tcp).as_deref(),
            Some("http://localhost:8080")
        );
        assert_eq!(
            url("192.168.1.20", Protocol::Tcp).as_deref(),
            Some("http://192.168.1.20:8080")
        );
        assert_eq!(
            url("fd00::2", Protocol::Tcp).as_deref(),
            Some("http://[fd00::2]:8080")
        );
        assert_eq!(url("0.0.0.0", Protocol::Udp), None);
    }

    #[test]
    fn published_ports_show_once_in_order() {
        let ports = published([
            port("0.0.0.0", 5432, 5432, Protocol::Tcp),
            port("::", 5432, 5432, Protocol::Tcp),
            port("", 0, 9000, Protocol::Tcp),
            port("0.0.0.0", 3000, 3000, Protocol::Tcp),
            port("0.0.0.0", 3000, 3000, Protocol::Udp),
        ]);
        assert_eq!(
            ports,
            [
                port("0.0.0.0", 3000, 3000, Protocol::Tcp),
                port("0.0.0.0", 3000, 3000, Protocol::Udp),
                port("0.0.0.0", 5432, 5432, Protocol::Tcp),
            ]
        );
    }

    fn log_lines(log: &LogBuffer) -> Vec<String> {
        log.lines()
            .map(|line| line.runs().iter().map(|run| run.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn a_log_keeps_its_latest_output_within_the_limit() {
        let mut log = LogBuffer::with_limit(100);
        for line in 0..100 {
            log.push(format!("line {line:02}\n").as_bytes());
        }
        let lines = log_lines(&log);
        assert!(log.truncated());
        assert_eq!(lines.last().map(String::as_str), Some("line 99"));
        assert!(!lines.contains(&"line 00".to_owned()));
        let kept: usize = lines.iter().map(String::len).sum();
        assert!(kept <= 100, "kept {kept} units");
        assert_eq!(log.line_count(), lines.len());
    }

    #[test]
    fn a_log_under_the_limit_keeps_everything() {
        let mut log = LogBuffer::default();
        log.push(b"one\ntwo\n");
        log.push(b"thr");
        assert_eq!(log_lines(&log), ["one", "two", "thr"]);
        assert!(!log.truncated());
    }

    #[test]
    fn a_character_split_between_chunks_is_joined() {
        let mut log = LogBuffer::default();
        let text = "한글\n".as_bytes();
        log.push(&text[..2]);
        log.push(&text[2..]);
        log.push(b"\xff ok\n");
        assert_eq!(log_lines(&log), ["한글", "\u{fffd} ok"]);
    }

    // Not on Windows: the `the_chosen_cli_comes_first_then_path_then_known_places` below covers it.
    #[cfg(unix)]
    #[test]
    fn the_chosen_cli_comes_first_then_path_then_known_places() {
        let home = Path::new("/Users/me");
        let found = binary_candidates(
            Some("~/bin/docker"),
            Some("/usr/bin::relative:/opt/homebrew/bin:/usr/bin"),
            Some(home),
        );
        let paths: Vec<&str> = found.iter().filter_map(|path| path.to_str()).collect();
        assert_eq!(
            paths,
            [
                "/Users/me/bin/docker",
                "/usr/bin/docker",
                "/opt/homebrew/bin/docker",
                "/Applications/Docker.app/Contents/Resources/bin/docker",
                "/usr/local/bin/docker",
                "/Users/me/.orbstack/bin/docker",
                "/Users/me/.rd/bin/docker",
            ]
        );
        // With nothing chosen, the automatic places alone.
        let automatic = binary_candidates(Some("  "), None, None);
        assert_eq!(
            automatic.first().map(PathBuf::as_path),
            Some(Path::new(
                "/Applications/Docker.app/Contents/Resources/bin/docker"
            ))
        );
        assert_eq!(automatic.len(), 3);
    }

    // Not on macOS, Linux: the `the_chosen_cli_comes_first_then_path_then_known_places` above covers it.
    #[cfg(windows)]
    #[test]
    fn the_chosen_cli_comes_first_then_path_then_known_places() {
        let desktop =
            tern_core::dirs::program_files().join(r"Docker\Docker\resources\bin\docker.exe");
        let found = binary_candidates(
            Some(r"~\bin\docker.exe"),
            Some(r"D:\Tools\docker;relative"),
            Some(Path::new(r"C:\Users\Jo")),
        );
        assert_eq!(found[0], Path::new(r"C:\Users\Jo\bin\docker.exe"));
        let place = |path: &Path| found.iter().position(|found| found == path);
        let on_path = place(Path::new(r"D:\Tools\docker\docker.exe"));
        assert!(on_path.is_some() && on_path < place(&desktop), "{found:?}");
        // With nothing chosen, the automatic places alone.
        let automatic = binary_candidates(Some("  "), None, None);
        assert_eq!(automatic.first(), Some(&desktop));
    }

    #[test]
    fn reads_the_ids_docker_ps_lists() {
        assert_eq!(
            parse_ps(include_str!("fixtures/ps.jsonl")),
            ["4f1c2b3a9d8e", "9a8b7c6d5e4f"]
        );
        assert!(parse_ps("").is_empty());
    }

    #[test]
    fn reads_containers_from_docker_inspect() {
        let containers = parse_inspect(include_str!("fixtures/inspect.json"));
        assert_eq!(containers.len(), 3);
        let sleeper = &containers[0];
        assert_eq!(sleeper.name, "tern-docker-check-sleeper-1");
        assert_eq!(sleeper.image, "alpine:3.20");
        assert_eq!(sleeper.status(), Status::Unhealthy);
        assert_eq!(
            sleeper.started_at,
            Some("2026-11-30T01:00:01.123456789Z".parse().unwrap())
        );
        assert_eq!(sleeper.project.as_deref(), Some("tern-docker-check"));
        assert_eq!(sleeper.working_dir.as_deref(), Some("/scratch"));
        assert_eq!(
            sleeper.config_files,
            ["/scratch/compose.yaml", "/scratch/compose.override.yaml"]
        );
        assert_eq!(sleeper.env_files, ["/scratch/.env"]);
        let urls: Vec<Option<String>> = sleeper.ports.iter().map(Port::url).collect();
        assert_eq!(urls, [None, Some("http://localhost:18080".into())]);

        let loose = &containers[1];
        assert_eq!(loose.status(), Status::Exited(Some(137)));
        assert_eq!(loose.project, None);
        assert!(loose.ports.is_empty());

        let fresh = &containers[2];
        assert_eq!(fresh.status(), Status::Created);
        assert_eq!(fresh.started_at, None);
        assert!(parse_inspect("[]").is_empty());
        assert!(parse_inspect("Error: No such object").is_empty());
    }

    #[test]
    fn reads_container_events_only() {
        let events: Vec<Event> = include_str!("fixtures/events.jsonl")
            .lines()
            .filter_map(parse_event)
            .collect();
        assert_eq!(events.len(), 2);
        assert!(events[0].started());
        assert_eq!(events[1].action, "health_status: healthy");
        assert!(!events[1].started());
    }

    #[test]
    fn reads_the_version_with_or_without_the_engine() {
        assert_eq!(
            parse_version(include_str!("fixtures/version.json")),
            Some(Version {
                client: "29.1.2".into(),
                server: Some("29.1.2".into())
            })
        );
        assert_eq!(
            parse_version(include_str!("fixtures/version-no-server.json")),
            Some(Version {
                client: "29.10.1".into(),
                server: None
            })
        );
        assert_eq!(parse_version("docker: command not found"), None);
    }

    #[test]
    fn container_actions_name_the_container() {
        assert_eq!(ContainerAction::Start.args("abc"), ["start", "abc"]);
        assert_eq!(ContainerAction::Restart.args("abc"), ["restart", "abc"]);
        assert_eq!(
            ContainerAction::Remove.args("abc"),
            ["rm", "--force", "abc"]
        );
    }

    #[test]
    fn bringing_a_project_up_reads_its_files_again() {
        let containers = parse_inspect(include_str!("fixtures/inspect.json"));
        let groups = group(&containers, &["/scratch"]);
        let project = groups[0].compose_project().unwrap();
        assert_eq!(
            ComposeAction::Up.args(&project),
            [
                "compose",
                "-p",
                "tern-docker-check",
                "--project-directory",
                "/scratch",
                "-f",
                "/scratch/compose.yaml",
                "-f",
                "/scratch/compose.override.yaml",
                "--env-file",
                "/scratch/.env",
                "up",
                "-d",
            ]
        );
        assert_eq!(
            ComposeAction::Down.args(&project),
            ["compose", "-p", "tern-docker-check", "down"]
        );
        assert_eq!(
            ComposeAction::Stop.args(&project),
            ["compose", "-p", "tern-docker-check", "stop"]
        );
        // Loose containers have no project to act on.
        assert_eq!(groups[1].compose_project(), None);
    }
}
