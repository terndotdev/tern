//! Unix ends a program with a signal, and what it started by the program's own doing.
//!
//! No signal comes when the server is killed. A program run for a check would go on then, for as
//! long as it hangs, so a small shell watches the server for it, as one does for Claude Code
//! (`bridge/src/claude/process.ts`).

use std::fs::File;
use std::io::{self, Write as _};
use std::process::Stdio;
use std::sync::Arc;

use tokio::process::{Child, Command};

/// Waits for a line, or for the pipe it reads to close as the server ends, and then ends its own
/// process group. The server holds the only other end of that pipe.
///
/// The shell is there before the program, which joins the group as it starts. A server killed right
/// then leaves it a moment to do so, which is what the second is for.
///
/// `kill 0` names no group: it is the shell's own, whatever is in it, and the system gives its
/// number to nothing else while the shell runs. So a shell that wakes late, after the program was
/// reaped, still ends nothing but itself.
const WATCH: &str = "read -r _ || sleep 1; kill -KILL 0";

/// What ends a check with the server. An agent has nothing to hold here: see the crate's
/// documentation.
#[derive(Debug, Clone)]
pub struct Tree(Option<Arc<Watch>>);

impl Tree {
    /// Ends everything in the tree.
    pub fn end(&self) -> io::Result<()> {
        match &self.0 {
            Some(watch) => watch.end(),
            None => Ok(()),
        }
    }

    /// Lets what runs in the tree go on after it and after the server.
    pub fn release(&self) -> io::Result<()> {
        Ok(())
    }
}

/// The shell that watches the server for one check, and leads the check's process group. Both end
/// once this is dropped.
#[derive(Debug)]
struct Watch {
    group: i32,
    /// The pipe the shell reads.
    pipe: File,
}

impl Watch {
    fn start() -> io::Result<Self> {
        // Of no kind: a shell that is not found must not read as a CLI that is not installed.
        let failed = |error: io::Error| {
            io::Error::other(format!(
                "tern could not start the shell that ends a check: {error}"
            ))
        };
        let mut shell = Command::new("/bin/sh")
            .args(["-c", WATCH, "tern-check"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(failed)?;
        let (Some(id), Some(pipe)) = (shell.id(), shell.stdin.take()) else {
            return Err(failed(io::Error::other("it has no process or no input")));
        };
        // Tokio reaps the shell once it has ended, also without the handle to it.
        Ok(Self {
            group: i32::try_from(id).map_err(io::Error::other)?,
            pipe: pipe.into_owned_fd()?.into(),
        })
    }

    fn end(&self) -> io::Result<()> {
        match (&self.pipe).write_all(b"\n") {
            // It has ended already, and the group with it.
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            written => written,
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Closing the pipe, which follows, ends the group as well, a second later.
        let _ = self.end();
    }
}

/// Ends what a program that something else started for the server leaves running. A process group
/// does that here.
pub fn follow(_pid: u32) -> io::Result<()> {
    Ok(())
}

pub(crate) fn spawn(command: &mut Command) -> io::Result<(Child, Tree)> {
    Ok((command.spawn()?, Tree(None)))
}

/// Starts `command` in the process group of a shell that ends it with the server.
pub(crate) fn spawn_check(command: &mut Command) -> io::Result<(Child, Tree)> {
    let watch = Watch::start()?;
    let child = command.process_group(watch.group).spawn()?;
    Ok((child, Tree(Some(Arc::new(watch)))))
}
