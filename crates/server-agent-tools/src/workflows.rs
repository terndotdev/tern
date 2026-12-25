//! The workflow tools, tern's own: the agent of a thread reads what workflows there are, writes
//! definitions as drafts, and starts, follows and acts on runs as their coordinator
//! (`tern_server_scheduled::workflows::coordinators`).
//!
//! - They are a thread's alone: a run tells the thread that started it how it goes, and an outside
//!   client has none. The thread of a workflow's step gets none of them ([`super::workflow_step`]).
//! - An agent saves drafts. No tool approves or removes a definition, or answers a question a run
//!   puts to a person, and the engine refuses an agent all three.
//! - While workflows are off, no tool is listed, and one that a session knows from before says so.

use serde_json::{Map, Value, json};
use tern_protocol::workflow::{WorkflowDefinitionContent, WorkflowPlan, WorkflowRun};
use tern_server_scheduled::workflows::coordinators::{CONTROL_RUN, Coordinator, READ_RUN, Refused};
use tern_server_scheduled::workflows::definitions::{
    self, DEFINED, EXAMPLE, GUIDE, PUBLISHING, SPLIT,
};
use tern_server_scheduled::workflows::engine::EngineError;
use tern_server_scheduled::workflows::questions::{Question, Respondent};
use tern_server_scheduled::workflows::requests::coordinator::{self, Asked, Refusal};
use tern_server_wire::schema::utf16_len;

use super::delegation::{failure, stable_command_id};
use super::scheduled::truncate_utf16;
use super::{AgentTools, Caller, ToolResult, command_id, text};

const LIST: &str = "list_workflows";
const HOW_TO: &str = "workflow_guide";
const READ: &str = "read_workflow_definition";
const SAVE: &str = "save_workflow_draft";
const START: &str = "start_workflow";
const RUNS: &str = "list_workflow_runs";

/// How much of what each step of a run said is shown beside the others, in UTF-16 units. One
/// asked for by its name is shown as far as the server's record of it goes.
const BESIDE_OTHERS: usize = 2_000;

pub(super) fn is_tool(name: &str) -> bool {
    matches!(
        name,
        LIST | HOW_TO | READ | SAVE | START | RUNS | READ_RUN | CONTROL_RUN
    )
}

/// The input as its schema has it: some clients send a nested object as JSON text.
pub(super) fn normalize(mut input: Map<String, Value>) -> Result<Value, String> {
    for field in ["definition", "input"] {
        if let Some(slot) = input.get_mut(field)
            && let Some(encoded) = slot.as_str()
        {
            *slot = serde_json::from_str(encoded)
                .map_err(|error| format!("{field} is not a JSON object: {error}."))?;
        }
    }
    Ok(Value::Object(input))
}

fn refused(refusal: impl Into<Refusal>) -> String {
    let Refusal { code, message } = refusal.into();
    failure(code, message)
}

/// `value` without the fields that say nothing.
fn told(value: Value) -> Value {
    match value {
        Value::Object(fields) => {
            let said = fields.into_iter().filter(|(_, value)| !value.is_null());
            said.map(|(name, value)| (name, told(value))).collect()
        }
        Value::Array(items) => items.into_iter().map(told).collect(),
        other => other,
    }
}

/// The start of `value`, when it is longer than `limit`.
fn short(value: &mut Value, limit: usize) {
    let whole = match &*value {
        Value::Null => return,
        Value::String(whole) => whole.clone(),
        other => other.to_string(),
    };
    if utf16_len(&whole) > limit {
        *value = json!(format!("{}…", truncate_utf16(&whole, limit)));
    }
}

/// Each step of the plan, with what its agent may do and where the run goes from it.
fn steps(plan: &WorkflowPlan) -> Value {
    let steps = plan.steps.iter().map(|step| {
        told(json!({
            "name": step.name,
            "kind": step.kind,
            "modelSelection": step.model_selection,
            "access": step.access,
            "question": step.question,
            "fanOut": step.fan_out,
            "next": step.next,
        }))
    });
    steps.collect()
}

