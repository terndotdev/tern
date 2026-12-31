//! A loopback-only hub process, including token acquisition, shutdown, and restart.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Weak};
use std::time::{Duration, SystemTime};

use http_body_util::Empty;
use hyper::{Request, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use regex::bytes::Regex;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpListener;
use tokio::process::Child;
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use url::Url;

use super::Commands;
use super::ios::{Helpers, Ios};
use super::{android::AndroidSdk, tools::Tools};
use crate::HostStatus;
use crate::host::{DeviceTool, HostResult};
use crate::hub::{Discovery, HubEndpoint, HubOperations};
use crate::process::Processes;

#[cfg(any(windows, test))]
mod identity;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(super) use windows::gone;
#[cfg(windows)]
use windows::reap;

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);
const HEALTH_POLL: Duration = Duration::from_millis(500);
const MAX_LINE: usize = 16 * 1024;

pub(super) struct Hub {
    pub tools: Tools,
    pub processes: Processes,
    state: PathBuf,
    current: Mutex<Option<Running>>,
    running: AtomicBool,
}

struct Running {
    process: Child,
    _readers: OutputReaders,
    endpoint: HubEndpoint,
    operations: Arc<HubOperations>,
    commands: Arc<Commands>,
    sdk: AndroidSdk,
    /// Whether this Mac could run iOS Simulators when the hub started.
    ios: bool,
    stamp: Option<SystemTime>,
    extra_args: Option<OsString>,
    started: Instant,
    generation: u64,
}

struct OutputReaders([JoinHandle<()>; 2]);

impl Drop for OutputReaders {
    fn drop(&mut self) {
        for reader in &self.0 {
            reader.abort();
        }
    }
}

impl Running {
    fn alive(&mut self) -> bool {
        self.process.try_wait().is_ok_and(|status| status.is_none())
    }

