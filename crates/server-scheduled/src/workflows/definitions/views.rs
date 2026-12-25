//! Templates and definitions as clients read them (`tern_protocol::workflow`). The session of a
//! person who saved or approved one stays out, as it does for a question.

use std::collections::HashMap;

use rusqlite::Transaction;
use serde_json::Value;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowApproval, WorkflowDefinition, WorkflowDefinitionContent, WorkflowDefinitionDetail,
    WorkflowDefinitionMark, WorkflowDefinitionStatus, WorkflowDefinitionsSnapshot,
    WorkflowInputKind, WorkflowStartKind, WorkflowTemplate, WorkflowTemplateInput,
};

use super::files::Draft;
use super::format::{self, Definition, defaults};
use super::records::{self, Approved, Record};
use super::{DefinitionError, Standing, compiled, workflow_of};
use crate::workflows::agents::{Agents, Assigned};
use crate::workflows::engine::{Engine, Parameter, ParameterKind, Start, Template};
use crate::workflows::store::{StoreError, revision};
use crate::workflows::views::{by_name, view_plan};

impl Engine {
    /// Every definition, by name.
    pub async fn definitions(&self) -> Result<WorkflowDefinitionsSnapshot, DefinitionError> {
        let folder = self.folder()?;
        self.store()
            .blocking_with(move |store| {
                let _change = folder.change();
                store.snapshot(|transaction| {
                    let approved = records::versions(transaction)?.into_iter();
                    let mut names: Vec<String> = approved.map(|(name, _)| name).collect();
                    names.extend(folder.names()?);
                    names.sort_unstable();
                    names.dedup();
                    let mut definitions = Vec::new();
                    for name in names {
                        definitions.extend(match Standing::read(&folder, transaction, &name) {
                            Ok(standing) => standing.as_ref().map(listed),
                            // As after a newer tern: it is shown, and keeps no other back.
                            Err(DefinitionError::Store(StoreError::Unreadable(why))) => {
                                Some(unreadable(name, why))
                            }
                            Err(error) => return Err(error),
                        });
                    }
                    Ok(WorkflowDefinitionsSnapshot {
                        revision: revision(transaction)?,
                        definitions,
                    })
                })
            })
            .await
    }

    /// The definition `name`, with all a person needs to approve it.
    pub async fn definition(
        &self,
        name: &str,
    ) -> Result<WorkflowDefinitionDetail, DefinitionError> {
        let (folder, name) = (self.folder()?, name.to_owned());
        self.store()
            .blocking_with(move |store| {
                let _change = folder.change();
                store.snapshot(|transaction| detail(&folder, transaction, &name))
            })
            .await
    }
}

fn detail(
    folder: &super::Folder,
    transaction: &Transaction<'_>,
    name: &str,
) -> Result<WorkflowDefinitionDetail, DefinitionError> {
    let standing = Standing::read(folder, transaction, name)?
        .ok_or_else(|| DefinitionError::NotFound(name.to_owned()))?;
    let definition = listed(&standing);
    let same = standing.is_approved();
    let last = standing.record.last_version;
    let draft = match standing.draft {
        Some(Draft::Usable(draft)) => {
            Some(content(name, if same { last } else { last + 1 }, *draft))
        }
        _ => None,
    };
    // One that cannot be used any more is nothing to compare with, and a person can still approve
    // the draft in its place.
    let approved = standing.approved.filter(|_| !same);
    let approved = approved.and_then(|approved| {
        let as_approved = format::hash(&approved.definition) == approved.hash;
        let read = format::read(approved.definition).ok();
        let read = read.filter(|_| as_approved)?;
        Some(content(name, approved.version, read))
    });
    Ok(WorkflowDefinitionDetail {
        revision: revision(transaction)?,
        definition,
        draft,
        approved,
    })
}

fn listed(standing: &Standing) -> WorkflowDefinition {
    let Standing {
        name,
        draft,
        record,
        approved,
    } = standing;
    let (status, problem) = match draft {
        None => (WorkflowDefinitionStatus::Missing, None),
        Some(Draft::Invalid { why, .. }) => (WorkflowDefinitionStatus::Invalid, Some(why.clone())),
        Some(_) if standing.is_approved() => (WorkflowDefinitionStatus::Approved, None),
        Some(_) => (WorkflowDefinitionStatus::Draft, None),
    };
    let title = match (draft, approved) {
        (Some(Draft::Usable(draft)), _) => draft.title.clone(),
        (_, Some(approved)) => approved.definition["title"].as_str().map(str::to_owned),
        _ => None,
    };
    WorkflowDefinition {
        name: name.clone(),
        workflow: workflow_of(name),
        title,
        status,
        problem,
        hash: draft.as_ref().map(|draft| draft.hash().to_owned()),
        saved: saved(draft.as_ref(), record),
        approved: approved.as_ref().map(approval),
    }
}

