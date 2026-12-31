//! Pointing a project at the folder it was moved to (`project.update` with a `workspaceRoot`).
//!
//! The user moved the files, so tern moves none. The project keeps its id, its threads and its
//! settings, and what names the old folder is moved along:
//!
//! - In the transaction that changes the folder: the folders its threads work in and their
//!   checkpoints are of, the folders it tracks, and those its schedules and the worktrees of its
//!   workflow runs name ([`records`]).
//! - After it: the threads' worktrees find the repository again ([`worktrees`]), and Claude's
//!   memory of the project is copied ([`memory`]). Neither undoes the change when it fails. The
//!   answer says what is left for the user (`tern_protocol::project::FolderChange`).
//!
//! It is refused while something of the project works in the old folder, and, until the user says
//! so, when the new folder is of another repository ([`repository`]). Then it is no move, so
//! nothing but the project's own folder changes.
//!
//! The agents' sessions go on where their agent can resume them in another folder. Those kept
//! open between turns are closed first, since their processes work in the old one.

mod memory;
mod moves;
mod records;
mod repository;
mod worktrees;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{OptionalExtension, Transaction};
use tern_protocol::project::{FolderChange, FolderRefusal, MemoryLeft};
use tern_server_projection::enrich::Available;
use tern_server_projection::identity::Identity;
use tern_server_threads::threads::{self, launch, project_folder};

use self::moves::Moves;
use self::repository::{Checkout, Fit};
use crate::{Command, Failure, Projects, Row, active_owner, folders, live_projects};

/// The new folder of a `project.update`.
#[derive(Debug, Clone)]
pub struct NewFolder {
    pub workspace_root: String,
    /// Whether the user said it is right although it is another repository's.
    pub allow_other_repository: bool,
}

/// A change of folder that nothing stands in the way of.
struct Plan {
    row: Row,
    /// The new folder, as the project keeps it.
    root: String,
    checkout: Option<Checkout>,
    /// Whether the project was moved there, rather than pointed at another one.
    is_move: bool,
    moves: Moves,
}

impl Projects {
    /// Says where Claude Code keeps its config, a folder for each account.
    pub fn attach_claude_homes(&self, homes: impl Fn() -> Vec<PathBuf> + Send + Sync + 'static) {
        let _ = self.claude_homes.set(Box::new(homes));
    }

    /// Points the project at `folder` and carries along what names the old one. `title` is a new
    /// title sent with it. `None` when the project has the folder already.
    pub(crate) async fn change_folder(
        self: &Arc<Self>,
        command_id: &str,
        project_id: &str,
        title: Option<&str>,
        folder: &NewFolder,
    ) -> Result<Option<FolderChange>, Failure> {
        let (this, id, folder) = (self.clone(), project_id.to_owned(), folder.clone());
        let planned = off_thread(move || this.plan_folder(&id, &folder)).await?;
        let Some((plan, threads)) = planned else {
            return Ok(None);
        };
        // Before the change, so a turn that starts meanwhile keeps the folder from changing
        // instead of going on in a session of the old one.
        self.threads.release_idle_sessions(&threads).await;
        let (this, command_id) = (self.clone(), command_id.to_owned());
        let title = title.map(str::to_owned);
        off_thread(move || this.carry_out(&plan, command_id, title))
            .await
            .map(Some)
    }

