//! Where the new thread on screen works: what is chosen for it, the branches
//! of that folder as they are read, and the checkout under way for it.

use tern_protocol::server::ThreadEnvMode;

use crate::branches::{Choice, Refs, Workspace};

#[cfg(test)]
mod tests;

/// The new thread's workspace and branch, and the branches to pick from.
#[derive(Debug, Default)]
pub struct Draft {
    choice: Choice,
    /// Whether the user chose, so the project's default no longer applies.
    overridden: bool,
    read: Option<Read>,
    /// Where the thread works once the checkout under way lands, and the
    /// branch to take when the server names none.
    checking_out: Option<(Workspace, String)>,
}

/// The branches read for a folder.
#[derive(Debug)]
struct Read {
    folder: String,
    answer: Option<Refs>,
    error: Option<String>,
}

impl Draft {
    /// Where the new thread works, and on which branch.
    pub fn choice(&self) -> &Choice {
        &self.choice
    }

    /// The worktree it works in, if it is one that already exists.
    pub fn worktree(&self) -> Option<&str> {
        match &self.choice.workspace {
            Workspace::Worktree(path) => Some(path),
            _ => None,
        }
    }

    /// Whether its workspace and branch can be chosen: its folder is in a
    /// repository, as far as is known.
    pub fn offers_git(&self) -> bool {
        self.worktree().is_some() || self.refs().is_some_and(|refs| refs.is_repo)
    }

    /// Works where the project's new threads do, until the user chooses. A
    /// folder that is not in a repository has no worktrees.
    pub fn take_default(&mut self, mode: Option<ThreadEnvMode>) {
        if self.overridden {
            return;
        }
        self.choice.workspace = if mode == Some(ThreadEnvMode::Worktree)
            && self.refs().is_none_or(|refs| refs.is_repo)
        {
            Workspace::NewWorktree
        } else {
            Workspace::Local
        };
    }

    /// Takes what the user chose. True when the thread works in another
    /// folder than before, whose branches are to be read.
    pub fn choose(&mut self, choice: Choice) -> bool {
        self.overridden = true;
        let moved = choice.workspace != self.choice.workspace;
        self.choice = choice;
        moved
    }

    /// The branches listed, once they arrived.
    pub fn refs(&self) -> Option<&Refs> {
        self.read.as_ref()?.answer.as_ref()
    }

    /// The folder whose branches are listed or being read.
    pub fn folder(&self) -> Option<&str> {
        self.read.as_ref().map(|read| read.folder.as_str())
    }

    /// Whether nothing is known of the folder's branches yet.
    pub fn is_first_read(&self) -> bool {
        self.read
            .as_ref()
            .is_some_and(|read| read.answer.is_none() && read.error.is_none())
    }

    /// Why the branches could not be read the last time.
    pub fn read_error(&self) -> Option<&str> {
        self.read.as_ref()?.error.as_deref()
    }

    /// Starts reading the branches of `folder`. The same folder's stay
    /// listed until the answer.
    pub fn start_read(&mut self, folder: String) {
        if self.folder() != Some(&folder) {
            self.read = Some(Read {
                folder,
                answer: None,
                error: None,
            });
        }
    }

    /// Takes in how the read ended. One that failed keeps the branches
    /// listed before.
    pub fn finish_read(&mut self, result: Result<Refs, String>) {
        let Some(read) = &mut self.read else {
            return;
        };
        match result {
            Ok(answer) => {
                read.answer = Some(answer);
                read.error = None;
            }
            Err(error) => read.error = Some(error),
        }
    }

    /// Lets go of the branches, once there is no folder to list.
    pub fn forget_refs(&mut self) {
        self.read = None;
    }

    /// Notes that `branch` is being checked out, for the thread to work in
    /// `workspace` once it is.
    pub fn check_out(&mut self, workspace: Workspace, branch: String) {
        self.overridden = true;
        self.checking_out = Some((workspace, branch));
    }

    pub fn is_checking_out(&self) -> bool {
        self.checking_out.is_some()
    }

    /// Takes in how the checkout under way ended: the branch checked out,
    /// when the server names it, or why it was not. `None` when none was
    /// under way.
    pub fn checked_out(
        &mut self,
        result: Result<Option<String>, String>,
    ) -> Option<Result<(), String>> {
        let (workspace, fallback) = self.checking_out.take()?;
        Some(result.map(|branch| {
            self.choice = Choice {
                workspace,
                branch: Some(branch.unwrap_or(fallback)),
            };
        }))
    }
}
