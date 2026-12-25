//! The worktrees a run's agent steps work in, which keep what they change apart from the user's
//! own checkout and from each other.
//!
//! - A plan names a step's worktree ([`PlanStep::worktree`](super::plan::PlanStep::worktree)), and
//!   the first step that names it has it made: from the project's repository, at the base the step
//!   gives or what the project has checked out. A folder never comes from a run's inputs. Later
//!   steps that name it go on in it, one after the other, and parallel branches each name their
//!   own.
//! - A worktree is recorded before Git makes it, with the commit it starts from, so a server that
//!   stopped halfway goes on from what is there. Worktrees of one run that start from the same
//!   base start from the same commit.
//! - The record and the branch both say which run a worktree belongs to, and it is used and
//!   removed only while they agree (`Worktrees::check_owned`). A worktree that is missing or has
//!   something else checked out fails the step: nothing is put in its place.
//! - What a run changed in one is read, and checked before a person's approval of it counts, by the
//!   exact contents ([`changes`]).
//! - A pull request goes out from one only as a person confirmed it ([`publish`]).
//! - What a run made stays when it ends, however it ends. Only a person removes it, one at a time
//!   ([`Workspaces::remove`]), and only when nothing in it can be lost.

pub mod changes;
pub mod publish;
mod record;

use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use rusqlite::Transaction;
use tern_server_threads::threads::Threads;
use tern_server_threads::threads::workspace::{Project, read_project};
use tern_server_vcs::worktrees::{Error as GitError, Kept, Made, Removal, Unclear};

pub use self::record::Worktree;
pub(super) use self::record::worktrees;
use super::engine::StepCall;
use super::store::{StoreError, WorkflowStore};
use super::{RunStatus, WorktreeState, sentence};

/// How many worktrees a step makes when something else takes each one's place.
const TRIES: usize = 3;

/// Why a worktree was not removed.
#[derive(Debug)]
pub enum RemoveError {
    Store(StoreError),
    /// The run made no worktree of this key.
    NotMade {
        run_id: String,
        key: String,
    },
    /// It is still being made, or removed for someone else.
    Held(String),
    /// The run has not ended, so a step may still need it.
    Needed {
        run_id: String,
        path: String,
    },
    /// Its project was deleted, so nothing says which repository it belongs to.
    NoProject(String),
    /// A thread, by its title, has an agent at work in it.
    Busy {
        path: String,
        thread: String,
    },
    /// Its folder is a project of its own, or one is in it.
    ProjectInside {
        path: String,
        project: String,
    },
    /// Something in it would be lost, or it is not surely the run's.
    Kept {
        path: String,
        why: Kept,
    },
    /// Git could not say.
    Git {
        path: String,
        why: String,
    },
}

impl From<StoreError> for RemoveError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl fmt::Display for RemoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => error.fmt(f),
            Self::NotMade { run_id, key } => {
                write!(f, "Workflow run {run_id} made no worktree {key}.")
            }
            Self::Held(name) => write!(
                f,
                "tern is still making or removing the worktree {name}. Try again in a moment."
            ),
            Self::Needed { run_id, path } => write!(
                f,
                "Workflow run {run_id} has not ended, so its steps may still need the worktree \
                 {path}. Cancel the run before removing it."
            ),
            Self::NoProject(path) => write!(
                f,
                "The project of the worktree {path} is no longer in tern, so tern cannot tell \
                 whether it may be removed. Remove it with Git if you no longer need it."
            ),
            Self::Busy { path, thread } => write!(
                f,
                "The thread \"{thread}\" is at work in the worktree {path}. Wait for it to finish, \
                 or stop it, and try again."
            ),
            Self::ProjectInside { path, project } => write!(
                f,
                "The folder of the project \"{project}\" is in the worktree {path}. Remove the \
                 project from tern first."
            ),
            Self::Kept { path, why } => write!(f, "tern kept the worktree {path}: {}", kept(why)),
            Self::Git { path, why } => {
                write!(
                    f,
                    "tern kept the worktree {path}, because Git failed: {why}"
                )
            }
        }
    }
}

impl std::error::Error for RemoveError {}