    fn plan_folder(
        &self,
        project_id: &str,
        folder: &NewFolder,
    ) -> Result<Option<(Plan, HashSet<String>)>, Failure> {
        let (row, projects, threads) = self.db.read(|transaction| {
            let row = crate::read_row(transaction, project_id, false)?;
            let threads = threads::project_threads(transaction, project_id)?;
            Ok::<_, Failure>((row, live_projects(transaction)?, threads))
        })?;
        let row = row.ok_or(Failure::NotFound)?;
        let root = existing_folder(&folder.workspace_root)?;
        if root == row.workspace_root {
            return Ok(None);
        }
        if launch::is_scratch_root(self.threads.state_dir(), &row.workspace_root) {
            return Err(Failure::Invalid(
                "The folder of threads without a project cannot be changed.".to_owned(),
            ));
        }
        let (old, new) = (Path::new(&row.workspace_root), Path::new(&root));
        if folders::is_worktree_container(new) {
            return Err(refused(FolderRefusal::HoldsWorktrees { path: root }));
        }
        let others = || {
            projects
                .iter()
                .filter(|other| other.project_id != row.project_id)
        };
        let has_it = |other: &&Row| crate::same_folder(Path::new(&other.workspace_root), new);
        if let Some(owner) = others().find(has_it) {
            let project = owner.title.clone();
            return Err(refused(FolderRefusal::Taken { project }));
        }
        self.db
            .read(|transaction| check_idle(transaction, project_id))?;
        self.check_terminals(old, &threads)?;

        let checkout = repository::checkout(new);
        let fit = {
            let known = self.known_repository(&row)?;
            let key = || self.enrichment.look_up(&root).and_then(key_of);
            repository::fit(old, &known, new, checkout.as_ref(), key)
        };
        if let Fit::Other { is_repository } = fit
            && !folder.allow_other_repository
        {
            return Err(refused(FolderRefusal::OtherRepository { is_repository }));
        }
        let is_move = fit == Fit::Same;
        let mut moves = Moves::default();
        if is_move {
            moves.add(old, new);
            // The worktrees name the repository, whose top may be above the project.
            if let Some(memory) = memory::roots(old, new, checkout.as_ref()) {
                for former in &memory.0 {
                    moves.add(former, &memory.1);
                }
            }
        }
        let plan = Plan {
            row,
            root,
            checkout,
            is_move,
            moves,
        };
        Ok(Some((plan, threads.into_iter().collect())))
    }

    /// Refuses while a terminal of one of `threads` runs in `old`.
    fn check_terminals(&self, old: &Path, threads: &[String]) -> Result<(), Failure> {
        let real = moves::former_real_path(old);
        let is_in =
            |cwd: &str| Path::new(cwd).starts_with(old) || Path::new(cwd).starts_with(&real);
        let open = self.threads.terminals_in(&is_in);
        let Some(thread) = open.into_iter().find(|thread| threads.contains(thread)) else {
            return Ok(());
        };
        let thread = self.db.read(|transaction| {
            transaction
                .query_row(
                    "SELECT title FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
                    [&thread],
                    |row| row.get(0),
                )
                .optional()
        })?;
        Err(refused(FolderRefusal::TerminalOpen { thread }))
    }

    /// What the server knows of the repository the project was in.
    fn known_repository(&self, row: &Row) -> Result<repository::Known, Failure> {
        let mut known = self
            .db
            .read(|transaction| records::known(transaction, row))?;
        if let Available::Known { identity, .. } = self.enrichment.peek(&row.workspace_root) {
            known.key = identity["canonicalKey"].as_str().map(str::to_owned);
        }
        Ok(known)
    }

