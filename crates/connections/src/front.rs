//! `tern-server`, the server tern runs on this Mac.
//!
//! tern ships `tern-server` beside its own executable (`docs/server.md`) and
//! runs it on its own folder, which holds the database it serves; the first
//! start makes an empty one. The server runs the agents through the provider
//! bridge with Node, and gives tern a session each time it starts, so tern
//! never pairs with it. It stops when tern closes its standard input.
//!
//! What to do is decided here, GPUI-free. [`Front`] runs the process, and
//! blocks, so it runs off the UI thread.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use tern_core::dirs;

use crate::local_server;

/// The server's executable, beside tern's own: in `tern.app/Contents/MacOS`,
/// beside `tern.exe` on Windows, and in cargo's target folder in development.
pub const BINARY: &str = if cfg!(windows) {
    "tern-server.exe"
} else {
    "tern-server"
};
/// Where the server listens: loopback, on a port the system picks, so it
/// never takes one another program wants.
pub const LISTEN: &str = "127.0.0.1:0";
/// What the server prints once it listens, before its address.
const LISTENING: &str = "tern-server listening on http://";
/// What the server prints before tern's session, which is never logged.
const SESSION: &str = "tern-server session ";
/// Has macOS's allocator give empty pages back as they empty. By default it
/// keeps the pages a burst of reads freed, so a server that ran for hours held
/// several times the memory it used (#615). The allocator reads it once, as the
/// process starts, so the server cannot set it for itself; `tern-server` drops
/// it at start, so what the server runs does not take it on. Apple does not
/// document it, and an allocator that does not know it ignores it.
const SPACE_EFFICIENT: (&str, &str) = ("MallocSpaceEfficient", "1");
/// How long the server may take to listen. It opens its database and may
/// bring an old one up to date first.
const READY_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a stopping server has to end before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// The server beside tern's executable `exe`.
pub fn binary_beside(exe: &Path) -> Option<PathBuf> {
    Some(exe.parent()?.join(BINARY))
}

/// The arguments that run the server on tern's folder `base_dir`, printing
/// tern's session. It stops when tern closes its standard input, so it goes
/// when tern goes, crashes included.
pub fn own_args(base_dir: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["--listen", LISTEN, "--own"].map(OsString::from).into();
    args.push(base_dir.into());
    args.extend(["--exit-with-stdin", "--no-dev-session", "--app-session"].map(OsString::from));
    args
}

/// tern's own folder the server serves, beside its other files.
pub fn own_dir() -> Option<PathBuf> {
    Some(dirs::data()?.join("server"))
}

/// The packed provider bridge beside tern's executable `exe`: next to the
/// binaries on Linux and Windows, and in `tern.app` in
/// `Contents/Resources/bridge`.
pub fn bridge_beside(exe: &Path) -> Option<PathBuf> {
    let bin = exe.parent()?;
    let folder = if cfg!(target_os = "macos") {
        bin.parent()?.join("Resources/bridge")
    } else {
        bin.join("bridge")
    };
    folder.join("bin.mjs").is_file().then_some(folder)
}

/// The session the server printed for tern, from one line of its output.
pub fn parse_session(line: &str) -> Option<String> {
    let token = line.trim().strip_prefix(SESSION)?.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

/// The WebSocket origin to dial the server at, from the line it prints once
/// it listens. Only a loopback address is taken.
pub fn parse_listening(line: &str) -> Option<String> {
    let address: std::net::SocketAddr = line.trim().strip_prefix(LISTENING)?.parse().ok()?;
    (address.ip().is_loopback() && address.port() != 0).then(|| format!("ws://{address}"))
}

/// What tern knows when it opens a connection to a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Situation<'a> {
    /// `TERN_SERVER` names the server, for development, and goes as it is.
    pub overridden: bool,
    /// The server's WebSocket origin, as tern keeps it.
    pub origin: &'a str,
    /// The port this Mac's server is kept under
    /// ([`local_server::home_port`]).
    pub home_port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Dial the server at its own address.
    Direct,
    /// Start tern's server and dial it with its session.
    Own,
}

