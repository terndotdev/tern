//! Runs the `docker` CLI off the UI thread for the Docker tab.
//!
//! The CLI follows the user's own setup (`docker context`, `DOCKER_HOST`, the
//! compose plugin), so the tab runs it rather than talking to an engine
//! itself. Every call has a timeout. `docker events` and `docker logs -f` run
//! as child processes that end when the tab or the selection goes away, and
//! their output is buffered within a limit before it reaches the UI.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::{self as docker, ComposeAction, Container, ContainerAction, Project, Version};
use tern_core::cli::{CheckError, error_text, is_executable};
use tern_core::dirs;
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// How long reading the containers may take.
const LIST_TIMEOUT: Duration = Duration::from_secs(20);
/// How long starting, stopping or removing one container may take. A stop
/// waits ten seconds before it kills.
const ACTION_TIMEOUT: Duration = Duration::from_secs(60);
/// How long bringing a compose project up may take, pulls included.
const COMPOSE_UP_TIMEOUT: Duration = Duration::from_secs(600);
/// How long stopping or taking down a compose project may take.
const COMPOSE_TIMEOUT: Duration = Duration::from_secs(120);
/// How long checking a chosen CLI may take.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// How many lines of a log to show when it opens.
const LOG_TAIL: &str = "1000";
/// How often streamed log output goes to the UI.
const LOG_FLUSH: Duration = Duration::from_millis(50);
/// The most log output held between flushes; older bytes are dropped.
const LOG_PENDING_LIMIT: usize = 1024 * 1024;
/// How long events rest before the containers are read again.
const REFRESH_DELAY: Duration = Duration::from_millis(150);

/// Where the CLI stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Looking,
    /// The local worker could not start. Retry needs a new worker.
    StartFailed(String),
    /// No `docker` CLI was found.
    NotFound,
    /// The CLI could not reach an engine, with what it said.
    NotRunning(String),
    /// The CLI answers, from the path it was found at.
    Ready(PathBuf),
}

/// What an action is done to, to show it busy until it ends.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    Container(String),
    Project(String),
}

/// What the CLI reports to the UI.
#[derive(Debug)]
pub enum Event {
    Status(Status),
    Containers(Vec<Container>),
    /// More of the log of the container followed.
    Log(String, Vec<u8>),
    /// The log of the container followed stopped, as its container did.
    LogEnded(String),
    /// An action ended, with the CLI's error when it failed.
    ActionEnded(Target, Option<String>),
}

enum Request {
    Retry,
    Container(ContainerAction, String),
    Compose(ComposeAction, Project),
    FollowLogs(Option<String>),
}

/// What the runtime's own tasks report to it.
enum Internal {
    Changed(docker::Event),
    EventsEnded,
    LogEnded(String),
    Refresh,
}

/// What the CLI's thread reports, until the UI drops it.
pub type Events = mpsc::UnboundedReceiver<Event>;

/// The UI's handle to the CLI's thread. Dropping the event receiver stops
/// the thread and the processes it runs.
#[derive(Debug, Clone)]
pub struct Docker {
    requests: mpsc::UnboundedSender<Request>,
}