    async fn stop(mut self) {
        let _ = self.process.kill().await;
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    pid: u32,
    port: u16,
    entry_path: PathBuf,
    // Old records cannot distinguish a recycled Windows process id.
    #[cfg(windows)]
    started: Option<u64>,
    #[cfg(windows)]
    owner: Option<u32>,
}

fn hub_args<'a>(entry: &'a Path, port: &'a str, android_only: bool) -> Vec<&'a OsStr> {
    let mut args = vec![
        entry.as_os_str(),
        OsStr::new("--port"),
        OsStr::new(port),
        OsStr::new("--host"),
        OsStr::new("127.0.0.1"),
        OsStr::new("--require-token"),
        OsStr::new("--hide-sidebar"),
        OsStr::new("--hide-boot-device"),
    ];
    // Only a Mac can list Apple simulators; elsewhere the hub's attempt surfaces as an error.
    if android_only {
        args.extend([OsStr::new("--platform"), OsStr::new("android")]);
    }
    args
}

impl Hub {
    pub fn new(base: &Path, processes: Processes) -> Arc<Self> {
        let base = std::path::absolute(base).unwrap_or_else(|_| base.to_owned());
        Arc::new(Self {
            tools: Tools::new(&base),
            processes,
            state: base.join("userdata/device"),
            current: Mutex::new(None),
            running: AtomicBool::new(false),
        })
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    pub async fn ensure(
        self: &Arc<Self>,
        phase: &(dyn Fn(HostStatus, Option<String>) + Send + Sync),
    ) -> HostResult<()> {
        let mut current = self.current.lock().await;
        let sdk = AndroidSdk::discover(&self.processes);
        let ios = Ios.available(&self.processes);
        let stamp = emulator_stamp(&sdk);
        if !sdk.adb && !ios {
            return Err(super::hub_error(&unavailable_reason(&self.processes, &sdk)));
        }
        if let Some(active) = current.as_mut()
            && active.alive()
            && active.sdk == sdk
            && active.ios == ios
            && active.stamp == stamp
        {
            return Ok(());
        }
        let (node, processes) = self.processes.node_and_tools_path();
        let Some(node) = node else {
            return Err(super::hub_error(
                "Local device support requires Node.js. Install Node.js and make sure node is on PATH, then retry.",
            ));
        };
        let env = sdk.hub_env(&processes).await;
        let args = env
            .get("EXPO_DEVICE_HUB_EMULATOR_EXTRA_ARGS")
            .map(OsStr::to_os_string);
        if let Some(active) = current.as_mut()
            && active.alive()
            && active.sdk == sdk
            && active.ios == ios
            && active.extra_args == args
        {
            active.stamp = stamp;
            return Ok(());
        }
        if !self.tools.installed(DeviceTool::Hub) {
            phase(
                HostStatus::Installing,
                self.tools.versions(false).ok().map(|versions| {
                    let hub = versions.hub;
                    match hub.installed_versions.last() {
                        Some(previous) => format!(
                            "Updating device hub from {previous} to {}…",
                            hub.required_version
                        ),
                        None => format!("Installing device hub {}…", hub.required_version),
                    }
                }),
            );
        }
        let entry = self
            .tools
            .ensure(DeviceTool::Hub, &processes)
            .await
            .map_err(|failure| {
                super::hub_error(if failure["reason"] == "package_manager_missing" {
                    "Device support needs npm, which is not on the server's PATH."
                } else {
                    "Device support failed during installing device support."
                })
            })?;
        if let Some(old) = current.take() {
            self.running.store(false, Ordering::Relaxed);
            old.stop().await;
        }
        phase(HostStatus::Starting, None);
        // Unique across explicit replacements, including a stop followed by a new enable.
        let generation = next_generation();
        let running = self
            .launch(&node, &entry, sdk, ios, env, generation)
            .await
            .map_err(|_| {
                super::hub_error("Device support failed during starting the device hub.")
            })?;
        *current = Some(running);
        self.running.store(true, Ordering::Relaxed);
        tokio::spawn(Self::supervise(
            Arc::downgrade(self),
            node,
            entry,
            generation,
        ));
        drop(current);
        self.tools.prune(DeviceTool::Hub, &processes).await;
        Ok(())
    }

    pub async fn stop(&self) {
        let mut current = self.current.lock().await;
        self.running.store(false, Ordering::Relaxed);
        if let Some(running) = current.take() {
            running.stop().await;
        }
        let _ = fs::remove_file(self.record_path());
    }

    pub async fn endpoint(&self) -> Option<HubEndpoint> {
        let mut current = self.current.try_lock().ok()?;
        let active = current.as_mut()?;
        active.alive().then(|| active.endpoint.clone())
    }

    pub async fn operations(&self) -> HostResult<(Arc<HubOperations>, Arc<Commands>)> {
        let mut current = self.current.lock().await;
        if let Some(active) = current.as_mut()
            && active.alive()
        {
            return Ok((active.operations.clone(), active.commands.clone()));
        }
        Err(super::hub_error(
            "Device hub is not running. Refresh devices and try again.",
        ))
    }

    async fn launch(
        &self,
        node: &Path,
        entry: &Path,
        sdk: AndroidSdk,
        ios: bool,
        mut processes: Processes,
        generation: u64,
    ) -> io::Result<Running> {
        self.reap_stale().await;
        let hub_state = self.state.join("hub");
        private_dir(&hub_state)?;
        processes.env.insert(
            "EXPO_DEVICE_HUB_STATE_DIR".into(),
            hub_state.into_os_string(),
        );
        let reserve = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let port = reserve.local_addr()?.port();
        drop(reserve);
        let port_arg = port.to_string();
        let args = hub_args(entry, &port_arg, !cfg!(target_os = "macos"));
        let mut process = processes.start(node.as_os_str(), &args)?;
        self.record_process(&process, port, entry);
        let (tell, mut token) = watch::channel(None);
        let stdout = process
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Missing hub stdout."))?;
        let stderr = process
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("Missing hub stderr."))?;
        let readers = OutputReaders([
            tokio::spawn(read_output(stdout, tell.clone())),
            tokio::spawn(read_output(stderr, tell)),
        ]);
        let base = format!("http://127.0.0.1:{port}");
        let ready = format!("{base}/readyz")
            .parse::<Uri>()
            .map_err(io::Error::other)?;
        let client = Client::builder(TokioExecutor::new()).build_http::<Empty<bytes::Bytes>>();
        let first = tokio::time::timeout(READY_TIMEOUT, async {
            loop {
                if process.try_wait()?.is_some() {
                    return Err(io::Error::other("device hub exited"));
                }
                let closed = token.has_changed().is_err();
                let announced = token.borrow_and_update().clone();
                if announced.is_none() && closed {
                    return Err(io::Error::other("Device hub output ended before startup."));
                }
                if let Some(announced) = announced
                    && tokio::time::timeout(
                        Duration::from_secs(1),
                        client.request(
                            Request::builder()
                                .uri(ready.clone())
                                .body(Empty::new())
                                .map_err(io::Error::other)?,
                        ),
                    )
                    .await
                    .is_ok_and(|result| result.is_ok_and(|response| response.status().is_success()))
                {
                    if process.try_wait()?.is_some() {
                        return Err(io::Error::other("Device hub exited during startup."));
                    }
                    return Ok(announced);
                }
                tokio::time::sleep(POLL).await;
            }
        })
        .await;
        let result = match first {
            Ok(Ok(token)) => {
                HubEndpoint::new(Url::parse(&base).map_err(io::Error::other)?, Some(&token))
            }
            _ => None,
        };
        let Some(endpoint) = result else {
            // Dropping the child kills it. The stdout/stderr readers are drained to EOF.
            return Err(io::Error::other("device hub did not start"));
        };
        let stamp = emulator_stamp(&sdk);
        let extra_args = processes
            .get("EXPO_DEVICE_HUB_EMULATOR_EXTRA_ARGS")
            .map(OsStr::to_os_string);
        let processes = Arc::new(processes);
        let operations = Arc::new(HubOperations::new(
            "local".into(),
            endpoint.clone(),
            processes.clone(),
            Discovery {
                ios,
                android: sdk.adb,
                avds: sdk.emulator,
            },
        ));
        let commands = Arc::new(Commands {
            processes,
            node: node.to_string_lossy().into_owned(),
            helpers: Helpers::beside(entry),
        });
        Ok(Running {
            process,
            _readers: readers,
            endpoint,
            operations,
            commands,
            sdk,
            ios,
            stamp,
            extra_args,
            started: Instant::now(),
            generation,
        })
    }

