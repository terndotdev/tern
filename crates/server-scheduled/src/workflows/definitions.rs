//! Workflows that people and agents define, beside the ones tern comes with
//! ([`super::templates`]). [`GUIDE`] says how to write one, and `docs/workflow-definitions.md` how
//! they are kept.
//!
//! - A definition is a JSON file in the server's folder ([`files`]), checked and compiled to the
//!   same kind of [`Template`] as tern's own ([`format`]), so one engine carries both out.
//! - Whatever is in a file is a draft, whoever wrote it, and no run starts from a draft. A person
//!   approves one by the hash of its content, after reading what it asks of agents and what it
//!   lets them do. An approval of anything but what the file holds then is refused, so nothing
//!   that changed since it was read is approved with it.
//! - An agent saves drafts and does nothing else: it neither approves nor removes a definition.
//! - What was approved is kept whole in the database as the definition's next version
//!   ([`records`]). A later draft leaves it in use until that is approved too.
//! - A run keeps the definition it started with, and its hash, in tern's column
//!   `tern_definition_json` of `workflow_runs` ([`Kept`]). So it goes on as it was started, also
//!   after a restart, whatever became of the definition since.
//! - A defined workflow goes by its name behind [`DEFINED`], which no workflow of tern's own has,
//!   so neither a definition nor a later tern puts one in the other's place.

pub mod files;
pub mod format;
mod records;
pub(super) mod views;

use std::fmt;
use std::sync::Arc;

use rusqlite::Transaction;
use serde_json::{Value, json};

use self::files::Draft;
pub use self::files::Folder;
use self::format::Definition;
use self::records::{Approved, Record, Saved};
pub use self::views::validated;
use super::engine::{Engine, Start, Template};
use super::questions::{Respondent, by};
use super::store::{StoreError, cut};

/// How to write a definition, for the agents that do.
pub const GUIDE: &str = include_str!("definitions/guide.md");
/// A whole one.
pub const EXAMPLE: &str = include_str!("definitions/example.json");
/// Another, in which one agent splits the work and one makes each part.
pub const SPLIT: &str = include_str!("definitions/split.json");
/// One whose agent's work goes out as a pull request that a person confirms, and that then waits for
/// its checks and a review.
pub const PUBLISHING: &str = include_str!("definitions/publish.json");

/// What the name of a defined workflow starts with.
pub const DEFINED: &str = "custom/";

/// How much of a name a refusal repeats, in UTF-16 units.
const NAME_SHOWN: usize = 100;

/// What a definition says of its workflow besides the inputs and the plan.
#[derive(Debug, Clone, PartialEq)]
pub struct Defined {
    /// Names its content ([`format::hash`]).
    pub hash: String,
    pub title: Option<String>,
    pub description: Option<String>,
    /// What may start its runs.
    pub starts: Vec<Start>,
    /// When it says a schedule could start it.
    pub schedule: Option<Value>,
    /// The input that has the text of the issue or the pull request that started a run.
    pub github: Option<String>,
}

/// The template that carries the `definition` out, as `version` of `workflow`.
pub fn compiled(workflow: &str, version: u32, definition: Definition) -> Template {
    let (plan, parameters) = (definition.plan, definition.parameters.clone());
    Template {
        workflow: workflow.to_owned(),
        version,
        parameters: definition.parameters,
        plan: Arc::new(move |input| format::given(&plan, &parameters, input)),
        defined: Some(Defined {
            hash: definition.hash,
            title: definition.title,
            description: definition.description,
            starts: definition.starts,
            schedule: definition.schedule,
            github: definition.github,
        }),
    }
}

/// The definition a run was started with, which it follows to its end: `hash` and `definition`,
/// beside the `format` they are kept in.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept(Value);

/// The format this version keeps a run's definition in.
const KEPT_FORMAT: u64 = 1;

impl Kept {
    fn new(approved: &Approved) -> Self {
        Self(json!({
            "format": KEPT_FORMAT, "hash": approved.hash, "definition": approved.definition,
        }))
    }

    /// As it was read from the run's record. What is wrong with it is told once the run's plan is
    /// asked for, so it keeps no other run back.
    pub(super) fn read(kept: Value) -> Self {
        Self(kept)
    }

    pub(super) fn encode(&self) -> String {
        self.0.to_string()
    }

    /// The template the run follows. `Err` when what is kept is not what was approved, or this tern
    /// cannot read it.
    pub fn template(&self, workflow: &str, version: u32) -> Result<Template, StoreError> {
        let Self(kept) = self;
        let read = if kept["format"].as_u64() == Some(KEPT_FORMAT) {
            let hash = kept["hash"].as_str().unwrap_or_default();
            records::template(workflow, version, hash, &kept["definition"])
        } else {
            Err(format!("is in format {}", kept["format"]))
        };
        read.map_err(|why| {
            StoreError::Unreadable(format!(
                "the definition of {workflow} that the run was started with {why}"
            ))
        })
    }
}

/// The workflow that the definition `name` defines.
pub fn workflow_of(name: &str) -> String {
    format!("{DEFINED}{name}")
}