impl Docker {
    /// Looks for the CLI, the `chosen` path first, and follows its
    /// containers.
    pub fn start(chosen: Option<String>) -> (Self, Events) {
        Self::start_with(
            chosen,
            |run| {
                std::thread::Builder::new()
                    .name("tern-docker".into())
                    .spawn(run)
                    .map(|_| ())
            },
            || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
            },
        )
    }

    fn start_with(
        chosen: Option<String>,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
        runtime: impl FnOnce() -> std::io::Result<tokio::runtime::Runtime> + Send + 'static,
    ) -> (Self, Events) {
        let (events, receiver) = mpsc::unbounded_channel();
        let (requests, pending) = mpsc::unbounded_channel();
        let worker = events.clone();
        if let Err(error) = spawn(Box::new(move || {
            let runtime = match runtime() {
                Ok(runtime) => runtime,
                Err(error) => {
                    drop(pending);
                    let _ = worker.send(Event::Status(Status::StartFailed(error.to_string())));
                    return;
                }
            };
            runtime.block_on(async {
                let mut runner = Runner::new(chosen, worker.clone(), pending);
                tokio::select! {
                    () = worker.closed() => {}
                    () = runner.run() => {}
                }
                // Dropping the runner kills the processes it runs.
            });
        })) {
            let _ = events.send(Event::Status(Status::StartFailed(error.to_string())));
        }
        (Self { requests }, receiver)
    }

    /// A handle whose requests reach no CLI, for examples and tests: what
    /// it is asked is dropped.
    #[cfg(any(test, feature = "testing"))]
    pub fn detached() -> Self {
        let (requests, _) = mpsc::unbounded_channel();
        Self { requests }
    }

    /// Looks for the CLI and the engine again.
    /// Returns false if the worker is gone and needs to be started again.
    pub fn retry(&self) -> bool {
        self.requests.send(Request::Retry).is_ok()
    }

    pub fn container(&self, action: ContainerAction, id: String) {
        let _ = self.requests.send(Request::Container(action, id));
    }

    pub fn compose(&self, action: ComposeAction, project: Project) {
        let _ = self.requests.send(Request::Compose(action, project));
    }

    /// Streams the log of the container `id`, or of none.
    pub fn follow_logs(&self, id: Option<String>) {
        let _ = self.requests.send(Request::FollowLogs(id));
    }
}

/// The log being followed.
struct Follow {
    id: String,
    /// Streams it while the container runs.
    task: Option<JoinHandle<()>>,
    /// When the stream last ended, to go on from there once the container
    /// starts again.
    ended_at: Option<i64>,
}

struct Runner {
    chosen: Option<String>,
    events: mpsc::UnboundedSender<Event>,
    requests: mpsc::UnboundedReceiver<Request>,
    internal_tx: mpsc::UnboundedSender<Internal>,
    internal: mpsc::UnboundedReceiver<Internal>,
    binary: Option<PathBuf>,
    watcher: Option<JoinHandle<()>>,
    follow: Option<Follow>,
    actions: Vec<JoinHandle<()>>,
}

impl Drop for Runner {
    fn drop(&mut self) {
        // Each task's process is killed as the task drops it.
        for task in self
            .watcher
            .take()
            .into_iter()
            .chain(self.follow.take().and_then(|follow| follow.task))
            .chain(self.actions.drain(..))
        {
            task.abort();
        }
    }
}

impl Runner {
    fn new(
        chosen: Option<String>,
        events: mpsc::UnboundedSender<Event>,
        requests: mpsc::UnboundedReceiver<Request>,
    ) -> Self {
        let (internal_tx, internal) = mpsc::unbounded_channel();
        Self {
            chosen,
            events,
            requests,
            internal_tx,
            internal,
            binary: None,
            watcher: None,
            follow: None,
            actions: Vec::new(),
        }
    }

    fn send(&self, event: Event) {
        let _ = self.events.send(event);
    }

    async fn run(&mut self) {
        loop {
            if self.connect().await {
                self.follow_engine().await;
            }
            // Wait for the user to retry, keeping the log the user picked.
            loop {
                match self.requests.recv().await {
                    None => return,
                    Some(Request::Retry) => break,
                    Some(Request::FollowLogs(id)) => self.set_follow(id),
                    Some(_) => {}
                }
            }
        }
    }

    /// Finds the CLI and reads the containers. Says whether the engine
    /// answered.
    async fn connect(&mut self) -> bool {
        self.send(Event::Status(Status::Looking));
        let Some(binary) = locate(self.chosen.as_deref()) else {
            self.binary = None;
            self.send(Event::Status(Status::NotFound));
            return false;
        };
        self.binary = Some(binary.clone());
        match list(&binary).await {
            Ok(containers) => {
                self.send(Event::Containers(containers));
                self.send(Event::Status(Status::Ready(binary)));
                true
            }
            Err(error) => {
                self.send(Event::Status(Status::NotRunning(error)));
                false
            }
        }
    }

