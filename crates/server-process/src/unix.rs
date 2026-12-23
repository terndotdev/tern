//! Unix ends a program with a signal, and what it started by the program's own doing.

use std::io;

use tokio::process::{Child, Command};

/// Nothing to hold: see the crate's documentation.
#[derive(Debug, Clone)]
pub struct Tree;

impl Tree {
    /// Ends everything in the tree.
    pub fn end(&self) -> io::Result<()> {
        Ok(())
    }

    /// Lets what runs in the tree go on after it and after the server.
    pub fn release(&self) -> io::Result<()> {
        Ok(())
    }
}

/// Ends what a program that something else started for the server leaves running. A process group
/// does that here.
pub fn follow(_pid: u32) -> io::Result<()> {
    Ok(())
}

pub(crate) fn spawn(command: &mut Command) -> io::Result<(Child, Tree)> {
    Ok((command.spawn()?, Tree))
}
