//! What a thread of a graph is at and what it asks, from its shell and its open requests.

use serde::de::DeserializeOwned;
use serde_json::Value;
use tern_protocol::coordination::{
    CoordinationAsk, CoordinationAskKind, CoordinationIssue, CoordinationStatus,
    CoordinationThread, CoordinationWait,
};
use tern_protocol::ids::{ProjectId, RuntimeRequestId, ThreadId};
use tern_protocol::pull_request::ThreadPullRequestLink;
use tern_protocol::shell::ModelSelection;

use super::forest::Member;

/// How much of what an agent asks a graph carries, in characters. The thread has all of it.
const ASK_TEXT: usize = 600;

/// The thread `shell` is of, with what it `asks`. `None` for a shell without the fields every one
/// has.
pub(super) fn member(shell: &Value, asks: Vec<CoordinationAsk>) -> Option<Member> {
    let text = |key: &str| shell[key].as_str().map(str::to_owned);
    let (status, waits_on) = status(shell);
    let failed = status == CoordinationStatus::Failed;
    let under_way = matches!(
        status,
        CoordinationStatus::Running | CoordinationStatus::Waiting | CoordinationStatus::Blocked
    );
    let links: Vec<ThreadPullRequestLink> = readable(&shell["pullRequests"]);
    let thread = CoordinationThread {
        thread_id: ThreadId(text("id")?),
        project_id: ProjectId(text("projectId")?),
        title: text("title")?,
        started_by: None,
        origin: None,
        status,
        waits_on,
        asks,
        model_selection: ModelSelection(shell["modelSelection"].clone()),
        branch: text("branch"),
        worktree_path: text("worktreePath"),
        // One the user hid stays linked under this name.
        pull_requests: links
            .into_iter()
            .filter(|link| link.source != "stack-dismissed")
            .collect(),
        issues: readable::<CoordinationIssue>(&shell["issues"]),
        error: text("lastError").filter(|_| failed),
        created_at: text("createdAt")?,
        started_at: text("activityRunStartedAt")
            .or_else(|| text("latestRunStartedAt"))
            .or_else(|| text("latestRunRequestedAt")),
        ended_at: text("latestRunCompletedAt").filter(|_| !under_way),
    };
    Some(Member {
        thread,
        settled: shell["settledOverride"] == "settled",
        workflow_step: shell["lineage"]["workflowStep"] == true,
    })
}

/// The entries of `list` that can be read, so one from a newer server hides no other.
fn readable<T: DeserializeOwned>(list: &Value) -> Vec<T> {
    let entries = list.as_array().into_iter().flatten();
    entries
        .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
        .collect()
}

/// What the thread is at, as its shell says, and what it waits on where that is no person.
fn status(shell: &Value) -> (CoordinationStatus, Option<CoordinationWait>) {
    use CoordinationStatus as Status;
    let waits = |on| (Status::Waiting, Some(on));
    if !shell["pendingRuntimeRequest"].is_null() {
        return (Status::Blocked, None);
    }
    match shell["activityRunStatus"].as_str() {
        Some(_) if shell["blockedOnThreadWait"] == true => return waits(CoordinationWait::Threads),
        Some("waiting") => {
            return waits(left_at_work(shell).unwrap_or(CoordinationWait::Background));
        }
        Some(_) => return (Status::Running, None),
        None => {}
    }
    match shell["status"].as_str().unwrap_or_default() {
        "queued" => waits(CoordinationWait::Queue),
        "failed" if resumes_by_itself(shell) => waits(CoordinationWait::UsageLimit),
        "failed" => (Status::Failed, None),
        ended => match (left_at_work(shell), ended) {
            (Some(on), _) => waits(on),
            (None, "idle") => (Status::Idle, None),
            (None, "completed") => (Status::Completed, None),
            // Interrupted, cancelled or taken back.
            (None, _) => (Status::Stopped, None),
        },
    }
}