/// The definition's name, when `workflow` is a defined one.
pub fn name_of(workflow: &str) -> Option<&str> {
    workflow.strip_prefix(DEFINED)
}

fn approved(
    transaction: &Transaction<'_>,
    name: &str,
    version: u32,
) -> Result<Approved, StoreError> {
    let approved = records::version(transaction, name, version)?;
    approved.ok_or_else(|| StoreError::NotApproved {
        workflow: workflow_of(name),
        version,
    })
}

/// The template of the definition's approved `version`.
pub(super) fn template(
    transaction: &Transaction<'_>,
    name: &str,
    version: u32,
) -> Result<Template, StoreError> {
    approved(transaction, name, version)?.template(name)
}

/// The templates of every approved version. One that cannot be used is left out, since nothing can
/// start from it, and keeps none of the others back.
pub(super) fn templates(transaction: &Transaction<'_>) -> Result<Vec<Template>, StoreError> {
    let versions = records::versions(transaction)?.into_iter();
    let templates = versions.filter_map(|(name, approved)| {
        approved
            .and_then(|approved| approved.template(&name))
            .inspect_err(|error| tracing::warn!(definition = name, %error, "left out"))
            .ok()
    });
    Ok(templates.collect())
}

/// What a run of `workflow` keeps of its definition, `None` for one of tern's own. `Err` when no
/// person approved that version, or the approval was taken back.
pub(super) fn kept(
    transaction: &Transaction<'_>,
    workflow: &str,
    version: u32,
) -> Result<Option<Kept>, StoreError> {
    let Some(name) = name_of(workflow) else {
        return Ok(None);
    };
    Ok(Some(Kept::new(&approved(transaction, name, version)?)))
}

/// Who saved a draft or approved a version, as it is kept.
fn author(who: &Respondent) -> Value {
    match who {
        Respondent::Person(person) => by(person),
        Respondent::Agent { thread_id } => json!({ "threadId": thread_id }),
    }
}

/// Why a definition was not read, saved, approved or removed.
#[derive(Debug)]
pub enum DefinitionError {
    Store(StoreError),
    /// The server keeps no definitions, or their folder could not be read or written, and why.
    Files(String),
    /// What is wrong with it, for whoever wrote it.
    Invalid(String),
    NotFound(String),
    /// A new definition has the name of one that is there already.
    Taken(String),
    /// The draft is not the one that was read.
    Changed(String),
    /// An agent tried what only a person does.
    AgentRefused,
    /// The session may not start workflow runs.
    NotPermitted,
}

impl fmt::Display for DefinitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => error.fmt(f),
            Self::Files(why) => write!(
                f,
                "tern could not read or save its workflow definitions: {why}. Check the folder, \
                 and try again."
            ),
            Self::Invalid(why) => {
                write!(f, "The workflow definition cannot be used: {why}")
            }
            Self::NotFound(name) => write!(
                f,
                "There is no workflow definition named {:?}. It may have been removed.",
                cut(name, NAME_SHOWN)
            ),
            Self::Taken(name) => write!(
                f,
                "There already is a workflow definition named {name}, so nothing was saved. Read \
                 it and change that one, or pick another name."
            ),
            Self::Changed(name) => write!(
                f,
                "The draft of the workflow definition {name} was changed since it was read, so \
                 nothing was done. Read it again first."
            ),
            Self::AgentRefused => f.write_str(
                "Only a person can approve or remove a workflow definition. An agent can save a \
                 draft for a person to approve.",
            ),
            Self::NotPermitted => f.write_str(
                "This session may not start workflow runs, so it cannot change their definitions \
                 either. Use a session that may start them.",
            ),
        }
    }
}

impl std::error::Error for DefinitionError {}

impl From<StoreError> for DefinitionError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<rusqlite::Error> for DefinitionError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

impl From<std::io::Error> for DefinitionError {
    fn from(error: std::io::Error) -> Self {
        Self::Files(error.to_string())
    }
}

/// Refuses all but a person whose session may start runs.
fn person(who: &Respondent) -> Result<(), DefinitionError> {
    match who {
        Respondent::Agent { .. } => Err(DefinitionError::AgentRefused),
        Respondent::Person(person) if !person.may_start => Err(DefinitionError::NotPermitted),
        Respondent::Person(_) => Ok(()),
    }
}

/// A definition as it stands: its file, what is known of that, and the version approved last.
struct Standing {
    name: String,
    draft: Option<Draft>,
    record: Record,
    approved: Option<Approved>,
}

impl Standing {
    /// Reads it while the caller keeps changes out. `None` when there is no such definition.
    fn read(
        folder: &Folder,
        transaction: &Transaction<'_>,
        name: &str,
    ) -> Result<Option<Self>, DefinitionError> {
        // A name that cannot name one leads to no file.
        if !format::is_name(name) {
            return Ok(None);
        }
        let draft = folder.read(name);
        let record = records::record(transaction, name)?;
        let approved = records::version(transaction, name, record.last_version)?;
        let some = draft.is_some() || approved.is_some();
        Ok(some.then(|| Self {
            name: name.to_owned(),
            draft,
            record,
            approved,
        }))
    }