/// Why nothing was removed, and what to do about it.
fn kept(why: &Kept) -> String {
    const BY_HAND: &str = "Look at it, and remove it with Git if you no longer need it.";
    match why {
        Kept::Unclear(why) => format!("{}. {BY_HAND}", unclear(why)),
        Kept::Changes(1) => "a file in it has changes that are not committed. Commit or discard \
             them first."
            .to_owned(),
        Kept::Changes(files) => format!(
            "{files} files in it have changes that are not committed. Commit or discard them first."
        ),
        Kept::Unpublished(commits) => {
            let commits = match commits {
                1 => "a commit".to_owned(),
                commits => format!("{commits} commits"),
            };
            format!("its branch has {commits} that no remote has. Push the branch first.")
        }
        Kept::Holds(inside) => {
            format!("another worktree, {inside}, is in its folder. Move or remove that one first.")
        }
        Kept::Refused(why) => format!("Git refused to remove it: {why}. {BY_HAND}"),
    }
}

/// Why a worktree is not surely the run's.
fn unclear(why: &Unclear) -> String {
    match why {
        Unclear::Repository => "its project is no longer in the repository it was made in".into(),
        Unclear::Gone => "its folder is gone".into(),
        Unclear::Replaced => "its folder is no longer the worktree tern made there".into(),
        Unclear::OtherBranch(Some(branch)) => {
            format!("it now has the branch {branch} checked out")
        }
        Unclear::OtherBranch(None) => {
            "it has no branch checked out, as in the middle of a rebase".into()
        }
        Unclear::Unmarked => {
            "its branch no longer says that it is this run's, as one made again under its name \
             does not"
                .into()
        }
    }
}

/// Makes, finds again and removes the worktrees of runs.
pub struct Workspaces {
    threads: Arc<Threads>,
    store: Arc<WorkflowStore>,
    held: Mutex<HashSet<Held>>,
}

/// A worktree being made or removed, by its run and its name. Making one goes on when its run is
/// cancelled meanwhile.
type Held = (String, String);

/// Keeps a worktree for its holder until it is dropped.
struct Hold<'a> {
    held: &'a Mutex<HashSet<Held>>,
    worktree: Held,
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.worktree);
    }
}

impl Workspaces {
    pub fn new(threads: Arc<Threads>, store: Arc<WorkflowStore>) -> Arc<Self> {
        Arc::new(Self {
            threads,
            store,
            held: Mutex::default(),
        })
    }