    /// Follows the engine's events and the user's requests until the engine
    /// stops answering.
    async fn follow_engine(&mut self) {
        self.watch();
        if let Some(follow) = &self.follow {
            let id = follow.id.clone();
            self.start_log(id, None);
        }
        let mut refresh_at: Option<Instant> = None;
        loop {
            let wait = async {
                match refresh_at {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                request = self.requests.recv() => match request {
                    None => return,
                    Some(Request::Retry) => refresh_at = Some(Instant::now()),
                    Some(Request::Container(action, id)) => self.act_on_container(action, id),
                    Some(Request::Compose(action, project)) => self.act_on_project(action, project),
                    Some(Request::FollowLogs(id)) => self.set_follow(id),
                },
                Some(internal) = self.internal.recv() => match internal {
                    Internal::Changed(event) => {
                        refresh_at.get_or_insert_with(|| Instant::now() + REFRESH_DELAY);
                        self.resume_log(&event);
                    }
                    Internal::Refresh => {
                        refresh_at.get_or_insert_with(|| Instant::now() + REFRESH_DELAY);
                    }
                    Internal::LogEnded(id) => self.log_ended(id),
                    Internal::EventsEnded => {
                        // The engine went away, or the stream broke: see which.
                        if !self.refresh().await {
                            self.stop_log();
                            return;
                        }
                        self.watch();
                    }
                },
                () = wait => {
                    refresh_at = None;
                    if !self.refresh().await {
                        self.stop_log();
                        if let Some(task) = self.watcher.take() {
                            task.abort();
                        }
                        return;
                    }
                }
            }
            self.actions.retain(|task| !task.is_finished());
        }
    }

    /// Reads the containers again. Says whether the engine answered.
    async fn refresh(&mut self) -> bool {
        let Some(binary) = self.binary.clone() else {
            return false;
        };
        match list(&binary).await {
            Ok(containers) => {
                self.send(Event::Containers(containers));
                true
            }
            Err(error) => {
                self.send(Event::Status(Status::NotRunning(error)));
                false
            }
        }
    }

    /// Follows `docker events` for containers.
    fn watch(&mut self) {
        let Some(binary) = self.binary.clone() else {
            return;
        };
        if let Some(task) = self.watcher.take() {
            task.abort();
        }
        let internal = self.internal_tx.clone();
        self.watcher = Some(tokio::spawn(async move {
            let args = ["events", "--format", "json", "--filter", "type=container"];
            if let Ok(mut child) = command(&binary, args).stdout(Stdio::piped()).spawn()
                && let Some(stdout) = child.stdout.take()
            {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(event) = docker::parse_event(&line) {
                        let _ = internal.send(Internal::Changed(event));
                    }
                }
            }
            let _ = internal.send(Internal::EventsEnded);
        }));
    }

    fn act_on_container(&mut self, action: ContainerAction, id: String) {
        let timeout = ACTION_TIMEOUT;
        self.act(Target::Container(id.clone()), action.args(&id), timeout);
    }

    fn act_on_project(&mut self, action: ComposeAction, project: Project) {
        let timeout = match action {
            ComposeAction::Up => COMPOSE_UP_TIMEOUT,
            ComposeAction::Stop | ComposeAction::Down => COMPOSE_TIMEOUT,
        };
        let args = action.args(&project);
        self.act(Target::Project(project.name), args, timeout);
    }

    fn act(&mut self, target: Target, args: Vec<String>, timeout: Duration) {
        let Some(binary) = self.binary.clone() else {
            return;
        };
        let (events, internal) = (self.events.clone(), self.internal_tx.clone());
        self.actions.push(tokio::spawn(async move {
            let error = run(&binary, &args, timeout).await.err();
            let _ = events.send(Event::ActionEnded(target, error));
            let _ = internal.send(Internal::Refresh);
        }));
    }

