//! Where a new thread works and on which branch, the branches there are to pick from,
//! and the checkout under way for it.

use tern_composer::new_thread;
use tern_core::{Answer, Asked, Ticket};
use tern_git::branches::{self, Choice, Pick, Refs};
use tern_git::draft::{Draft, Toolbar};
use tern_protocol::shell::ProjectShell;
use tern_protocol::vcs::VcsRef;

use super::super::{Effect, Out, Request, Server, State};
use super::{GitEffect, GitRequest};

/// What becomes of it.
pub enum DraftChange {
    /// The server answered [`GitRequest::ReadRefs`], or can no longer.
    RefsRead(Answer<Refs>),
    /// The server checked a branch out, and says which that is if it knows, or why it
    /// did not.
    ///
    /// It does not say which checkout that was. So one that ends after the user began
    /// another new thread counts for the checkout of that, if there is one.
    CheckedOut(Result<Option<String>, String>),
}

/// What the user asks of the new thread on screen.
pub enum DraftAsk {
    /// To work there.
    Work(Choice),
    /// To work in the worktree of the project's latest thread.
    UsePreviousWorktree,
    /// To have the branches read again, as the picker opens.
    ReadBranches,
    /// To work on this branch, which is checked out first where that is needed.
    PickBranch(VcsRef),
    CreateBranch(String),
}

/// The new thread's, from when one begins until the next does or the window leaves the
/// server. It stays while a thread is on screen: a checkout goes on, and the user hears
/// if that fails.
pub(in super::super) struct NewThread {
    draft: Draft,
    refs: Option<Asked<Refs>>,
}

impl NewThread {
    pub(in super::super) fn new() -> Self {
        Self {
            draft: Draft::default(),
            refs: None,
        }
    }

    /// Has the branches of `folder` read, in place of any read under way.
    fn read(&mut self, folder: String) -> (String, Ticket<Refs>) {
        self.draft.start_read(folder.clone());
        let (asked, ticket) = Asked::new();
        self.refs = Some(asked);
        (folder, ticket)
    }
}

impl State {
    pub(super) fn change_draft(&mut self, change: DraftChange) -> Out {
        let mut out = Out::nothing();
        match change {
            DraftChange::RefsRead(answer) => {
                let new = self.on_screen.new_thread_mut();
                if let Some(refs) = new.refs.as_ref().and_then(|asked| asked.open(answer)) {
                    new.draft.finish_read(refs);
                    new.refs = None;
                }
            }
            DraftChange::CheckedOut(result) => {
                let new = self.on_screen.new_thread_mut();
                let Some(result) = new.draft.checked_out(result) else {
                    return out;
                };
                if let Err(reason) = result {
                    out.effects
                        .push(Effect::Git(GitEffect::CheckoutFailed(reason)));
                }
                // The branch checked out in the folder is another, or the thread moved.
                self.read_refs(&mut out);
            }
        }
        out
    }

    pub(super) fn ask_of_draft(&mut self, ask: DraftAsk) -> Out {
        let mut out = Out::nothing();
        let Some(project) = self.draft().cloned() else {
            return out;
        };
        match ask {
            DraftAsk::Work(choice) => self.work_in(choice, &mut out),
            DraftAsk::UsePreviousWorktree => {
                let current = self.new_thread().worktree();
                let shell = self.servers.active().map(Server::shell);
                let previous =
                    shell.and_then(|shell| branches::previous_worktree(shell, &project, current));
                if let Some(previous) = previous {
                    self.work_in(previous.choice(), &mut out);
                }
            }
            DraftAsk::ReadBranches => self.read_refs(&mut out),
            DraftAsk::PickBranch(picked) => {
                let Some(root) = self.draft_root().filter(|_| !self.checks_out()) else {
                    return out;
                };
                match branches::pick(self.new_thread().choice(), root, &picked) {
                    Pick::Choose(choice) => self.work_in(choice, &mut out),
                    Pick::Checkout {
                        cwd: folder,
                        ref_name: branch,
                        local_name,
                        workspace,
                    } => {
                        let request = GitRequest::CheckOut { folder, branch };
                        self.ask_server(request, &mut out);
                        let new = self.on_screen.new_thread_mut();
                        new.draft.check_out(workspace, local_name);
                    }
                }
            }
            DraftAsk::CreateBranch(branch) => {
                let Some(root) = self.draft_root().filter(|_| !self.checks_out()) else {
                    return out;
                };
                let choice = self.new_thread().choice();
                let workspace = choice.workspace.clone();
                let request = GitRequest::CreateBranch {
                    folder: branches::checkout_folder(choice, root).to_owned(),
                    branch: branch.clone(),
                };
                self.ask_server(request, &mut out);
                let new = self.on_screen.new_thread_mut();
                new.draft.check_out(workspace, branch);
            }
        }
        out
    }