    async fn supervise(owner: Weak<Self>, node: PathBuf, entry: PathBuf, generation: u64) {
        let mut delay = Duration::ZERO;
        loop {
            tokio::time::sleep(HEALTH_POLL).await;
            let Some(hub) = owner.upgrade() else { return };
            let mut current = hub.current.lock().await;
            let Some(active) = current
                .as_mut()
                .filter(|active| active.generation == generation)
            else {
                return;
            };
            if active.alive() {
                if active.started.elapsed() >= Duration::from_secs(60) {
                    delay = Duration::ZERO;
                }
                continue;
            }
            hub.running.store(false, Ordering::Relaxed);
            delay = if delay.is_zero() {
                Duration::from_secs(1)
            } else {
                (delay * 2).min(Duration::from_secs(30))
            };
            drop(current);
            drop(hub);
            tokio::time::sleep(delay).await;
            let Some(hub) = owner.upgrade() else { return };
            let mut current = hub.current.lock().await;
            if current
                .as_ref()
                .is_none_or(|active| active.generation != generation)
            {
                return;
            }
            let sdk = AndroidSdk::discover(&hub.processes);
            let ios = Ios.available(&hub.processes);
            if !sdk.adb && !ios {
                continue;
            }
            let (_, base) = hub.processes.node_and_tools_path();
            let env = sdk.hub_env(&base).await;
            if let Ok(running) = hub.launch(&node, &entry, sdk, ios, env, generation).await {
                *current = Some(running);
                hub.running.store(true, Ordering::Relaxed);
            }
        }
    }

    fn record_path(&self) -> PathBuf {
        self.state.join("agent-device/hub.json")
    }

    fn record_process(&self, child: &Child, port: u16, entry: &Path) {
        let Some(pid) = child.id().filter(|pid| *pid > 0) else {
            return;
        };
        let path = self.record_path();
        let Some(parent) = path.parent() else { return };
        let _ = (|| -> io::Result<()> {
            private_dir(parent)?;
            let temp = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer(
                temp.as_file(),
                &Record {
                    pid,
                    port,
                    entry_path: entry.to_owned(),
                    #[cfg(windows)]
                    started: windows::child_started(child),
                    #[cfg(windows)]
                    owner: Some(std::process::id()),
                },
            )?;
            temp.persist(&path)?;
            Ok(())
        })();
    }

    async fn reap_stale(&self) {
        let file = self.record_path();
        let record = fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok());
        if let Some(record) = record
            && let Some(base) = self.state.parent().and_then(Path::parent)
            && record
                .entry_path
                .strip_prefix(base.join("tools/expo-device-hub"))
                .is_ok_and(|entry| {
                    entry
                        .components()
                        .all(|component| matches!(component, std::path::Component::Normal(_)))
                })
        {
            reap(&record).await;
        }
        let _ = fs::remove_file(file);
    }
}

