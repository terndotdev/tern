//! A server's library of workflows: tern's own as its server lists them, and
//! definitions at every point of their way to an approval. `library.json` is
//! what `tern-server` said of its templates and of the definition in
//! `docs/workflow-definitions.md`.
#![expect(
    clippy::expect_used,
    reason = "the recorded JSON is fixed, and every test that uses it says when it stops to parse"
)]

use jiff::{Timestamp, ToSpan as _};
use serde_json::{Value, json};
use tern_core::server_events::{ConnectionStatus, WorkflowEvent};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowApproval, WorkflowDefinition, WorkflowDefinitionContent, WorkflowDefinitionDetail,
    WorkflowDefinitionMark, WorkflowDefinitionStatus, WorkflowDefinitionsSnapshot,
    WorkflowErrorReason, WorkflowRequestError, WorkflowTemplate,
};

use super::{PROJECT, shaped_runs, shaped_workflows, workflow_schedules};
use crate::workflows::launch::{Startable, Unready};
use crate::workflows::server::Answer;
use crate::workflows::state::library::{Ask, Browsing, Reading, Said, Sample};
use crate::workflows::state::{CommandId, Workflows};
use crate::workflows::{Command, Done, Failure};

/// One field of what was recorded.
fn recorded(path: &str) -> Value {
    let recorded: Value = serde_json::from_str(include_str!("library.json")).expect("JSON");
    recorded.pointer(path).cloned().unwrap_or_default()
}

/// tern's own workflows.
pub fn workflow_templates() -> Vec<WorkflowTemplate> {
    serde_json::from_value(recorded("/templates")).expect("templates")
}

/// The definitions of a server at `now`, at revision 10, by name:
///
/// - `fix-and-review` is a draft an agent saved, which no one approved.
/// - `nightly-check` was approved, and its file was edited by hand since.
/// - `old-report` was approved, and its file is gone.
/// - `release-notes` is approved as its file has it.
/// - `triage` has a file no run can follow.
pub fn workflow_definitions(now: Timestamp) -> WorkflowDefinitionsSnapshot {
    let mark = |days: i64, thread: Option<&str>| WorkflowDefinitionMark {
        by: thread.is_none().then(|| "tern on Studio".into()),
        thread_id: thread.map(|thread| ThreadId(thread.into())),
        at: (now - (days * 24).hours()).to_string(),
    };
    let definition = |name: &str, title: &str, status| WorkflowDefinition {
        name: name.into(),
        workflow: format!("custom/{name}"),
        title: Some(title.into()),
        status,
        problem: None,
        hash: Some(hash(name, "draft")),
        saved: None,
        approved: None,
    };
    let approval = |name: &str, version, side: &str| {
        Some(WorkflowApproval {
            version,
            hash: hash(name, side),
            mark: mark(6, None),
        })
    };
    use WorkflowDefinitionStatus::{Approved, Draft, Invalid, Missing};
    WorkflowDefinitionsSnapshot {
        revision: 10,
        definitions: vec![
            WorkflowDefinition {
                saved: Some(mark(1, Some("thread-1"))),
                ..definition("fix-and-review", "Fix and review", Draft)
            },
            WorkflowDefinition {
                approved: approval("nightly-check", 2, "approved"),
                ..definition("nightly-check", "Nightly check", Draft)
            },
            WorkflowDefinition {
                hash: None,
                approved: approval("old-report", 1, "approved"),
                ..definition("old-report", "Old report", Missing)
            },
            WorkflowDefinition {
                saved: Some(mark(7, None)),
                approved: approval("release-notes", 3, "draft"),
                ..definition("release-notes", "Release notes", Approved)
            },
            WorkflowDefinition {
                title: None,
                problem: Some(
                    "The step \"sort\" leads to \"file\", which is no step of the definition."
                        .into(),
                ),
                ..definition("triage", "", Invalid)
            },
        ],
    }
}

fn hash(name: &str, side: &str) -> String {
    let named = format!("{name}{side}");
    let digits = named.bytes().cycle().map(|byte| format!("{:x}", byte % 16));
    format!("sha256:{}", digits.take(64).collect::<String>())
}

/// One of [`workflow_definitions`] with what a person reads of it. The changed
/// one has an agent with full access, which it did not have when it was
/// approved.
pub fn workflow_definition(name: &str, now: Timestamp) -> Option<WorkflowDefinitionDetail> {
    let snapshot = workflow_definitions(now);
    let mut definitions = snapshot.definitions.into_iter();
    let definition = definitions.find(|definition| definition.name == name)?;
    let content = |version: u32, hash: &str| {
        let content = serde_json::from_value(recorded("/definition"));
        let mut content: WorkflowDefinitionContent = content.expect("a definition's content");
        for (key, text) in [("name", Some(name)), ("title", definition.title.as_deref())] {
            content.content.insert(key.into(), json!(text));
        }
        content.template.name = definition.workflow.clone();
        content.template.title = definition.title.clone();
        content.template.version = version;
        content.template.definition_hash = Some(hash.into());
        content
    };
    let last = definition.approved.as_ref();
    let last_version = last.map_or(0, |last| last.version);
    let same = definition.status == WorkflowDefinitionStatus::Approved;
    let usable = definition.status != WorkflowDefinitionStatus::Invalid;
    let mut draft = definition
        .hash
        .as_deref()
        .filter(|_| usable)
        .map(|hash| content(last_version + u32::from(!same), hash));
    let approved = last
        .filter(|_| !same)
        .map(|last| content(last.version, &last.hash));
    if let (Some(draft), Some(_)) = (&mut draft, &approved) {
        for step in &mut draft.plan.steps {
            if let Some(access) = &mut step.access
                && step.name == "fix"
            {
                access.runtime_mode = Some("full-access".into());
                access.publishes = true;
            }
        }
    }
    Some(WorkflowDefinitionDetail {
        revision: snapshot.revision,
        definition,
        draft,
        approved,
    })
}