    /// Has the new thread on screen follow its project: it works where the project's new
    /// threads do until the user chooses, and offers the branches of its folder.
    pub(in super::super) fn follow_draft(&mut self, out: &mut Out) {
        if self.draft().is_none() {
            return;
        }
        // A thread without a project gets a folder of its own, and has no repository to
        // make a worktree of.
        let project = self.draft_project();
        let mode = self.servers.active().and_then(|server| {
            let without_project = project.is_some_and(|project| server.is_no_project(project));
            (!without_project)
                .then(|| new_thread::default_workspace(project, server.config()))
                .flatten()
        });
        self.on_screen.new_thread_mut().draft.take_default(mode);
        let folder = self.refs_folder();
        if folder == self.new_thread().folder() {
            return;
        }
        if folder.is_some() {
            self.read_refs(out);
        } else {
            let new = self.on_screen.new_thread_mut();
            new.draft.forget_refs();
            new.refs = None;
        }
    }

    /// Works where the user chose, and reads the branches of another folder.
    fn work_in(&mut self, choice: Choice, out: &mut Out) {
        if self.on_screen.new_thread_mut().draft.choose(choice) {
            self.read_refs(out);
        }
    }

    fn read_refs(&mut self, out: &mut Out) {
        if let Some(folder) = self.refs_folder().map(str::to_owned) {
            let (folder, ticket) = self.on_screen.new_thread_mut().read(folder);
            self.ask_server(GitRequest::ReadRefs { folder, ticket }, out);
        }
    }

    fn ask_server(&self, request: GitRequest, out: &mut Out) {
        let server = self.servers.active().map(Server::id);
        let request = server.map(|server| Request::Git { server, request });
        out.requests.extend(request);
    }

    fn checks_out(&self) -> bool {
        self.new_thread().is_checking_out()
    }

    fn draft_project(&self) -> Option<&ProjectShell> {
        let project = self.draft()?;
        let mut projects = self.servers.active()?.shell().projects.iter();
        projects.find(|row| &row.id == project)
    }

    /// The folder whose branches the new thread on screen can pick from.
    fn refs_folder(&self) -> Option<&str> {
        let root = self.draft_root()?;
        Some(branches::checkout_folder(self.new_thread().choice(), root))
    }

    /// The folder of the project the new thread on screen starts in. One without a
    /// project has none until it starts: the No project's holds the folders of the other
    /// threads.
    pub fn draft_root(&self) -> Option<&str> {
        let server = self.servers.active()?;
        let project = self.draft_project()?;
        (!server.is_no_project(project)).then_some(project.workspace_root.as_str())
    }

    /// Where the new thread works, and what is known of the branches there.
    pub fn new_thread(&self) -> &Draft {
        &self.on_screen.new_thread().draft
    }

    /// What the line under the composer shows of the new thread on screen.
    pub(in super::super) fn toolbar(&self) -> Option<Toolbar> {
        let project = self.draft()?;
        let new = self.on_screen.new_thread();
        let shell = self.servers.active()?.shell();
        let previous = branches::previous_worktree(shell, project, new.draft.worktree());
        Some(new.draft.toolbar(previous, new.refs.is_some()))
    }
}