/// A definition that this tern cannot read what it keeps of.
fn unreadable(name: String, why: String) -> WorkflowDefinition {
    WorkflowDefinition {
        workflow: workflow_of(&name),
        name,
        title: None,
        status: WorkflowDefinitionStatus::Invalid,
        problem: Some(format!("tern cannot read what it keeps of it: {why}.")),
        hash: None,
        saved: None,
        approved: None,
    }
}

/// Who saved what the file holds, unless it was edited by hand since.
fn saved(draft: Option<&Draft>, record: &Record) -> Option<WorkflowDefinitionMark> {
    let saved = record.draft.as_ref()?;
    let same = draft.is_some_and(|draft| draft.hash() == saved.hash);
    same.then(|| mark(&saved.by, &saved.at))
}

fn approval(approved: &Approved) -> WorkflowApproval {
    WorkflowApproval {
        version: approved.version,
        hash: approved.hash.clone(),
        mark: mark(&approved.by, &approved.at),
    }
}

fn mark(by: &Value, at: &str) -> WorkflowDefinitionMark {
    let text = |key: &str| by[key].as_str().map(str::to_owned);
    WorkflowDefinitionMark {
        by: text("label"),
        thread_id: text("threadId").map(ThreadId),
        at: at.to_owned(),
    }
}

/// What the `definition` says and comes to, without saving it. `Err` says what is wrong with it.
pub fn validated(definition: Value) -> Result<WorkflowDefinitionContent, DefinitionError> {
    let definition = format::read(definition).map_err(DefinitionError::Invalid)?;
    let name = definition.name.clone();
    Ok(content(&name, 1, definition))
}

/// What the definition says, with the plan of a run whose start leaves out all it may.
fn content(name: &str, version: u32, definition: Definition) -> WorkflowDefinitionContent {
    let agents = Agents {
        plan: &definition.plan,
        input: &defaults(&definition.parameters),
        outputs: &HashMap::new(),
        assigned: &Assigned::default(),
    };
    let plan = view_plan(agents, None);
    let content = by_name(definition.content.clone());
    WorkflowDefinitionContent {
        content,
        plan,
        template: template(compiled(&workflow_of(name), version, definition)),
    }
}

/// The template as a client can start it.
pub fn template(template: Template) -> WorkflowTemplate {
    let defined = template.defined;
    let starts = defined.as_ref().map(|defined| defined.starts.clone());
    let starts = starts.unwrap_or_else(|| vec![Start::Manual, Start::Schedule]);
    let starts = starts.into_iter().map(|start| match start {
        Start::Manual => WorkflowStartKind::Manual,
        Start::Schedule => WorkflowStartKind::Schedule,
        Start::Github => WorkflowStartKind::Github,
    });
    let of = |field: fn(super::Defined) -> Option<String>| defined.clone().and_then(field);
    WorkflowTemplate {
        name: template.workflow,
        version: template.version,
        title: of(|defined| defined.title),
        description: of(|defined| defined.description),
        definition_hash: of(|defined| Some(defined.hash)),
        github_input: of(|defined| defined.github),
        inputs: template.parameters.into_iter().map(input).collect(),
        starts: starts.collect(),
        schedule: defined
            .and_then(|defined| defined.schedule)
            .and_then(|schedule| serde_json::from_value(schedule).ok()),
    }
}

fn input(parameter: Parameter) -> WorkflowTemplateInput {
    let (kind, max_length) = match parameter.kind {
        ParameterKind::Project => (WorkflowInputKind::Project, None),
        ParameterKind::Model => (WorkflowInputKind::Model, None),
        ParameterKind::ProjectModel => (WorkflowInputKind::ProjectModel, None),
        ParameterKind::Text { limit } => (WorkflowInputKind::Text, u32::try_from(limit).ok()),
    };
    WorkflowTemplateInput {
        name: parameter.name.into_owned(),
        kind,
        required: parameter.required,
        max_length,
        default_model: parameter.default.map(ModelSelection),
        description: parameter.description,
    }
}