    /// Whether the draft is what was approved last.
    fn is_approved(&self) -> bool {
        let hash = self.draft.as_ref().map(Draft::hash);
        let approved = self.approved.as_ref();
        approved.is_some_and(|approved| hash == Some(approved.hash.as_str()))
    }
}

impl Engine {
    fn folder(&self) -> Result<Folder, DefinitionError> {
        let folder = self.templates().drafts.clone();
        folder.ok_or_else(|| DefinitionError::Files("this server has no folder for them".into()))
    }

    /// Saves the definition `content` as the draft of the name it has, for `who`: a new one, or
    /// with the hash of the draft it was made from, a change of that. Saved again unchanged, it
    /// changes nothing. No run starts from it until a person approves it. Returns its name.
    pub async fn save_draft(
        &self,
        content: Value,
        made_from: Option<String>,
        who: Respondent,
    ) -> Result<String, DefinitionError> {
        if matches!(who, Respondent::Person(_)) {
            person(&who)?;
        }
        let definition = format::read(content).map_err(DefinitionError::Invalid)?;
        let folder = self.folder()?;
        self.store()
            .blocking_with(move |store| {
                let name = definition.name.clone();
                let _change = folder.change();
                let there = folder.read(&name);
                match (there.as_ref().map(Draft::hash), &made_from) {
                    (Some(there), _) if there == definition.hash => return Ok(name),
                    (Some(there), Some(from)) if there == from => {}
                    (None, None) => {}
                    (Some(_), None) => return Err(DefinitionError::Taken(name)),
                    (_, Some(_)) => return Err(DefinitionError::Changed(name)),
                }
                let at = store.stamp();
                store.write(|transaction| {
                    let mut record = records::record(transaction, &name)?;
                    record.draft = Some(Saved {
                        hash: definition.hash.clone(),
                        by: author(&who),
                        at: at.clone(),
                    });
                    records::set_record(transaction, &name, &record, &at)?;
                    // Before the record is committed, so an agent's draft is never there as one
                    // that nobody is known to have saved.
                    folder.write(&definition)?;
                    Ok(name)
                })
            })
            .await
    }

    /// Approves the draft of `name` whose content has the `hash`, as `who` read it: runs can start
    /// from it from then on, as its next version. Approving what was approved last changes nothing.
    pub async fn approve_definition(
        &self,
        name: &str,
        hash: &str,
        who: Respondent,
    ) -> Result<(), DefinitionError> {
        person(&who)?;
        let (folder, name, hash) = (self.folder()?, name.to_owned(), hash.to_owned());
        self.store()
            .blocking_with(move |store| {
                let _change = folder.change();
                let at = store.stamp();
                store.write(|transaction| {
                    let standing = Standing::read(&folder, transaction, &name)?;
                    let Some(standing) = standing.filter(|standing| standing.draft.is_some())
                    else {
                        return Err(DefinitionError::NotFound(name.clone()));
                    };
                    let approved = standing.is_approved();
                    let definition = match standing.draft {
                        Some(draft) if draft.hash() != hash => {
                            return Err(DefinitionError::Changed(name.clone()));
                        }
                        Some(Draft::Usable(definition)) => *definition,
                        Some(Draft::Invalid { why, .. }) => {
                            return Err(DefinitionError::Invalid(why));
                        }
                        None => return Err(DefinitionError::NotFound(name.clone())),
                    };
                    if approved {
                        return Ok(());
                    }
                    let mut record = standing.record;
                    record.last_version += 1;
                    let version = Approved {
                        version: record.last_version,
                        hash: definition.hash,
                        definition: definition.content,
                        by: author(&who),
                        at: at.clone(),
                    };
                    records::add_version(transaction, &name, &version)?;
                    Ok(records::set_record(transaction, &name, &record, &at)?)
                })
            })
            .await
    }

    /// Removes the definition with every approval of it, if there is one: nothing starts from it
    /// again, and the runs it started go on.
    pub async fn remove_definition(
        &self,
        name: &str,
        who: Respondent,
    ) -> Result<(), DefinitionError> {
        person(&who)?;
        let (folder, name) = (self.folder()?, name.to_owned());
        if !format::is_name(&name) {
            return Ok(());
        }
        self.store()
            .blocking_with(move |store| {
                let _change = folder.change();
                let at = store.stamp();
                // The approvals first: a file that stays is only a draft.
                store.write(|transaction| records::forget(transaction, &name, &at))?;
                Ok(folder.remove(&name)?)
            })
            .await
    }

    /// Every template a run can start from: tern's own, then the approved definitions.
    pub(super) async fn offered(&self) -> Result<Vec<Template>, StoreError> {
        let defined = self
            .store()
            .blocking(|store| store.snapshot(templates))
            .await?;
        Ok(self.templates().iter().cloned().chain(defined).collect())
    }
}