    /// Follows the log of `id`, or of none, in place of the one followed.
    fn set_follow(&mut self, id: Option<String>) {
        self.stop_log();
        self.follow = id.map(|id| Follow {
            id,
            task: None,
            ended_at: None,
        });
        if self.binary.is_some()
            && let Some(follow) = &self.follow
        {
            let id = follow.id.clone();
            self.start_log(id, None);
        }
    }

    fn stop_log(&mut self) {
        if let Some(task) = self.follow.as_mut().and_then(|follow| follow.task.take()) {
            task.abort();
        }
    }

    /// Streams the log of `id`: its last lines, or what came after `since`.
    fn start_log(&mut self, id: String, since: Option<i64>) {
        let Some(binary) = self.binary.clone() else {
            return;
        };
        let (events, internal) = (self.events.clone(), self.internal_tx.clone());
        let mut args = vec!["logs".to_owned(), "--follow".to_owned()];
        match since {
            Some(since) => args.extend(["--since".to_owned(), since.to_string()]),
            None => args.extend(["--tail".to_owned(), LOG_TAIL.to_owned()]),
        }
        args.push(id.clone());
        let task = tokio::spawn(async move {
            stream_log(&binary, &args, &id, &events).await;
            let _ = events.send(Event::LogEnded(id.clone()));
            let _ = internal.send(Internal::LogEnded(id));
        });
        if let Some(follow) = &mut self.follow {
            follow.task = Some(task);
        }
    }

    fn log_ended(&mut self, id: String) {
        if let Some(follow) = &mut self.follow
            && follow.id == id
        {
            follow.task = None;
            follow.ended_at = Some(jiff::Timestamp::now().as_second());
        }
    }

    /// Goes on with the log followed once its container starts again.
    fn resume_log(&mut self, event: &docker::Event) {
        let Some(follow) = &self.follow else {
            return;
        };
        if follow.id != event.id || follow.task.is_some() || !event.started() {
            return;
        }
        let (id, since) = (follow.id.clone(), follow.ended_at);
        self.start_log(id, since);
    }
}

/// Runs `docker logs`, sending its output on as it comes in batches, and
/// returns once the stream ends.
async fn stream_log(
    binary: &Path,
    args: &[String],
    id: &str,
    events: &mpsc::UnboundedSender<Event>,
) {
    let Ok(mut child) = command(binary, args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return;
    };
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
    let readers: Vec<JoinHandle<()>> = [
        child
            .stdout
            .take()
            .map(|out| Box::new(out) as Box<dyn AsyncRead + Send + Unpin>),
        child
            .stderr
            .take()
            .map(|err| Box::new(err) as Box<dyn AsyncRead + Send + Unpin>),
    ]
    .into_iter()
    .flatten()
    .map(|mut reader| {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut chunk = vec![0; 16 * 1024];
            while let Ok(read) = reader.read(&mut chunk).await {
                if read == 0 || tx.send(chunk[..read].to_vec()).await.is_err() {
                    break;
                }
            }
        })
    })
    .collect();
    drop(tx);
    let mut pending: Vec<u8> = Vec::new();
    let mut flush = tokio::time::interval(LOG_FLUSH);
    loop {
        tokio::select! {
            chunk = rx.recv() => match chunk {
                Some(chunk) => {
                    pending.extend_from_slice(&chunk);
                    if pending.len() > LOG_PENDING_LIMIT {
                        pending.drain(..pending.len() - LOG_PENDING_LIMIT);
                    }
                }
                None => break,
            },
            _ = flush.tick() => {
                if !pending.is_empty() {
                    let _ = events.send(Event::Log(id.to_owned(), std::mem::take(&mut pending)));
                }
            }
        }
    }
    if !pending.is_empty() {
        let _ = events.send(Event::Log(id.to_owned(), pending));
    }
    for reader in readers {
        reader.abort();
    }
    let _ = child.wait().await;
}

/// Both the settings probe and the Docker tab run without a console window.
fn docker_command(binary: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(binary);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command.stdin(Stdio::null());
    command
}