fn publishes(plan: &WorkflowPlan) -> bool {
    let mut access = plan.steps.iter().filter_map(|step| step.access.as_ref());
    access.any(|access| access.publishes)
}

/// What a definition says, whole, and what that comes to.
fn definition(says: &WorkflowDefinitionContent) -> Value {
    json!({
        "content": says.content,
        "inputs": told(json!(says.template.inputs)),
        "steps": steps(&says.plan),
        "publishes": publishes(&says.plan),
    })
}

/// An open question of a run, for the agent to tell the user of it.
fn question(asked: &Question) -> Value {
    let choices = asked.choices.iter().map(|choice| {
        json!({
            "value": choice.value,
            "description": choice.description,
            "requireReason": choice.require_reason,
        })
    });
    let references = asked.references.iter().map(|reference| {
        json!({
            "step": reference.step,
            "threadId": reference.thread.as_ref().map(|thread| &thread.thread_id),
        })
    });
    told(json!({
        "step": asked.step,
        "title": asked.title,
        "text": asked.text,
        "choices": choices.collect::<Vec<_>>(),
        "references": references.collect::<Vec<_>>(),
        "askedAt": asked.asked_at,
    }))
}

impl AgentTools<'_> {
    pub(super) async fn workflow(&self, name: &str, input: &Value) -> ToolResult {
        if !self.workflows.enabled() {
            return Err(refused(EngineError::Off));
        }
        match name {
            LIST => self.list_workflows().await,
            HOW_TO => {
                let examples = [EXAMPLE, SPLIT, PUBLISHING]
                    .map(|example| serde_json::from_str::<Value>(example).unwrap_or_default());
                Ok(json!({ "guide": GUIDE, "examples": examples }))
            }
            READ => self.read_definition(text(input, "name")).await,
            SAVE => self.save_draft(input).await,
            START => self.start_run(input).await,
            RUNS => self.list_runs(input["allThreads"] == true).await,
            READ_RUN => {
                self.read_run(text(input, "runId"), input["step"].as_str())
                    .await
            }
            _ => {
                self.control_run(text(input, "runId"), text(input, "action"))
                    .await
            }
        }
    }

    /// The calling thread and what it may do, once it may change something here.
    async fn coordinator(&self) -> Result<(Value, Coordinator), String> {
        let Caller::Thread(caller) = &self.caller else {
            return Err(failure(
                "capability_denied",
                "Only the agent of a tern thread uses the workflow tools.",
            ));
        };
        let shell = self.caller_shell(true).await.map_err(|message| {
            let code = match message.as_str() {
                "The calling thread was not found." => "thread_not_found",
                "The calling provider no longer owns an active thread run." => "parent_not_active",
                _ => "orchestration_error",
            };
            failure(code, message)
        })?;
        if !shell["linkOrigin"].is_null() {
            return Err(refused(EngineError::from(Refused::Linked)));
        }
        let limit = self.caller.limit(&shell);
        Ok((shell, Coordinator::new(caller.clone(), limit)))
    }

    async fn list_workflows(&self) -> ToolResult {
        let overview = self.workflows.overview().await.map_err(refused)?;
        let known = self.workflows.definitions().await.map_err(refused)?;
        let offered = &overview.workflows;
        let newest = offered.iter().filter(|template| {
            let mut others = offered.iter().filter(|other| other.name == template.name);
            others.all(|other| other.version <= template.version)
        });
        let workflows = newest.map(|template| {
            let mut shown = told(json!(template));
            if let Some(shown) = shown.as_object_mut() {
                // As `start_workflow` names it.
                shown.shift_remove("name");
                shown.shift_insert(0, "workflow".to_owned(), json!(template.name));
            }
            shown
        });
        Ok(json!({
            "workflows": workflows.collect::<Vec<_>>(),
            "definitions": told(json!(known.definitions)),
        }))
    }

    async fn read_definition(&self, name: &str) -> ToolResult {
        let name = name.strip_prefix(DEFINED).unwrap_or(name);
        let read = self.workflows.definition(name).await.map_err(refused)?;
        let mut answer = json!({ "definition": told(json!(read.definition)) });
        for (field, says) in [("draft", &read.draft), ("inUse", &read.approved)] {
            if let Some(says) = says {
                answer[field] = definition(says);
            }
        }
        Ok(answer)
    }

    async fn save_draft(&self, input: &Value) -> ToolResult {
        let content = input["definition"].clone();
        if input["validateOnly"] == true {
            let checked = definitions::validated(content).map_err(refused)?;
            return Ok(json!({
                "valid": true,
                "saved": false,
                "steps": steps(&checked.plan),
                "publishes": publishes(&checked.plan),
            }));
        }
        let (_, by) = self.coordinator().await?;
        let who = Respondent::Agent {
            thread_id: by.thread_id().to_owned(),
        };
        let made_from = input["madeFrom"].as_str().map(str::to_owned);
        let saved = self.workflows.save_draft(content, made_from, who);
        let name = saved.await.map_err(refused)?;
        let read = self.workflows.definition(&name).await.map_err(refused)?;
        let mut answer = told(json!(read.definition));
        let next = if answer["status"] == "approved" {
            "This is what a person approved already, so a run can start from it."
        } else {
            "No run starts from this draft until a person approves it in tern. Tell the user what \
             it does and what its agents may do, and ask them to read and approve it."
        };
        if let Some(draft) = &read.draft {
            answer["steps"] = steps(&draft.plan);
            answer["publishes"] = json!(publishes(&draft.plan));
        }
        answer["next"] = json!(next);
        Ok(answer)
    }

    async fn start_run(&self, input: &Value) -> ToolResult {
        let (shell, by) = self.coordinator().await?;
        // The thread's own, so it names the same run also from a later session of its agent.
        let key = input["clientRequestId"]
            .as_str()
            .map_or_else(command_id, |key| {
                stable_command_id(by.thread_id(), START, key)
            });
        let asked = Asked {
            workflow: text(input, "workflow").trim().to_owned(),
            version: input["version"]
                .as_u64()
                .and_then(|version| version.try_into().ok()),
            input: input["input"].as_object().cloned().unwrap_or_default(),
            title: input["title"].as_str().map(str::to_owned),
            key,
            project: shell["projectId"].as_str().map(str::to_owned),
        };
        let started = coordinator::start(self.workflows, self.threads, asked, by).await;
        let (run, started) = started.map_err(refused)?;
        Ok(json!({
            "runId": run.summary.id,
            "workflow": run.summary.workflow,
            "version": run.summary.version,
            "title": run.summary.title,
            "status": run.summary.status.as_str(),
            "started": started,
            "next": "tern tells this thread by itself when the run ends, needs a person's decision \
                     or is paused by a failure. Do not poll it: go on with other work, or end your \
                     turn.",
        }))
    }

    /// The run as clients read it, with whether the calling thread may act on it.
    fn run(&self, run: &WorkflowRun) -> Value {
        let mut shown = told(json!(run));
        let coordinator = run.coordinator.as_ref();
        let own = coordinator.map(|thread| thread.thread_id.as_str()) == self.caller.thread_id();
        shown["startedByThisThread"] = json!(own);
        shown
    }

    async fn list_runs(&self, every: bool) -> ToolResult {
        let overview = self.workflows.overview().await.map_err(refused)?;
        let runs = overview.runs.iter().map(|run| self.run(run));
        let runs = runs.filter(|run| every || run["startedByThisThread"] == true);
        let mut answer = json!({ "runs": runs.collect::<Vec<_>>() });
        if overview.history.is_some() {
            answer["older"] = json!(
                "Runs that ended before these are on the Workflows page. Read one by its runId."
            );
        }
        Ok(answer)
    }

    async fn read_run(&self, run_id: &str, step: Option<&str>) -> ToolResult {
        let detail = self.workflows.detail(run_id).await.map_err(refused)?;
        let open = self.workflows.questions().await.map_err(refused)?;
        let known: Vec<&str> = detail.steps.iter().map(|step| step.name.as_str()).collect();
        if let Some(step) = step.filter(|step| !known.contains(step)) {
            return Err(failure(
                "not_found",
                format!(
                    "Workflow run {run_id} has not come to a step named {step:?}. The steps it has \
                     come to are: {}.",
                    known.join(", ")
                ),
            ));
        }
        let mut reached = Vec::new();
        for record in &detail.steps {
            if step.is_some_and(|step| step != record.name) {
                continue;
            }
            let mut shown = told(json!(record));
            if let Some(thread) = &record.thread {
                shown["thread"]["link"] = json!(self.link(thread.thread_id.as_str(), &record.name));
            }
            for field in ["result", "said"].into_iter().filter(|_| step.is_none()) {
                if let Some(value) = shown.get_mut(field) {
                    short(value, BESIDE_OTHERS);
                }
            }
            reached.push(shown);
        }
        if step.is_some() {
            return Ok(json!({ "runId": run_id, "steps": reached }));
        }
        let mut answer = json!({ "run": self.run(&detail.run), "steps": reached });
        let ahead = detail.plan.iter().flat_map(|plan| &plan.steps);
        let ahead: Vec<&str> = ahead
            .map(|step| step.name.as_str())
            .filter(|name| !known.contains(name))
            .collect();
        if detail.run.ended_at.is_none() && !ahead.is_empty() {
            answer["mayFollow"] = json!(ahead);
        }
        let asked = open.iter().filter(|asked| asked.run_id == run_id);
        answer["questions"] = asked.map(question).collect();
        answer["worktrees"] = told(json!(detail.worktrees));
        if let Some(result) = detail.result {
            answer["result"] = result;
        }
        Ok(answer)
    }

    async fn control_run(&self, run_id: &str, action: &str) -> ToolResult {
        let (_, by) = self.coordinator().await?;
        let changed = match action {
            "pause" => coordinator::pause(self.workflows, run_id, by).await,
            "resume" => coordinator::resume(self.workflows, run_id, by).await,
            _ => coordinator::cancel(self.workflows, run_id, by)
                .await
                .map(|()| true),
        };
        let changed = changed.map_err(refused)?;
        let now = self.workflows.detail(run_id).await.map_err(refused)?;
        Ok(json!({ "action": action, "changed": changed, "run": self.run(&now.run) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_workflow_tool_is_in_the_catalog_and_none_approves_or_answers() {
        let own: Vec<Value> =
            serde_json::from_str(include_str!("../fixtures/workflow-tools.json")).unwrap();
        let names: Vec<&str> = own.iter().map(|tool| text(tool, "name")).collect();
        assert_eq!(
            names,
            [LIST, HOW_TO, READ, SAVE, START, RUNS, READ_RUN, CONTROL_RUN]
        );
        assert!(names.iter().all(|name| is_tool(name)));
        let actions = &own[7]["inputSchema"]["properties"]["action"]["enum"];
        assert_eq!(*actions, json!(["pause", "resume", "cancel"]));
    }

    #[test]
    fn a_long_result_is_cut_and_a_short_one_is_as_it_was() {
        let mut long = json!({ "answer": "a".repeat(50) });
        short(&mut long, 20);
        assert_eq!(long, json!("{\"answer\":\"aaaaaaaaa…"));
        let mut fits = json!({ "answer": "yes" });
        short(&mut fits, 20);
        assert_eq!(fits, json!({ "answer": "yes" }));
    }
}