/// [`shaped_workflows`] on a server that keeps [`workflow_definitions`], with
/// [`workflow_schedules`].
pub fn workflow_library(now: Timestamp) -> Workflows {
    let definitions = workflow_definitions(now);
    let mut runs = shaped_runs(now);
    for definition in &definitions.definitions {
        let detail = workflow_definition(&definition.name, now);
        let detail = detail.filter(|_| definition.approved.is_some());
        let content = detail.and_then(|detail| detail.approved.or(detail.draft));
        runs.workflows
            .extend(content.map(|content| content.template));
    }
    let mut workflows = shaped_workflows(now);
    keep_definitions(&mut workflows, true);
    workflows.receive(WorkflowEvent::Runs(Box::new(runs)));
    workflows.receive(WorkflowEvent::Definitions(Box::new(definitions)));
    let schedules = Box::new(workflow_schedules(now));
    workflows.receive(WorkflowEvent::Triggers(schedules));
    workflows
}

/// Connects to a server that keeps definitions, and can pin, rename and delete
/// runs, or to an older one.
pub fn keep_definitions(workflows: &mut Workflows, keeps: bool) {
    let config = json!({
        "providers": [],
        "environment": {
            "environmentId": "home",
            "capabilities": {
                "workflows": true,
                "workflowDefinitions": keeps,
                "workflowRunEditing": keeps,
            },
        },
    });
    workflows.status(&ConnectionStatus::Connected);
    workflows.config(&serde_json::from_value(config).expect("a server's config"));
}

/// What the plans in `library.json` were asked with.
fn sample() -> Sample {
    Sample {
        project: ProjectId(PROJECT.into()),
        models: vec![ModelSelection(
            json!({"instanceId": "codex", "model": "gpt-5.4"}),
        )],
    }
}

/// Takes in what the user does in the library, and answers for the workflow
/// that opens as the server of [`workflow_library`] would.
pub fn browse_workflows(workflows: &mut Workflows, browsing: Browsing, now: Timestamp) {
    workflows.browse(browsing);
    if let Some((id, ask)) = workflows.begin_read(Some(&sample())) {
        let result = say(&ask, now);
        workflows.take_read(Reading { id, result });
    }
}

/// What `workflow` takes, as the server of [`workflow_library`] says it.
pub fn startable(
    workflows: &Workflows,
    workflow: &str,
    now: Timestamp,
) -> Result<Startable, Unready> {
    let ask = workflows.ask(workflow, Some(&sample()));
    let ask = ask.ok_or(Unready::Gone)??;
    let said = say(&ask, now)?;
    Startable::of(ask, said).ok_or(Unready::Gone)
}

fn say(ask: &Ask, now: Timestamp) -> Result<Said, Failure> {
    let gone = || {
        Failure::Refused(WorkflowRequestError {
            reason: WorkflowErrorReason::NotFound,
            message: "The server has no such definition.".into(),
            decision: None,
        })
    };
    match ask {
        Ask::Definition(asked) => workflow_definition(&asked.name, now)
            .map(|detail| Said::Definition(Box::new(detail)))
            .ok_or_else(gone),
        Ask::Plan(template, _) => {
            let plan = recorded(&format!("/plans/{}", template.name));
            Ok(Said::Plan(serde_json::from_value(plan).expect("a plan")))
        }
    }
}

/// Carries out a command on a definition as the server would: answers it, then
/// sends the definitions as they are after it.
pub fn take_definition_command(workflows: &mut Workflows, id: CommandId, now: Timestamp) {
    let sent = workflows.commands().iter().find(|sent| sent.id() == id);
    let Some(command) = sent.map(|sent| sent.command().clone()) else {
        return;
    };
    let library = workflows.library();
    let held = library.map_or(&[][..], |library| library.definitions());
    let mut definitions = workflow_definitions(now);
    definitions.revision += 1;
    definitions.definitions = held.to_vec();
    let done = match &command {
        Command::Approve(input) => {
            let open = library.and_then(|library| library.open());
            let Some(mut detail) = open.and_then(|open| open.detail()).cloned() else {
                return;
            };
            let last = detail.definition.approved.as_ref();
            detail.revision = definitions.revision;
            detail.approved = None;
            detail.definition.status = WorkflowDefinitionStatus::Approved;
            detail.definition.approved = Some(WorkflowApproval {
                version: last.map_or(1, |last| last.version + 1),
                hash: input.hash.clone(),
                mark: WorkflowDefinitionMark {
                    by: Some("tern on Studio".into()),
                    thread_id: None,
                    at: now.to_string(),
                },
            });
            let mut listed = definitions.definitions.iter_mut();
            if let Some(listed) = listed.find(|listed| listed.name == input.name) {
                *listed = detail.definition.clone();
            }
            Done::Approved(Box::new(detail))
        }
        Command::RemoveDefinition(input) => {
            let kept = &mut definitions.definitions;
            kept.retain(|definition| definition.name != input.name);
            Done::Removed
        }
        _ => return,
    };
    workflows.finish(Answer {
        command: id,
        result: Ok(done),
    });
    workflows.receive(WorkflowEvent::Definitions(Box::new(definitions)));
}