/// Whether a server is this Mac's, which tern runs itself, or one to dial
/// at its address, such as a server on another machine.
pub fn plan(situation: &Situation) -> Plan {
    if situation.overridden {
        return Plan::Direct;
    }
    let Ok(url) = url::Url::parse(situation.origin) else {
        return Plan::Direct;
    };
    let home = url.scheme() == "ws"
        && local_server::is_loopback(situation.origin)
        && url.port() == Some(situation.home_port);
    if home { Plan::Own } else { Plan::Direct }
}

/// Where the server writes its log.
pub fn log_path() -> Option<PathBuf> {
    Some(dirs::data()?.join("tern-server.log"))
}

/// The server tern runs. It stops when dropped.
pub struct Front {
    pid: u32,
    /// The server stops once this closes.
    stdin: Option<ChildStdin>,
    /// Set before tern stops it, so its exit is not reported.
    stopping: Arc<AtomicBool>,
    exited: Arc<AtomicBool>,
}

impl Front {
    /// Starts the server at `binary` on `own.base_dir`, with the Node at
    /// `own.node` running the packed bridge in `own.bridge`, and waits until it
    /// listens. Returns it, the WebSocket origin to dial it at and tern's
    /// session. Its output goes to `log`. `on_exit` runs with the status if it
    /// exits on its own later.
    pub fn start(
        binary: &Path,
        own: &Own,
        log: &Path,
        on_exit: impl FnOnce(String) + Send + 'static,
    ) -> Result<(Self, String, String), String> {
        let mut env = vec![(
            OsString::from("TERN_NODE"),
            own.node.clone().into_os_string(),
        )];
        if let Some(bridge) = &own.bridge {
            env.push(("TERN_BRIDGE".into(), bridge.clone().into_os_string()));
        }
        if cfg!(target_os = "macos") {
            env.push((SPACE_EFFICIENT.0.into(), SPACE_EFFICIENT.1.into()));
        }
        let launch = Launch {
            args: own_args(&own.base_dir),
            env,
        };
        let (front, started) = Self::launch(binary, launch, log, on_exit)?;
        let session = started
            .session
            .ok_or_else(|| "it gave no session".to_owned())?;
        Ok((front, started.origin, session))
    }

    fn launch(
        binary: &Path,
        launch: Launch,
        log: &Path,
        on_exit: impl FnOnce(String) + Send + 'static,
    ) -> Result<(Self, Started), String> {
        if !tern_core::cli::is_executable(binary) {
            return Err(format!("{} is missing", binary.display()));
        }
        let mut command = Command::new(binary);
        command
            .args(&launch.args)
            .envs(launch.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Its own group, so a Ctrl-C meant for tern in a terminal leaves it
        // to tern to stop.
        platform::prepare(&mut command);
        let mut child = spawn(&mut command).map_err(|error| error.to_string())?;
        let log = open_log(log);
        copy_output(child.stderr.take(), log.clone());
        let (listening, ready) = mpsc::channel();
        if let Some(stdout) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut listening = Some(listening);
                let mut session = None;
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    // The session never reaches the log.
                    if let Some(token) = parse_session(&line) {
                        session = Some(token);
                        continue;
                    }
                    if let Some(origin) = parse_listening(&line)
                        && let Some(listening) = listening.take()
                    {
                        let _ = listening.send(Started {
                            origin,
                            session: session.take(),
                        });
                    }
                    write_log(&log, &line);
                }
            });
        }
        let started = match ready.recv_timeout(READY_TIMEOUT) {
            Ok(started) => started,
            Err(error) => {
                let _ = child.kill();
                let status = child.wait();
                return Err(match (error, status) {
                    (mpsc::RecvTimeoutError::Timeout, _) => "it did not listen in time".into(),
                    (_, Ok(status)) => format!("it exited ({status})"),
                    (_, Err(error)) => error.to_string(),
                });
            }
        };
        let stopping = Arc::new(AtomicBool::new(false));
        let exited = Arc::new(AtomicBool::new(false));
        let front = Self {
            pid: child.id(),
            stdin: child.stdin.take(),
            stopping: stopping.clone(),
            exited: exited.clone(),
        };
        std::thread::Builder::new()
            .name("tern-server-front".into())
            .spawn(move || {
                let status = child.wait();
                exited.store(true, Ordering::SeqCst);
                if !stopping.load(Ordering::SeqCst) {
                    on_exit(status.map_or_else(|error| error.to_string(), |s| s.to_string()));
                }
            })
            .map_err(|error| error.to_string())?;
        Ok((front, started))
    }

    /// The server's process id.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Stops the server and waits a moment for it to end.
    pub fn stop(mut self) {
        self.end();
    }

    fn end(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        // Closing its standard input stops it.
        drop(self.stdin.take());
        let deadline = Instant::now() + STOP_GRACE;
        while !self.exited.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                let _ = crate::node::run(platform::kill(self.pid), Duration::from_secs(5));
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        if !self.stopping.load(Ordering::SeqCst) {
            self.end();
        }
    }
}