    /// `None` while someone else holds the run's worktree `name`.
    fn hold(&self, run_id: &str, name: &str) -> Option<Hold<'_>> {
        let worktree = (run_id.to_owned(), name.to_owned());
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        // Made only when it is held: dropping one lets go.
        held.insert(worktree.clone()).then(|| Hold {
            held: &self.held,
            worktree,
        })
    }

    /// The run's worktree `name` for the attempt to work in, made from `base` unless the run has
    /// it already. `Err` says why there is none.
    pub(super) async fn place(
        &self,
        call: &StepCall,
        name: &str,
        project_id: &str,
        base: Option<&str>,
    ) -> Result<Worktree, String> {
        let _hold = self
            .hold(&call.run_id, name)
            .ok_or_else(|| format!("its worktree {name} is being removed."))?;
        let project = self
            .project(project_id)
            .await
            .map_err(|error| sentence(&error.to_string()))?
            .ok_or_else(|| format!("its project {project_id} is not in tern."))?;
        let (run_id, wanted) = (call.run_id.clone(), name.to_owned());
        let current = self
            .store
            .blocking(move |store| store.current_worktree(&run_id, &wanted))
            .await
            .map_err(|error| sentence(&error.to_string()))?;
        let mut worktree = match current {
            Some(worktree) if worktree.project_id != project_id => {
                return Err(format!(
                    "the run's worktree {name} was made in another project, and a worktree cannot \
                     move between projects."
                ));
            }
            Some(worktree) if worktree.state == WorktreeState::Kept => {
                return self.go_on(call, &project, worktree).await;
            }
            Some(begun) => begun,
            None => self.plan(call, name, &project, project_id, base).await?,
        };
        let settings = self.threads.settings();
        for _ in 0..TRIES {
            let owner = worktree.owner(&call.run_id);
            let made = self
                .threads
                .worktrees()
                .make_owned(&project.vcs(), &worktree.owned(&owner), &settings)
                .await
                .map_err(|error| could_not_make(&error))?;
            match made {
                // Recorded also when the run was cancelled meanwhile, so it can be removed.
                Made::Whole(path) => {
                    worktree.path = path;
                    worktree.state = WorktreeState::Kept;
                    return self.used(call, worktree).await;
                }
                Made::Partial => {
                    worktree.state = WorktreeState::Unfinished;
                    self.save(&call.run_id, worktree)
                        .await
                        .map_err(|error| sentence(&error.to_string()))?;
                    worktree = self.plan(call, name, &project, project_id, base).await?;
                }
            }
        }
        Err(format!(
            "something else took the place of its worktree {name} each time tern made one."
        ))
    }

    /// Records a worktree to make, in a place nothing has.
    async fn plan(
        &self,
        call: &StepCall,
        name: &str,
        project: &Project,
        project_id: &str,
        base: Option<&str>,
    ) -> Result<Worktree, String> {
        let worktrees = self.threads.worktrees();
        let start = worktrees
            .revision(&project.vcs(), base)
            .await
            .map_err(|error| could_not_make(&error))?;
        // Tells the runs apart for a person; a name that is taken gets a number.
        let run = call.run_id.get(..8).unwrap_or(&call.run_id);
        let (branch, path) = worktrees
            .free_place(
                &project.vcs(),
                &format!("{name}-{run}"),
                &self.threads.settings(),
            )
            .await
            .map_err(|error| could_not_make(&error))?;
        let worktree = Worktree {
            key: String::new(),
            name: name.to_owned(),
            project_id: project_id.to_owned(),
            repository: start.repository,
            path,
            branch,
            base: base.map(str::to_owned),
            base_ref: start.reference,
            base_commit: start.commit,
            state: WorktreeState::Making,
            steps: vec![call.step.clone()],
        };
        let call = call.clone();
        self.store
            .blocking(move |store| store.plan_worktree(&call, worktree))
            .await
            .map_err(|error| sentence(&error.to_string()))
    }

    /// Goes on in a worktree the run has.
    async fn go_on(
        &self,
        call: &StepCall,
        project: &Project,
        worktree: Worktree,
    ) -> Result<Worktree, String> {
        let worktree = self.still_owned(&call.run_id, project, worktree).await?;
        self.used(call, worktree).await
    }

    /// The worktree with the branch it has now, once it is surely still the run's.
    async fn still_owned(
        &self,
        run_id: &str,
        project: &Project,
        mut worktree: Worktree,
    ) -> Result<Worktree, String> {
        let owner = worktree.owner(run_id);
        let unusable = |why: String| {
            let (path, branch) = (&worktree.path, &worktree.branch);
            format!("tern cannot use its worktree {path}, on the branch {branch}: {why}")
        };
        let checked = self
            .threads
            .worktrees()
            .check_owned(&project.vcs(), &worktree.owned(&owner))
            .await
            .map_err(|error| unusable(sentence(&error.message)))?;
        match checked {
            Ok(branch) => worktree.branch = branch,
            Err(why) => {
                let next = match why {
                    Unclear::Gone => {
                        " Put the folder back, or check the branch out there again with Git."
                    }
                    Unclear::OtherBranch(_) => " Check its own branch out there again.",
                    _ => "",
                };
                return Err(unusable(format!("{}.{next}", unclear(&why))));
            }
        }
        Ok(worktree)
    }

    /// Notes that the step works in the worktree.
    async fn used(&self, call: &StepCall, mut worktree: Worktree) -> Result<Worktree, String> {
        if !worktree.steps.contains(&call.step) {
            worktree.steps.push(call.step.clone());
        }
        self.save(&call.run_id, worktree)
            .await
            .map_err(|error| sentence(&error.to_string()))
    }

    /// Removes a worktree of a run that has ended, with its branch, and answers what is left of
    /// it. It is refused, and nothing is touched, while anything in it could be lost, someone
    /// works in it or it is not surely the run's.
    pub async fn remove(
        self: &Arc<Self>,
        run_id: &str,
        key: &str,
    ) -> Result<Worktree, RemoveError> {
        let (workspaces, run_id, key) = (self.clone(), run_id.to_owned(), key.to_owned());
        // Seen through when whoever asked goes away, so no worktree is left half removed.
        tokio::spawn(async move { workspaces.remove_held(&run_id, &key).await })
            .await
            .map_err(|error| StoreError::Interrupted(error.to_string()))?
    }

    async fn remove_held(&self, run_id: &str, key: &str) -> Result<Worktree, RemoveError> {
        let name = key.split('/').next().unwrap_or(key);
        let _hold = self
            .hold(run_id, name)
            .ok_or_else(|| RemoveError::Held(name.to_owned()))?;
        let (id, wanted) = (run_id.to_owned(), key.to_owned());
        let (status, worktree) = self
            .store
            .blocking(move |store| {
                let run = store.run(&id)?.ok_or(StoreError::NoRun(id.clone()))?;
                let mut made = store.worktrees(&id)?.into_iter();
                Ok((
                    run.summary.status,
                    made.find(|worktree| worktree.key == wanted),
                ))
            })
            .await?;
        let mut worktree = worktree.ok_or_else(|| RemoveError::NotMade {
            run_id: run_id.to_owned(),
            key: key.to_owned(),
        })?;
        let path = worktree.path.clone();
        if !RunStatus::has_ended(status) {
            let run_id = run_id.to_owned();
            return Err(RemoveError::Needed { run_id, path });
        }
        if worktree.state == WorktreeState::Removed {
            return Ok(worktree);
        }
        let Some(project) = self.project(&worktree.project_id).await? else {
            return Err(RemoveError::NoProject(path));
        };
        self.check_unused(&path).await?;
        let owner = worktree.owner(run_id);
        let removed = self
            .threads
            .worktrees()
            .remove_owned(&project.vcs(), &worktree.owned(&owner))
            .await;
        match removed {
            Err(error) => Err(RemoveError::Git {
                path,
                why: sentence(&error.message),
            }),
            Ok(Removal::Kept(why)) => Err(RemoveError::Kept { path, why }),
            Ok(Removal::Removed { branch }) => {
                worktree.state = match branch {
                    Some(branch) => {
                        worktree.branch = branch;
                        WorktreeState::BranchKept
                    }
                    None => WorktreeState::Removed,
                };
                Ok(self.save(run_id, worktree).await?)
            }
        }
    }

    async fn project(&self, id: &str) -> Result<Option<Project>, StoreError> {
        let id = id.to_owned();
        self.store
            .blocking(move |store| {
                store.snapshot(|transaction| Ok(read_project(transaction, &id)?))
            })
            .await
    }

    /// Refuses a folder that a thread's agent works in or that has a project.
    async fn check_unused(&self, path: &str) -> Result<(), RemoveError> {
        let path = path.to_owned();
        self.store
            .blocking_with(move |store| {
                let folder = real(&path);
                let within = |other: &str| real(other).starts_with(&folder);
                let (thread, projects) = store
                    .snapshot(|transaction| {
                        Ok::<_, rusqlite::Error>((
                            at_work(transaction, &path)?,
                            projects(transaction)?,
                        ))
                    })
                    .map_err(StoreError::from)?;
                if let Some(thread) = thread {
                    return Err(RemoveError::Busy { path, thread });
                }
                if let Some((project, _)) = projects.into_iter().find(|(_, at)| within(at)) {
                    return Err(RemoveError::ProjectInside { path, project });
                }
                Ok(())
            })
            .await
    }

    async fn save(&self, run_id: &str, worktree: Worktree) -> Result<Worktree, StoreError> {
        let run_id = run_id.to_owned();
        self.store
            .blocking(move |store| {
                store.save_worktree(&run_id, &worktree)?;
                Ok(worktree)
            })
            .await
    }
}

