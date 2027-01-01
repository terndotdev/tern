//! Runs the local `git` CLI for the stashes of a thread's folder on this
//! Mac. The server offers no stash call, so tern runs `git` itself, off the
//! UI thread and with a timeout.

use std::cell::RefCell;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tern_core::cli::{self, CheckError, candidates, is_executable};
use tern_core::dirs;

use crate::stash::{self, Done, Failure, Op, Stash};

/// How long a stash command may take. Stashing a large tree writes every
/// changed file.
const RUN_TIMEOUT: Duration = Duration::from_secs(60);
/// How long checking a chosen CLI may take.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(unix)]
mod platform {
    use std::path::PathBuf;

    /// Where Homebrew and the Command Line Tools put `git`, for a Mac where
    /// it is not on `PATH`, as when tern starts from Finder.
    pub(super) fn known_binaries() -> Vec<PathBuf> {
        [
            "/opt/homebrew/bin/git",
            "/usr/local/bin/git",
            "/usr/bin/git",
        ]
        .map(PathBuf::from)
        .into()
    }
}

#[cfg(windows)]
mod platform {
    use std::path::PathBuf;

    use tern_core::dirs;

    /// Where Git for Windows puts `git`, installed for everyone or for one
    /// user.
    pub(super) fn known_binaries() -> Vec<PathBuf> {
        let programs = dirs::local_app_data().map(|folder| folder.join("Programs"));
        [Some(dirs::program_files()), programs]
            .into_iter()
            .flatten()
            .map(|folder| folder.join(r"Git\cmd\git.exe"))
            .collect()
    }
}

/// The places to look for the `git` CLI, in the order to try them: the path
/// the user chose, then each folder on `PATH`, then where the usual
/// installers put it. A place named twice is tried once.
fn git_candidates(chosen: Option<&str>, path: Option<&str>, home: Option<&Path>) -> Vec<PathBuf> {
    candidates("git", chosen, path, home, platform::known_binaries())
}

/// The `git` CLI to run: the `chosen` path when it can run, else the first
/// found on `PATH` or where the usual installers put it.
pub fn locate(chosen: Option<&str>) -> Option<PathBuf> {
    let path = std::env::var("PATH").ok();
    git_candidates(chosen, path.as_deref(), dirs::home().as_deref())
        .into_iter()
        .find(|candidate| is_executable(candidate))
}

/// The `git` CLI found, kept until the path setting it was looked up for
/// changes.
#[derive(Debug, Default)]
pub struct Located(RefCell<Option<(Option<String>, Option<PathBuf>)>>);

impl Located {
    /// The `git` CLI to run, as [`locate`] finds it.
    pub fn get(&self, chosen: Option<String>) -> Option<PathBuf> {
        let mut cached = self.0.borrow_mut();
        match &*cached {
            Some((setting, found)) if *setting == chosen => found.clone(),
            _ => {
                let found = locate(chosen.as_deref());
                *cached = Some((chosen, found.clone()));
                found
            }
        }
    }
}

/// The path a typed setting names, `~/` read as the home folder.
pub fn chosen_path(chosen: &str) -> Option<PathBuf> {
    cli::chosen_path(chosen, dirs::home().as_deref())
}

/// Checks the CLI at `path` with `git --version`, as the settings show it.
/// Blocks for at most a few seconds, so it runs off the UI thread.
pub fn check(path: &Path) -> Result<String, CheckError> {
    if !is_executable(path) {
        return Err(if path.exists() {
            CheckError::NotExecutable
        } else {
            CheckError::Missing
        });
    }
    let output =
        run(path, None, &["--version".to_owned()], CHECK_TIMEOUT).map_err(CheckError::Failed)?;
    stash::parse_version(&output.stdout).ok_or_else(|| {
        let text = if output.stderr.trim().is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        CheckError::Failed(text.trim().to_owned())
    })
}

/// What a finished command printed.
struct Output {
    success: bool,
    stdout: String,
    stderr: String,
}