/// What the server needs to start.
#[derive(Debug, Clone)]
pub struct Own {
    /// tern's own folder ([`own_dir`]).
    pub base_dir: PathBuf,
    /// The Node that runs the provider bridge.
    pub node: PathBuf,
    /// The packed bridge ([`bridge_beside`]); `None` leaves it to
    /// `tern-server`, which in development runs the Claude adapter's source
    /// when its packages are installed in `bridge/`.
    pub bridge: Option<PathBuf>,
}

/// How to run `tern-server`.
struct Launch {
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
}

/// What `tern-server` printed before it listened.
struct Started {
    origin: String,
    session: Option<String>,
}

type Log = Arc<std::sync::Mutex<Option<std::fs::File>>>;

fn open_log(path: &Path) -> Log {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = OpenOptions::new().create(true).append(true).open(path).ok();
    Arc::new(std::sync::Mutex::new(file))
}

fn write_log(log: &Log, line: &str) {
    if let Ok(mut file) = log.lock()
        && let Some(file) = file.as_mut()
    {
        let _ = writeln!(file, "{line}");
    }
}

/// Copies `pipe` into the log a line at a time. The server never logs a
/// credential: it prints tern's session to standard output only, where it
/// is taken out before the log.
fn copy_output(pipe: Option<impl Read + Send + 'static>, log: Log) {
    let Some(pipe) = pipe else {
        return;
    };
    std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines() {
            let Ok(line) = line else {
                break;
            };
            write_log(&log, &line);
        }
    });
}