    fn carry_out(
        &self,
        plan: &Plan,
        command_id: String,
        title: Option<String>,
    ) -> Result<FolderChange, Failure> {
        let (id, old) = (&plan.row.project_id, &plan.row.workspace_root);
        let command = Command::MetaUpdate {
            command_id,
            project_id: id.clone(),
            title,
            workspace_root: Some(plan.root.clone()),
            tracked_folders: Some(plan.tracked_folders()),
            defaults: Vec::new(),
        };
        // Looked at again with the change, so nothing starts in the old folder in between.
        let along = |transaction: &Transaction<'_>| {
            check_idle(transaction, id)?;
            project_folder::move_folders(transaction, id, &|path| plan.moves.text(path))?;
            records::move_folders(transaction, id, &plan.moves)?;
            Ok(())
        };
        self.commit_with(command, None, Some(&along))
            .map_err(|failure| self.name_owner(failure))?;
        self.enrichment
            .invalidate([old.as_str(), plan.root.as_str()]);
        // From here on the folder is changed, so nothing that fails may answer that it is not.
        // The worktrees are read again, as some moved with the folder.
        let worktrees = self
            .db
            .read(|transaction| records::worktrees(transaction, id))
            .unwrap_or_else(|error: rusqlite::Error| {
                tracing::error!(project = id, %error, "a moved project's worktrees were not read");
                Vec::new()
            });
        let mut broken_worktrees = worktrees::repair(&worktrees, &plan.moves);
        let is_worktree = plan.checkout.as_ref().is_some_and(|new| new.is_linked);
        if plan.is_move && is_worktree {
            broken_worktrees.extend(worktrees::repair_itself(Path::new(&plan.root)));
        }
        let change = FolderChange {
            broken_worktrees,
            memories_left: self.bring_memory(plan),
        };
        tracing::info!(project = id, ?change, "changed a project's folder");
        Ok(change)
    }

    /// Copies Claude's memory of the project to the new folder's, and gives those left behind.
    fn bring_memory(&self, plan: &Plan) -> Vec<MemoryLeft> {
        let (old, new) = (Path::new(&plan.row.workspace_root), Path::new(&plan.root));
        let roots = memory::roots(old, new, plan.checkout.as_ref()).filter(|_| plan.is_move);
        let (Some((former, now)), Some(homes)) = (roots, self.claude_homes.get()) else {
            return Vec::new();
        };
        // The memory of a repository is that of every project in it.
        let projects = match self.db.read(live_projects) {
            Ok(projects) => projects,
            Err(error) => {
                tracing::error!(%error, "Claude's memory was not copied: the projects were not read");
                return Vec::new();
            }
        };
        let shares_it = projects
            .iter()
            .filter(|other| other.project_id != plan.row.project_id)
            .any(|other| {
                let folder = Path::new(&other.workspace_root);
                let real = moves::former_real_path(folder);
                let is_in = |root: &PathBuf| folder.starts_with(root) || real.starts_with(root);
                let is_worktree_of = |root: &PathBuf| {
                    root.is_dir()
                        && repository::checkout(folder).is_some_and(|checkout| {
                            checkout.is_linked && checkout.common.parent() == Some(root)
                        })
                };
                former
                    .iter()
                    .any(|root| is_in(root) || is_worktree_of(root))
            });
        if shares_it {
            return Vec::new();
        }
        memory::bring(&homes(), &former, &now)
    }

    /// The refusal of a folder another project took meanwhile, by that project's title.
    fn name_owner(&self, failure: Failure) -> Failure {
        let Failure::Conflict { workspace_root, .. } = &failure else {
            return failure;
        };
        let owner = self
            .db
            .read(|transaction| active_owner(transaction, workspace_root));
        match owner {
            Ok(Some(owner)) => refused(FolderRefusal::Taken {
                project: owner.title,
            }),
            _ => failure,
        }
    }
}

impl Plan {
    /// The repositories in the new folder, and the folders the user added, where they are now.
    fn tracked_folders(&self) -> Vec<folders::Folder> {
        let mut added = self.row.tracked_folders();
        for folder in &mut added {
            if let Some(path) = self.moves.text(&folder.path) {
                folder.path = path;
            }
        }
        folders::merge(&folders::discover(&self.root), &added)
    }
}

async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(Failure::operation("change-folder", error)))
}

fn refused(refusal: FolderRefusal) -> Failure {
    Failure::Folder(refusal)
}

/// `folder` as a project keeps it, or why it cannot be one's.
fn existing_folder(folder: &str) -> Result<String, Failure> {
    crate::normalize_workspace_root(folder).map_err(|failure| {
        let path = folders::resolve(&folders::expand_home(folder.trim(), &folders::home()));
        let at = path.display().to_string();
        match std::fs::metadata(&path) {
            Ok(metadata) if !metadata.is_dir() => refused(FolderRefusal::NotFolder { path: at }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                refused(FolderRefusal::NotFound { path: at })
            }
            // It says what the system said, such as that the server may not look.
            _ => failure,
        }
    })
}

/// Refuses while an agent of the project, or a step of one of its workflow runs, works.
fn check_idle(transaction: &Transaction<'_>, project_id: &str) -> Result<(), Failure> {
    if let Some(thread) = project_folder::at_work(transaction, project_id)? {
        return Err(refused(FolderRefusal::ThreadRunning { thread }));
    }
    if let Some(run) = records::running_step(transaction, project_id)? {
        return Err(refused(FolderRefusal::StepRunning { run }));
    }
    Ok(())
}

fn key_of(identity: Identity) -> Option<String> {
    match identity {
        Identity::Found(found) => Some(found.get("canonicalKey")?.as_str()?.to_owned()),
        Identity::None | Identity::Unsure => None,
    }
}
