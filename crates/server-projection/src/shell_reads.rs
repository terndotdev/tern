//! The shell's reads in own mode (`docs/server-orchestration.md`, "The shell in own mode"):
//! `orchestration.getTurnItem`, `orchestration.getArchivedShellSnapshot`,
//! `orchestration.searchThreads` and `orchestration.subscribeShell`, answered by the ported
//! orchestration reads (`crate::orchestration`) over the owned database, with project enrichment
//! kept by own mode.
//!
//! Where those reads cannot answer exactly as upstream would, own mode answers this way:
//!
//! - A pending V1 transcript is imported before a turn item is read, as upstream's
//!   `ensureProjectionTranscript` does.
//! - A row or text the reads do not port is refused with upstream's error for the method
//!   and a cause that names it, as own mode's other refusals do.
//! - A repository identity a source control provider could refine is sent as it was before the
//!   refine (`identity::settled`).
//! - A shell stream that stops fails with upstream's `OrchestrationV2GetShellSnapshotError`: a
//!   client further behind than the live budget with upstream's
//!   `LiveStreamBufferError`, a row it does not port with a cause that names it.
//! - A payload the schema refuses ends with a defect, as upstream's RPC layer ends it.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::enrich::{Available, Enrichment};
use crate::legacy::Legacy;
use crate::search;
use crate::shell::{self, project::Project};
use crate::turn_item;
use tern_server_projection_model::shell::answers::{
    archived_error, defect, not_read, search_error, turn_item_error, unported,
};
use tern_server_store::db::Database;
use tern_server_store::{ReadError, Source};
use tern_server_wire::Answer;

pub use tern_server_projection_model::shell::answers::{refused_stream, stream_end};

pub struct Shell {
    db: Arc<Database>,
    legacy: Arc<Legacy>,
    pub enrichment: Enrichment,
}

fn read_error(error: &ReadError) -> Value {
    match error {
        ReadError::Sqlite(error) => Value::String(error.to_string()),
    }
}

impl Shell {
    pub fn new(db: Arc<Database>, legacy: Arc<Legacy>, enrichment: Enrichment) -> Arc<Self> {
        Arc::new(Self {
            db,
            legacy,
            enrichment,
        })
    }

    /// `orchestration.getTurnItem`. It blocks.
    pub fn turn_item(&self, payload: Option<&Value>) -> Answer {
        let Some(input) = payload.and_then(turn_item::Input::read) else {
            return defect("orchestration.getTurnItem");
        };
        let thread_id = input.thread_id.as_str();
        if let Err(error) = self.legacy.ensure(thread_id) {
            let cause = json!({
                "name": "OrchestratorProjectionError",
                "message": format!("Failed to load orchestration projection for thread {thread_id}."),
                "cause": error.cause(thread_id),
            });
            return Answer::Exit(Err(turn_item_error(thread_id, cause)));
        }
        let row = match self.db.view(|snapshot| turn_item::read(snapshot, &input)) {
            Ok(row) => row,
            Err(error) => return Answer::Exit(Err(turn_item_error(thread_id, read_error(&error)))),
        };
        let answer = match row {
            // Imported a moment ago; only a V1 row written since could leave it pending.
            turn_item::Row::ImportPending => None,
            row => turn_item::answer(&row),
        };
        Answer::Exit(answer.ok_or_else(|| {
            let cause = format!(
                "tern-server does not read turn item {} yet; it reads commands, file \
                 changes and tool calls stored as upstream writes them.",
                input.item_id
            );
            turn_item_error(thread_id, Value::String(cause))
        }))
    }

    /// `orchestration.getArchivedShellSnapshot`. It blocks.
    pub fn archived(&self, payload: Option<&Value>) -> Answer {
        // `Schema.Struct({})` takes any object.
        if !payload.is_some_and(Value::is_object) {
            return defect("orchestration.getArchivedShellSnapshot");
        }
        let archived = match self.db.view(shell::archived) {
            Ok(Ok(archived)) => archived,
            Ok(Err(why)) => return Answer::Exit(Err(archived_error(not_read(&unported(why))))),
            Err(error) => return Answer::Exit(Err(archived_error(read_error(&error)))),
        };
        let identities = self.identities(&archived.projects);
        Answer::Exit(Ok(shell::archived_answer(&archived, &identities)))
    }