/// Spawns `command`, again for a moment while its file is still open for
/// writing elsewhere, as when it was just replaced, or a process forked
/// meanwhile still holds it.
fn spawn(command: &mut Command) -> std::io::Result<std::process::Child> {
    let mut tries = 0;
    loop {
        match command.spawn() {
            Err(error) if error.raw_os_error() == Some(platform::FILE_BUSY) && tries < 10 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            spawned => return spawned,
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::os::unix::process::CommandExt as _;
    use std::process::Command;

    /// `ETXTBSY`: the executable is open for writing.
    pub(super) const FILE_BUSY: i32 = 26;

    /// A process group of its own.
    pub(super) fn prepare(command: &mut Command) {
        command.process_group(0);
    }

    /// Ends the server at once.
    pub(super) fn kill(pid: u32) -> Command {
        let mut kill = Command::new("/bin/kill");
        kill.args(["-KILL", &pid.to_string()]);
        kill
    }
}

#[cfg(windows)]
mod platform {
    use std::os::windows::process::CommandExt as _;
    use std::process::Command;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    /// `ERROR_SHARING_VIOLATION`: the executable is open for writing.
    pub(super) const FILE_BUSY: i32 = 32;

    /// The server uses pipes. A new Windows process group would disable
    /// Ctrl+C for the terminal processes it starts.
    pub(super) fn prepare(command: &mut Command) {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    /// Ends the server at once, as `kill -KILL` does. The agents and commands
    /// it runs end with it (`tern-server-process`).
    pub(super) fn kill(pid: u32) -> Command {
        let mut kill = Command::new("taskkill");
        kill.args(["/PID", &pid.to_string(), "/F"]);
        kill
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn situation(origin: &str) -> Situation<'_> {
        Situation {
            overridden: false,
            origin,
            home_port: 3773,
        }
    }

    #[test]
    fn the_server_sits_beside_tern() {
        let folder = Path::new("/Applications/tern.app/Contents/MacOS");
        let server = if cfg!(windows) {
            "tern-server.exe"
        } else {
            "tern-server"
        };
        assert_eq!(
            binary_beside(&folder.join("tern")),
            Some(folder.join(server))
        );
    }

    #[test]
    fn tern_dials_the_port_the_server_took() {
        assert_eq!(
            parse_listening("tern-server listening on http://127.0.0.1:54321\n"),
            Some("ws://127.0.0.1:54321".into())
        );
        assert_eq!(
            parse_listening("tern-server listening on http://[::1]:54321"),
            Some("ws://[::1]:54321".into())
        );
        // Not loopback, not a port, or another line.
        assert_eq!(
            parse_listening("tern-server listening on http://192.168.0.2:54321"),
            None
        );
        assert_eq!(
            parse_listening("tern-server listening on http://127.0.0.1:0"),
            None
        );
        assert_eq!(parse_listening("serving"), None);
    }

    #[test]
    fn only_this_macs_server_is_run_by_tern() {
        assert_eq!(plan(&situation("ws://127.0.0.1:3773")), Plan::Own);
        assert_eq!(plan(&situation("ws://localhost:3773/")), Plan::Own);
        // Another port on this Mac, another machine, or TLS.
        assert_eq!(plan(&situation("ws://127.0.0.1:3774")), Plan::Direct);
        assert_eq!(plan(&situation("ws://192.168.0.2:3773")), Plan::Direct);
        assert_eq!(plan(&situation("wss://127.0.0.1:3773")), Plan::Direct);
        assert_eq!(plan(&situation("not a url")), Plan::Direct);
        // The development override goes as it is.
        let overridden = Situation {
            overridden: true,
            ..situation("ws://127.0.0.1:3773")
        };
        assert_eq!(plan(&overridden), Plan::Direct);
    }

    #[test]
    fn the_server_runs_on_terns_folder_and_hands_tern_a_session() {
        let args = own_args(Path::new(
            "/Users/me/Library/Application Support/tern/server",
        ));
        assert_eq!(
            args,
            [
                "--listen",
                "127.0.0.1:0",
                "--own",
                "/Users/me/Library/Application Support/tern/server",
                "--exit-with-stdin",
                "--no-dev-session",
                "--app-session",
            ]
            .map(OsString::from)
        );
        assert_eq!(
            parse_session("tern-server session abc.def\n"),
            Some("abc.def".into())
        );
        assert_eq!(parse_session("tern-server session "), None);
        assert_eq!(
            parse_session("tern-server listening on http://127.0.0.1:1"),
            None
        );
    }

    fn own() -> Own {
        Own {
            base_dir: "/tern".into(),
            node: "/node".into(),
            bridge: None,
        }
    }

    const LISTENS: &str = "tern-server listening on http://127.0.0.1:54321";

    /// What a stand-in for the server does once it has said its lines.
    #[derive(Clone, Copy)]
    enum Then {
        /// Stops when its standard input closes, as `--exit-with-stdin` does.
        Waits,
        Exits(i32),
    }

    /// A stand-in for the server, which prints `lines`, and the file for its log. It is a script
    /// for the shell, or on Windows a command file.
    fn stand_in(name: &str, lines: &[&str], then: Then) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("tern-front-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        (
            write_stand_in(&dir, lines, then),
            dir.join("tern-server.log"),
        )
    }

    #[cfg(windows)]
    fn write_stand_in(dir: &Path, lines: &[&str], then: Then) -> PathBuf {
        let mut script = String::from("@echo off\r\n");
        for line in lines {
            script += &format!("echo {line}\r\n");
        }
        script += &match then {
            // Reads to the end of its input.
            Then::Waits => "findstr . > nul\r\n".to_owned(),
            Then::Exits(code) => format!("exit /b {code}\r\n"),
        };
        let command_file = dir.join("tern-server.cmd");
        std::fs::write(&command_file, script).unwrap();
        command_file
    }

    /// The tests run in parallel threads, and a thread that spawns a process
    /// forks a copy of every descriptor this process holds. Were the stand-in
    /// written here, a fork taken while it was open for writing would keep it
    /// open until that child execs, and running the stand-in meanwhile fails
    /// with `ETXTBSY`. So the script is written to a file that is never run,
    /// and `cp` makes the stand-in in a process of its own, killed if it
    /// stalls: once it exits, no process holds the stand-in open for writing.
    #[cfg(unix)]
    fn write_stand_in(dir: &Path, lines: &[&str], then: Then) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let mut script = String::from("#!/bin/sh\n");
        for line in lines {
            script += &format!("echo \"{line}\"\n");
        }
        script += &match then {
            Then::Waits => "cat > /dev/null\n".to_owned(),
            Then::Exits(code) => format!("exit {code}\n"),
        };
        let source = dir.join("stand-in.sh");
        std::fs::write(&source, script).unwrap();
        let binary = dir.join(BINARY);
        let mut cp = Command::new("/bin/cp");
        cp.arg(&source).arg(&binary);
        let copied = crate::node::run(cp, Duration::from_secs(60)).expect("cp");
        assert!(
            copied.status.success(),
            "cp {}: {}",
            copied.status,
            String::from_utf8_lossy(&copied.stderr)
        );
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        binary
    }

    #[test]
    fn the_server_prints_its_session_before_it_listens_and_the_log_never_holds_it() {
        let (binary, log) = stand_in(
            "own",
            &[
                "tern-server session secret.token",
                "opened the database",
                LISTENS,
            ],
            Then::Waits,
        );
        let (exits, exited) = mpsc::channel();
        let (front, origin, session) = Front::start(&binary, &own(), &log, move |status| {
            let _ = exits.send(status);
        })
        .unwrap();
        assert_eq!(origin, "ws://127.0.0.1:54321");
        assert_eq!(session, "secret.token");
        front.stop();
        // Stopped by tern, so not reported.
        assert!(exited.recv_timeout(Duration::from_millis(200)).is_err());
        // The line after the session was logged before the server counted as
        // listening, so a log without it logged nothing.
        let logged = std::fs::read_to_string(&log).unwrap();
        assert!(logged.contains("opened the database\n"), "{logged}");
        assert!(!logged.contains("secret.token"), "{logged}");
        let _ = std::fs::remove_dir_all(binary.parent().unwrap());
    }

    // Not on Linux, Windows: the setting is of the memory allocator of macOS.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_servers_allocator_gives_empty_pages_back() {
        let (binary, log) = stand_in(
            "allocator",
            &[
                "allocator $MallocSpaceEfficient",
                "tern-server session t",
                LISTENS,
            ],
            Then::Waits,
        );
        let (front, _, _) = Front::start(&binary, &own(), &log, |_| {}).unwrap();
        front.stop();
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(logged.contains("allocator 1\n"), "{logged}");
        let _ = std::fs::remove_dir_all(binary.parent().unwrap());
    }

    #[test]
    fn a_server_that_exits_on_its_own_is_reported() {
        let (binary, log) = stand_in("exits", &["tern-server session t", LISTENS], Then::Exits(3));
        let (exits, exited) = mpsc::channel();
        let (_front, _, _) = Front::start(&binary, &own(), &log, move |status| {
            let _ = exits.send(status);
        })
        .unwrap();
        let status = exited.recv_timeout(Duration::from_secs(60)).unwrap();
        assert!(status.contains('3'), "{status}");
        let _ = std::fs::remove_dir_all(binary.parent().unwrap());
    }

    #[test]
    fn a_server_that_never_listens_or_gives_no_session_fails_to_start() {
        let (binary, log) = stand_in("fails", &["cannot listen"], Then::Exits(1));
        assert!(Front::start(&binary, &own(), &log, |_| {}).is_err());
        let missing = Front::start(&binary.with_file_name("none"), &own(), &log, |_| {});
        assert!(missing.is_err());
        let _ = std::fs::remove_dir_all(binary.parent().unwrap());
        let (binary, log) = stand_in("sessionless", &[LISTENS], Then::Waits);
        assert_eq!(
            Front::start(&binary, &own(), &log, |_| {}).err().as_deref(),
            Some("it gave no session")
        );
        let _ = std::fs::remove_dir_all(binary.parent().unwrap());
    }
}