/// The path with its links followed, or as it is when nothing is there.
fn real(path: &str) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.into())
}

/// The title of a thread whose agent is at work in the worktree at `path`.
fn at_work(transaction: &Transaction<'_>, path: &str) -> rusqlite::Result<Option<String>> {
    let folder = real(path);
    let found = busy(transaction)?;
    let mut found = found.into_iter();
    Ok(found
        .find(|(_, at)| real(at).starts_with(&folder))
        .map(|(thread, _)| thread))
}

/// The threads whose agent is at work in a worktree or about to be, by title, with its path. What
/// waits in the queue of a thread that was stopped starts only once a person lets it.
fn busy(transaction: &Transaction<'_>) -> rusqlite::Result<Vec<(String, String)>> {
    transaction
        .prepare(
            "SELECT t.title, json_extract(t.payload_json, '$.worktreePath') AS path \
             FROM orchestration_v2_projection_threads t \
             WHERE path IS NOT NULL AND EXISTS ( \
                 SELECT 1 FROM orchestration_v2_projection_runs r \
                 WHERE r.thread_id = t.thread_id \
                   AND (r.status IN ('preparing', 'starting', 'running', 'waiting') \
                     OR r.status = 'queued' \
                       AND json_extract(r.payload_json, '$.queueHeld') IS NOT 1))",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// The projects, by title, with their folders.
fn projects(transaction: &Transaction<'_>) -> rusqlite::Result<Vec<(String, String)>> {
    transaction
        .prepare("SELECT title, workspace_root FROM projection_projects WHERE deleted_at IS NULL")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

fn could_not_make(error: &GitError) -> String {
    format!(
        "tern could not make its worktree: {}",
        sentence(&error.message)
    )
}
