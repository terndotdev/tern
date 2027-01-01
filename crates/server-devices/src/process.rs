//! Bounded subprocesses shared by device commands, installation, and local hub startup.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use futures_util::future::BoxFuture;
use tern_server_paths::programs;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

use crate::hub::{HubCommands, ProcessLimits, ProcessOutput};

#[derive(Clone)]
pub(super) struct Processes {
    pub cwd: PathBuf,
    pub env: BTreeMap<OsString, OsString>,
}

impl Processes {
    pub fn new(cwd: &Path) -> Self {
        let mut env: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
        // Windows writes it `Path`, and reads a name in any case.
        if cfg!(windows)
            && let Some(path) = env.remove(OsStr::new("Path"))
        {
            env.insert("PATH".into(), path);
        }
        Self {
            cwd: std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_owned()),
            env,
        }
    }

    /// Programs that get nothing of the environment the tests run in, apart from what Windows
    /// needs to start one.
    #[cfg(test)]
    pub fn alone(cwd: &Path) -> Self {
        let mut processes = Self::new(cwd);
        processes
            .env
            .retain(|name, _| name.eq_ignore_ascii_case("SystemRoot"));
        processes
    }

    pub fn get(&self, name: &str) -> Option<&OsStr> {
        self.env.get(OsStr::new(name)).map(OsString::as_os_str)
    }

    pub fn find(&self, program: &OsStr) -> Option<PathBuf> {
        let path = Path::new(program);
        // Windows' `adb` is `adb.exe`, and npm's `eas` is `eas.cmd`.
        let names = match program.to_str() {
            Some(name) => programs::file_names(name)
                .into_iter()
                .map(OsString::from)
                .collect(),
            None => vec![program.to_owned()],
        };
        let find_in = |dir: &Path| {
            names
                .iter()
                .map(|name| dir.join(name))
                .find(|path| executable(path))
        };
        if path.components().count() > 1 || path.is_absolute() {
            return find_in(&self.cwd);
        }
        std::env::split_paths(self.get("PATH")?)
            .filter(|path| !path.as_os_str().is_empty())
            .find_map(|dir| find_in(&self.cwd.join(dir)))
    }

    pub fn node_and_tools_path(&self) -> (Option<PathBuf>, Processes) {
        let mut processes = self.clone();
        let node = processes
            .get("TERN_NODE")
            .and_then(|path| processes.find(path))
            .or_else(|| processes.find(OsStr::new("node")));
        if let Some(bin) = node.as_ref().and_then(|node| node.parent()) {
            let original = self.get("PATH").into_iter().flat_map(std::env::split_paths);
            if let Ok(path) = std::env::join_paths(std::iter::once(bin.to_owned()).chain(original))
            {
                processes.env.insert("PATH".into(), path);
            }
        }
        (node, processes)
    }

    fn command(&self, program: &OsStr, args: &[&OsStr]) -> io::Result<Command> {
        let program = self.find(program).ok_or(io::ErrorKind::NotFound)?;
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(&self.cwd)
            .env_clear()
            .envs(&self.env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        Ok(command)
    }

    /// A hub keeps its own monitors alive. Its owner explicitly stops the child.
    pub fn start(&self, program: &OsStr, args: &[&OsStr]) -> io::Result<Child> {
        self.command(program, args)?.spawn()
    }

    /// An SSH forward keeps stdin open for the remote command's lifetime.
    pub fn start_with_stdin(&self, program: &OsStr, args: &[&OsStr]) -> io::Result<Child> {
        self.command(program, args)?
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
    }

    /// A program to talk with. What it says on standard error goes nowhere.
    pub fn start_to_talk(&self, program: &OsStr, args: &[&OsStr]) -> io::Result<Child> {
        self.command(program, args)?
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
    }

    pub async fn capture(
        &self,
        program: &OsStr,
        args: &[&OsStr],
        limits: ProcessLimits,
    ) -> io::Result<ProcessOutput> {
        self.capture_with_input(program, args, limits, None).await
    }

    pub async fn capture_with_input(
        &self,
        program: &OsStr,
        args: &[&OsStr],
        limits: ProcessLimits,
        input: Option<&[u8]>,
    ) -> io::Result<ProcessOutput> {
        let mut command = self.command(program, args)?;
        if input.is_some() {
            command.stdin(Stdio::piped());
        }
        #[cfg(unix)]
        command.process_group(0);
        let mut child = tern_server_process::spawn(&mut command)?;
        #[cfg(unix)]
        let mut group = ProcessGroup(child.id());
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Missing device command stdout."))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("Missing device command stderr."))?;
        let (status, stdout, stderr) = tokio::time::timeout(limits.timeout, async {
            let stdin = child.stdin.take();
            let send = async move {
                if let (Some(mut stdin), Some(input)) = (stdin, input)
                    && let Err(error) = stdin.write_all(input).await
                    && error.kind() != io::ErrorKind::BrokenPipe
                {
                    return Err(error);
                }
                Ok(())
            };
            let (stdout, stderr, ()) = tokio::try_join!(
                read(stdout, limits.max_output_bytes),
                read(stderr, limits.max_output_bytes),
                send,
            )?;
            // Retain the child PID until the capture is finished. Cancellation may still
            // need to stop descendants that inherited the output pipes.
            let status = child.wait().await?;
            Ok::<_, io::Error>((status, stdout, stderr))
        })
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        // What it left running, such as `adb`'s server, serves the next command.
        #[cfg(unix)]
        {
            group.0 = None;
        }
        child.tree().release()?;
        Ok(ProcessOutput {
            stdout,
            stderr,
            code: status.code().unwrap_or(127),
        })
    }
}