/// Runs `git` with `args` in `cwd`, in English so its output reads the
/// same everywhere, and kills it after `timeout`.
fn run(
    git: &Path,
    cwd: Option<&str>,
    args: &[String],
    timeout: Duration,
) -> Result<Output, String> {
    let mut command = Command::new(git);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    // Both pipes drain as the command runs, so a long patch cannot fill one
    // and stall it.
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = drain(child.stdout.take().map(|pipe| Box::new(pipe) as _));
    let stderr = drain(child.stderr.take().map(|pipe| Box::new(pipe) as _));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("git {} timed out", args.join(" ")));
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    Ok(Output {
        success: status.success(),
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// What a failed command said.
fn said(output: &Output) -> String {
    let text = if output.stderr.trim().is_empty() {
        &output.stdout
    } else {
        &output.stderr
    };
    text.trim().to_owned()
}

/// The stashes of the repository `cwd` is in, latest first.
pub fn list(git: &Path, cwd: &str) -> Result<Vec<Stash>, String> {
    let output = run(git, Some(cwd), &stash::list_args(), RUN_TIMEOUT)?;
    if !output.success {
        return Err(said(&output));
    }
    Ok(stash::parse_list(&output.stdout))
}

/// The changes of the stash whose commit is `oid`, as a patch.
pub fn show(git: &Path, cwd: &str, oid: &str) -> Result<String, String> {
    let output = run(git, Some(cwd), &stash::show_args(oid), RUN_TIMEOUT)?;
    if !output.success {
        return Err(said(&output));
    }
    Ok(output.stdout)
}

/// Runs `op` on the repository `cwd` is in. An action on a stash finds the
/// name it has now first, as others may have come or gone since the list
/// was read.
pub fn perform(git: &Path, cwd: &str, op: &Op) -> Result<Done, Failure> {
    let args = match op {
        Op::Push {
            message,
            include_untracked,
        } => stash::push_args(message, *include_untracked),
        Op::Entry(action, oid) => {
            let list = list(git, cwd).map_err(Failure::Other)?;
            stash::action_args(*action, &list, oid).ok_or(Failure::Gone)?
        }
    };
    let output = run(git, Some(cwd), &args, RUN_TIMEOUT).map_err(Failure::Other)?;
    stash::outcome(op, output.success, &output.stdout, &output.stderr)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Not on Windows: the `git_is_looked_for_where_chosen_then_on_path_then_where_installers_put_it` below covers it.
    #[cfg(unix)]
    #[test]
    fn git_is_looked_for_where_chosen_then_on_path_then_where_installers_put_it() {
        let home = Path::new("/Users/me");
        let found = git_candidates(
            Some("~/bin/git"),
            Some("/usr/bin::relative:/opt/x"),
            Some(home),
        );
        assert_eq!(
            found,
            [
                "/Users/me/bin/git",
                "/usr/bin/git",
                "/opt/x/git",
                "/opt/homebrew/bin/git",
                "/usr/local/bin/git",
            ]
            .map(PathBuf::from)
        );
    }

    // Not on macOS, Linux: the `git_is_looked_for_where_chosen_then_on_path_then_where_installers_put_it` above covers it.
    #[cfg(windows)]
    #[test]
    fn git_is_looked_for_where_chosen_then_on_path_then_where_installers_put_it() {
        let installed = tern_core::dirs::program_files().join(r"Git\cmd\git.exe");
        let found = git_candidates(
            Some(r"~\bin\git.exe"),
            Some(r"D:\Tools\git;relative"),
            Some(Path::new(r"C:\Users\Jo")),
        );
        assert_eq!(found[0], Path::new(r"C:\Users\Jo\bin\git.exe"));
        let place = |path: &Path| found.iter().position(|found| found == path);
        let on_path = place(Path::new(r"D:\Tools\git\git.exe"));
        assert!(
            on_path.is_some() && on_path < place(&installed),
            "{found:?}"
        );
    }
}