/// Why neither platform can run here: both reasons on a Mac, Android's elsewhere.
fn unavailable_reason(processes: &Processes, sdk: &AndroidSdk) -> String {
    let android = sdk.availability().reason.unwrap_or_default();
    if !cfg!(target_os = "macos") {
        return android;
    }
    let ios = Ios.availability(processes).reason.unwrap_or_default();
    [ios, android]
        .into_iter()
        .filter(|reason| !reason.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn next_generation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn private_dir(directory: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)
}

fn emulator_stamp(sdk: &AndroidSdk) -> Option<SystemTime> {
    sdk.root
        .as_ref()?
        .join("emulator")
        .join(if cfg!(windows) {
            "emulator.exe"
        } else {
            "emulator"
        })
        .metadata()
        .ok()?
        .modified()
        .ok()
}

async fn read_output(mut input: impl AsyncRead + Unpin, token: watch::Sender<Option<String>>) {
    static TOKEN: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"\btoken=([\w.~-]+)"));
    let Ok(pattern) = TOKEN.as_ref() else { return };
    let mut line = Vec::new();
    let mut chunk = [0; 4096];
    while let Ok(read) = input.read(&mut chunk).await {
        if read == 0 {
            break;
        }
        for piece in chunk[..read].split_inclusive(|byte| *byte == b'\n') {
            if line.len() + piece.len() <= MAX_LINE && !token.is_closed() {
                line.extend_from_slice(piece);
            }
            if piece.ends_with(b"\n") {
                if let Some(found) = pattern
                    .captures(&line)
                    .and_then(|found| std::str::from_utf8(found.get(1)?.as_bytes()).ok())
                {
                    token.send_if_modified(|value| {
                        if value.is_some() {
                            return false;
                        }
                        *value = Some(found.to_owned());
                        true
                    });
                }
                line.clear();
            }
        }
    }
}

#[cfg(target_os = "linux")]
async fn reap(record: &Record) {
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
    use std::os::unix::ffi::OsStrExt;
    let Some(pid) = i32::try_from(record.pid).ok().and_then(Pid::from_raw) else {
        return;
    };
    if record.pid == std::process::id() || record.port == 0 {
        return;
    }
    let Ok(handle) = pidfd_open(pid, PidfdFlags::empty()) else {
        return;
    };
    let Ok(command) = fs::read(format!("/proc/{}/cmdline", record.pid)) else {
        return;
    };
    let args: Vec<_> = command.split(|byte| *byte == 0).collect();
    let port = record.port.to_string();
    if args
        .get(1)
        .is_some_and(|entry| *entry == record.entry_path.as_os_str().as_bytes())
        && args
            .windows(2)
            .any(|pair| pair == [b"--port".as_slice(), port.as_bytes()])
        && args
            .windows(2)
            .any(|pair| pair == [b"--host".as_slice(), b"127.0.0.1".as_slice()])
        && args.contains(&b"--require-token".as_slice())
    {
        let _ = pidfd_send_signal(handle, Signal::TERM);
    }
}

/// macOS has no /proc; `ps` shows the command line, as upstream reads it.
#[cfg(target_os = "macos")]
async fn reap(record: &Record) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    let Ok(pid) = i32::try_from(record.pid) else {
        return;
    };
    if pid <= 0 || record.pid == std::process::id() || record.port == 0 {
        return;
    }
    let Some(entry) = record.entry_path.to_str() else {
        return;
    };
    let mut ps = tokio::process::Command::new("/bin/ps");
    ps.args(["-o", "command=", "-p", &record.pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(5), ps.output()).await else {
        return;
    };
    let command = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && hub_command(&command, entry, record.port) {
        let _ = kill(Pid::from_raw(pid), Signal::SIGTERM);
    }
}

/// Whether `command`, as `ps` prints it, is the hub this server recorded.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn hub_command(command: &str, entry: &str, port: u16) -> bool {
    let command = command.trim();
    command.contains(&format!(" {entry} "))
        && command.contains(&format!(" --port {port} "))
        && command.contains(" --host 127.0.0.1 ")
        && command.contains(" --require-token")
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
async fn reap(_: &Record) {}