impl HubCommands for Processes {
    fn run<'a>(
        &'a self,
        program: &'a str,
        args: &'a [&'a str],
        limits: ProcessLimits,
    ) -> BoxFuture<'a, io::Result<ProcessOutput>> {
        Box::pin(async move {
            let args: Vec<_> = args.iter().map(OsStr::new).collect();
            self.capture(OsStr::new(program), &args, limits).await
        })
    }

    fn run_with_input<'a>(
        &'a self,
        program: &'a str,
        args: &'a [&'a str],
        input: &'a [u8],
        limits: ProcessLimits,
    ) -> BoxFuture<'a, io::Result<ProcessOutput>> {
        Box::pin(async move {
            let args: Vec<_> = args.iter().map(OsStr::new).collect();
            self.capture_with_input(OsStr::new(program), &args, limits, Some(input))
                .await
        })
    }

    fn open(&self, program: &str, args: &[&str]) -> io::Result<Child> {
        let args: Vec<_> = args.iter().map(OsStr::new).collect();
        self.start_to_talk(OsStr::new(program), &args)
    }
}

pub(super) fn executable(path: &Path) -> bool {
    path.metadata().is_ok_and(|entry| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            entry.is_file() && entry.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        entry.is_file()
    })
}

async fn read(source: impl AsyncRead + Unpin, limit: usize) -> io::Result<String> {
    let mut bytes = Vec::new();
    source
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > limit {
        return Err(io::Error::other("device command output exceeded its limit"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Writes a stand-in for the program at `path`, whose file has `.exe` after it on Windows, and
/// returns the file.
#[cfg(test)]
pub(super) fn stand_in(path: &Path, script: &str) -> io::Result<PathBuf> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name().and_then(OsStr::to_str))
    else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    std::fs::create_dir_all(folder)?;
    tern_server_stand_ins::write(folder, name, script)
}

#[cfg(unix)]
struct ProcessGroup(Option<u32>);

#[cfg(unix)]
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        use nix::{
            sys::signal::{Signal, killpg},
            unistd::Pid,
        };
        if let Some(pid) = self.0.and_then(|pid| i32::try_from(pid).ok()) {
            let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
        }
    }
}
