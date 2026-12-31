//! Git, asked about a project's folder while a thread's start waits for the answer.

use std::io;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// How long Git has to answer. It reads a few small files, so one that takes longer is stuck, and
/// a conversation must not wait for it.
pub(crate) const PATIENCE: Duration = Duration::from_secs(5);

/// `git` with `args` in `cwd`.
pub(crate) fn command(cwd: &str, args: &[&str]) -> Command {
    let mut git = Command::new("git");
    git.arg("-C").arg(cwd).args(args);
    git
}

/// Runs `git` with no input and stops it after `patience`, which is an error as not starting is.
/// Its output has to fit a pipe, since nothing reads it before Git ends.
pub(crate) fn answer(mut git: Command, patience: Duration) -> io::Result<Output> {
    let mut child = git
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + patience;
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("it did not end within {} ms", patience.as_millis()),
            ));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    child.wait_with_output()
}