    /// `ProjectService.listShells`, or its shells of `ids`: the projects not deleted, each with
    /// its repository identity as `enrichShell` adds it. It blocks.
    pub fn project_shells(&self, ids: Option<&[String]>) -> Result<Value, String> {
        let projects = match self.db.view(shell::projects) {
            Ok(Ok(projects)) => projects,
            Ok(Err(why)) => return Err(unported(why)),
            Err(error) => {
                return Err(match read_error(&error) {
                    Value::String(text) => text,
                    other => other.to_string(),
                });
            }
        };
        let projects: Vec<Project> = projects
            .into_iter()
            .filter(|project| ids.is_none_or(|ids| ids.contains(&project.id)))
            .collect();
        let identities = self.identities(&projects);
        Ok(Value::Array(
            projects
                .iter()
                .zip(&identities)
                .map(|(project, identity)| project.shell(identity))
                .collect(),
        ))
    }

    /// `ThreadManagementService.getThreadShell`: the thread's shell, archived or deleted ones
    /// included, or `null` when there is none. It blocks.
    pub fn thread_shell(&self, thread_id: &str) -> Result<Value, String> {
        let filter = shell::rows::Filter {
            thread_id: Some(thread_id),
            location: shell::rows::Location::Any,
            thread_ids: None,
            include_deleted: true,
        };
        match self.db.view(|snapshot| shell::threads(snapshot, &filter)) {
            Ok(Ok(threads)) => Ok(threads
                .threads
                .into_iter()
                .chain(threads.archived_threads)
                .next()
                .unwrap_or(Value::Null)),
            Ok(Err(why)) => Err(unported(why)),
            Err(error) => Err(match read_error(&error) {
                Value::String(text) => text,
                other => other.to_string(),
            }),
        }
    }

    /// The folder a thread works in: its worktree, else its project's folder. Nothing for a
    /// thread or a project that is not there. It blocks.
    pub fn workspace_root(&self, thread_id: &str) -> Option<String> {
        let thread = self.thread_shell(thread_id).ok()?;
        if let Some(path) = thread["worktreePath"]
            .as_str()
            .filter(|path| !path.is_empty())
        {
            return Some(path.to_owned());
        }
        let ids = [thread["projectId"].as_str()?.to_owned()];
        let projects = self.project_shells(Some(&ids)).ok()?;
        projects.as_array()?.first()?["workspaceRoot"]
            .as_str()
            .map(str::to_owned)
    }

    /// `getShellSnapshot({ location: "active", threadIds })`, as `tern_thread_list` reads the
    /// shells of a page: `{ snapshotSequence, threads }`. It blocks.
    pub fn active_shells(&self, thread_ids: &[String]) -> Result<Value, String> {
        let filter = shell::rows::Filter {
            thread_id: None,
            location: shell::rows::Location::Active,
            thread_ids: Some(thread_ids),
            include_deleted: false,
        };
        match self.db.view(|snapshot| shell::threads(snapshot, &filter)) {
            Ok(Ok(threads)) => Ok(json!({
                "snapshotSequence": threads.snapshot_sequence,
                "threads": threads.threads,
            })),
            Ok(Err(why)) => Err(unported(why)),
            Err(error) => Err(match read_error(&error) {
                Value::String(text) => text,
                other => other.to_string(),
            }),
        }
    }

    /// Each project's repository identity as `enrichProjectShells` adds it.
    pub fn identities(&self, projects: &[Project]) -> Vec<Value> {
        projects
            .iter()
            .map(
                |project| match self.enrichment.get_available(&project.workspace_root) {
                    Available::Known { identity, .. } => identity,
                    // Own mode's lookups settle every identity (`enrich::Settled`).
                    Available::Unsure => Value::Null,
                },
            )
            .collect()
    }

    /// `orchestration.searchThreads`, at `now` in epoch milliseconds. It blocks.
    pub fn search(&self, payload: Option<&Value>, now: f64) -> Answer {
        let Some(payload) = payload else {
            return defect("orchestration.searchThreads");
        };
        let Some(input) = search::Input::read(payload) else {
            // A valid search with `olderSettledBefore`, which tern does not send.
            let mut without = payload.clone();
            if let Some(object) = without.as_object_mut()
                && object.remove("olderSettledBefore").is_some()
                && search::Input::read(&without).is_some()
            {
                return Answer::Exit(Err(search_error(Value::String(
                    "tern-server does not search older settled threads yet.".to_owned(),
                ))));
            }
            return defect("orchestration.searchThreads");
        };
        Answer::Exit(search::answer(&*self.db, &input, now).map_err(|refusal| {
            search_error(match refusal {
                search::Refusal::Row => Value::String(
                    "tern-server does not search text or times it cannot grade exactly as \
                         upstream does yet."
                        .to_owned(),
                ),
                search::Refusal::Store => {
                    Value::String("The database could not be read.".to_owned())
                }
            })
        }))
    }
}