/// A `docker` command that finds the tools beside it, such as the
/// credential helpers and plugins Docker Desktop puts there, and is killed
/// when dropped.
fn command<I, S>(binary: &Path, args: I) -> Command
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let mut command = Command::from(docker_command(binary));
    command
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(dir) = binary.parent() {
        let path = std::env::var("PATH").unwrap_or_default();
        command.env("PATH", format!("{}:{path}", dir.display()));
    }
    command
}

/// Runs `docker` with `args` and returns what it printed, or what went
/// wrong.
async fn run(binary: &Path, args: &[String], timeout: Duration) -> Result<String, String> {
    let child = command(binary, args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(output) => output.map_err(|error| error.to_string())?,
        // Dropping the child on the way out kills it.
        Err(_) => return Err(format!("docker {} timed out", args.join(" "))),
    };
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(error_text(&output.stderr, &output.stdout))
    }
}

/// Every container, read with `docker ps` and described with `docker
/// inspect`.
async fn list(binary: &Path) -> Result<Vec<Container>, String> {
    let args = ["ps", "--all", "--no-trunc", "--format", "json"].map(str::to_owned);
    let ids = docker::parse_ps(&run(binary, &args, LIST_TIMEOUT).await?);
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec![
        "inspect".to_owned(),
        "--type".to_owned(),
        "container".to_owned(),
    ];
    args.extend(ids);
    // A container removed between the two still leaves the others printed.
    let child = command(binary, &args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let output = tokio::time::timeout(LIST_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| "docker inspect timed out".to_owned())?
        .map_err(|error| error.to_string())?;
    let containers = docker::parse_inspect(&String::from_utf8_lossy(&output.stdout));
    if containers.is_empty() && !output.status.success() {
        return Err(error_text(&output.stderr, &output.stdout));
    }
    Ok(containers)
}

/// The `docker` CLI to run: the `chosen` path when it can run, else the
/// first found on `PATH` or where the usual installers put it.
pub fn locate(chosen: Option<&str>) -> Option<PathBuf> {
    let path = std::env::var("PATH").ok();
    let home = dirs::home();
    docker::binary_candidates(chosen, path.as_deref(), home.as_deref())
        .into_iter()
        .find(|candidate| is_executable(candidate))
}

/// Checks the CLI at `path` with `docker version`, as the settings show it.
/// Blocks for at most [`CHECK_TIMEOUT`], so it runs off the UI thread.
pub fn check(path: &Path) -> Result<Version, CheckError> {
    if !is_executable(path) {
        return Err(if path.exists() {
            CheckError::NotExecutable
        } else {
            CheckError::Missing
        });
    }
    check_version(path).map_err(CheckError::Failed)
}

fn check_version(path: &Path) -> Result<Version, String> {
    let mut child = docker_command(path)
        .args(["version", "--format", "json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let deadline = Instant::now() + CHECK_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("docker version timed out".to_owned());
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    // It prints the client's version even when no engine answers.
    docker::parse_version(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| error_text(&output.stderr, &output.stdout))
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    #[test]
    fn thread_failure_reports_the_cause_and_requires_a_new_worker() {
        let (docker, mut events) = Docker::start_with(
            None,
            |_| Err(std::io::Error::other("no thread")),
            || panic!("runtime must not be started"),
        );
        assert!(
            matches!(events.try_recv(),Ok(Event::Status(Status::StartFailed(error))) if error=="no thread")
        );
        assert!(!docker.retry());
    }

    #[test]
    fn runtime_failure_reports_the_cause_and_requires_a_new_worker() {
        let (docker, mut events) = Docker::start_with(
            None,
            |run| {
                run();
                Ok(())
            },
            || Err(std::io::Error::other("no runtime")),
        );
        assert!(
            matches!(events.try_recv(),Ok(Event::Status(Status::StartFailed(error))) if error=="no runtime")
        );
        assert!(!docker.retry());
    }
}
