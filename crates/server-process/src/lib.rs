//! Programs the server runs, which end together with what they started.
//!
//! Ending a program on Windows ends only that program, and nothing asks it to clean up first: an
//! agent would leave its MCP servers and commands running, and a launcher script (npm's `.cmd`)
//! the agent itself. So there each one runs in a Job Object, a [`Tree`], and everything in it
//! ends at once: when the program is stopped, when it has ended by itself and its [`Child`] is
//! dropped, and when the server ends, however that happens. On Unix a program gets a signal and
//! the end of its input, and stops what it started itself or through the process group its
//! caller gave it, so the [`Tree`] of [`spawn`] and [`follow`] do nothing there.
//!
//! A program run for a check, such as `claude --version`, reads no input that could tell it the
//! server is gone, and may hang. [`spawn_check`] ends it with the server on every system, also when
//! the server is killed right as it starts it.
//!
//! A program that must finish what it writes when the server ends, such as Git, is started without
//! this.

use std::io;
use std::ops::{Deref, DerefMut};
use std::process::{Output, Stdio};

use tokio::process::Command;

#[cfg(test)]
mod check_tests;
#[cfg(windows)]
mod list;
#[cfg(windows)]
mod parent;
#[cfg(windows)]
mod running;
// Not on macOS, Linux: a `Tree` does nothing there, and `check_tests` covers what does.
#[cfg(all(test, windows))]
mod tests;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use parent::wait_for_parent;
#[cfg(windows)]
pub use running::end_running;
#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

pub use platform::{Tree, follow};

/// A program [`spawn`] started. Dropping it ends the program.
#[derive(Debug)]
pub struct Child {
    child: tokio::process::Child,
    tree: Tree,
}

/// Starts `command`. On Windows this sets the command's creation flags.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    let (child, tree) = platform::spawn(command.kill_on_drop(true))?;
    Ok(Child { child, tree })
}

/// Starts `command`, a short run that checks something, so that it and what it starts end with the
/// server, however the server ends. It gets an empty standard input. This sets the command's
/// creation flags on Windows, and its process group on Unix.
pub fn spawn_check(command: &mut Command) -> io::Result<Child> {
    let (child, tree) = platform::spawn_check(command.stdin(Stdio::null()).kill_on_drop(true))?;
    Ok(Child { child, tree })
}

/// Runs a check to its end and collects what it writes, as [`Command::output`] does.
pub async fn check_output(command: &mut Command) -> io::Result<Output> {
    spawn_check(command.stdout(Stdio::piped()).stderr(Stdio::piped()))?
        .wait_with_output()
        .await
}

impl Child {
    /// Ends the program without waiting for it to exit.
    pub fn start_kill(&mut self) -> io::Result<()> {
        self.tree.end()?;
        self.child.start_kill()
    }

    /// Ends the program and waits for it to exit.
    pub async fn kill(&mut self) -> io::Result<()> {
        self.start_kill()?;
        self.child.wait().await.map(drop)
    }

    /// Waits for the program to exit and collects what it wrote.
    pub async fn wait_with_output(self) -> io::Result<Output> {
        // Held until then: letting go of it ends the program.
        let _tree = self.tree;
        self.child.wait_with_output().await
    }

    /// The program and what it started, to end them or ask about them from elsewhere.
    pub fn tree(&self) -> Tree {
        self.tree.clone()
    }
}

impl Deref for Child {
    type Target = tokio::process::Child;

    fn deref(&self) -> &Self::Target {
        &self.child
    }
}

impl DerefMut for Child {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.child
    }
}