/// Whether the usage limit that failed the latest run ends with the server resuming it.
fn resumes_by_itself(shell: &Value) -> bool {
    let recovery = &shell["limitRecovery"];
    recovery["autoResume"] == true && recovery["runId"] == shell["latestRunId"]
}

/// What the thread left at work that wakes it: agents before a pull request, and either before a
/// command. A task that ends without telling the thread is none.
fn left_at_work(shell: &Value) -> Option<CoordinationWait> {
    let tasks = shell["pendingBackgroundTasks"].as_array()?;
    let mut waits = None;
    for task in tasks {
        let watch = || {
            let id = task["taskId"].as_str().unwrap_or_default();
            id.starts_with("pull-request-watch:")
        };
        match task["kind"].as_str() {
            Some("subagent") => return Some(CoordinationWait::Threads),
            _ if task["awaited"] != true => {}
            _ if watch() => waits = Some(CoordinationWait::PullRequest),
            _ => waits = waits.or(Some(CoordinationWait::Background)),
        }
    }
    waits
}

/// `text`, cut where it is longer than a graph carries. `None` when it says nothing.
fn cut(text: &str) -> Option<String> {
    let text = text.trim();
    match text.char_indices().nth(ASK_TEXT) {
        Some((end, _)) => Some(format!("{}…", text[..end].trim_end())),
        None => (!text.is_empty()).then(|| text.to_owned()),
    }
}

/// An open request, stored as `request`, with the `item` of the conversation that says what it
/// asks, if that is there yet.
pub(super) fn request(request: &str, item: Option<&str>) -> Option<CoordinationAsk> {
    let request: Value = serde_json::from_str(request).ok()?;
    let item: Value = item
        .and_then(|item| serde_json::from_str(item).ok())
        .unwrap_or_default();
    let labels = |options: &Value| -> Vec<String> {
        let options = options.as_array().into_iter().flatten();
        options
            .filter_map(|option| cut(option["label"].as_str()?))
            .collect()
    };
    let question = request["kind"] == "user_input";
    let (kind, text, choices) = if question {
        let questions = item["questions"].as_array().map_or(&[][..], Vec::as_slice);
        let asked: Vec<&str> = questions
            .iter()
            .filter_map(|question| question["question"].as_str())
            .collect();
        // The choices of several questions would read as those of one.
        let choices = match questions {
            [only] => labels(&only["options"]),
            _ => Vec::new(),
        };
        (
            CoordinationAskKind::Question,
            cut(&asked.join("\n")),
            choices,
        )
    } else {
        let said = |key: &str| item[key].as_str().and_then(cut);
        let text = said("prompt")
            .or_else(|| said("reason"))
            .or_else(|| said("toolName"));
        (
            CoordinationAskKind::Approval,
            text,
            labels(&item["options"]),
        )
    };
    Some(CoordinationAsk {
        id: RuntimeRequestId(request["id"].as_str()?.to_owned()),
        kind,
        text,
        choices,
        asked_at: request["createdAt"].as_str()?.to_owned(),
    })
}

/// What the shell's `summary` of a card asks, with the `item` that is the card: a secret by its
/// label, or a server to link by its address.
pub(super) fn card(summary: &Value, item: Option<&str>) -> Option<CoordinationAsk> {
    let item: Value = serde_json::from_str(item?).ok()?;
    let (kind, text) = match item["type"].as_str()? {
        "secret_request" => (CoordinationAskKind::Secret, &item["label"]),
        _ => (CoordinationAskKind::Approval, &item["url"]),
    };
    Some(CoordinationAsk {
        id: RuntimeRequestId(summary["id"].as_str()?.to_owned()),
        kind,
        text: text.as_str().and_then(cut),
        choices: Vec::new(),
        asked_at: summary["createdAt"].as_str()?.to_owned(),
    })
}

#[cfg(test)]
mod tests;
