use serde_json::json;

use super::*;

/// A thread whose latest run completed, with `fields` in place of its own.
fn shell(fields: Value) -> Value {
    let mut shell = json!({
        "id": "t", "projectId": "p", "title": "Thread", "modelSelection": {"model": "m"},
        "branch": null, "worktreePath": null, "pullRequests": [], "lineage": {},
        "latestRunId": "r", "latestRunRequestedAt": "2026-12-25T00:01:00.000Z",
        "latestRunStartedAt": "2026-12-25T00:02:00.000Z",
        "latestRunCompletedAt": "2026-12-25T00:03:00.000Z",
        "activityRunStatus": null, "activityRunStartedAt": null, "blockedOnThreadWait": false,
        "status": "completed", "lastError": null, "limitRecovery": null,
        "pendingRuntimeRequest": null, "pendingBackgroundTasks": [], "settledOverride": null,
        "createdAt": "2026-12-25T00:00:00.000Z",
    });
    for (key, value) in fields.as_object().into_iter().flatten() {
        shell[key] = value.clone();
    }
    shell
}

fn at(fields: Value) -> (CoordinationStatus, Option<CoordinationWait>) {
    let thread = member(&shell(fields), Vec::new()).unwrap().thread;
    (thread.status, thread.waits_on)
}

#[test]
fn a_thread_is_at_what_its_shell_says() {
    use CoordinationStatus::*;
    let watch = |awaited| {
        json!({"pendingBackgroundTasks": [{
            "taskId": "pull-request-watch:github.com/o/r#1", "kind": "monitor", "awaited": awaited,
        }]})
    };
    for (fields, expected) in [
        (json!({}), (Completed, None)),
        (json!({"status": "idle"}), (Idle, None)),
        (json!({"status": "interrupted"}), (Stopped, None)),
        (json!({"status": "failed"}), (Failed, None)),
        (
            json!({"status": "queued"}),
            (Waiting, Some(CoordinationWait::Queue)),
        ),
        (
            json!({"status": "running", "activityRunStatus": "starting"}),
            (Running, None),
        ),
        (
            json!({"activityRunStatus": "running", "blockedOnThreadWait": true}),
            (Waiting, Some(CoordinationWait::Threads)),
        ),
        (
            json!({"activityRunStatus": "waiting"}),
            (Waiting, Some(CoordinationWait::Background)),
        ),
        // An answer moves it on, whatever else it is at.
        (
            json!({"activityRunStatus": "running", "pendingRuntimeRequest": {"id": "q"}}),
            (Blocked, None),
        ),
        // Between runs it waits on what will wake it, and on nothing that will not.
        (watch(true), (Waiting, Some(CoordinationWait::PullRequest))),
        (watch(false), (Completed, None)),
        (
            json!({"pendingBackgroundTasks": [
                {"taskId": "a", "kind": "command", "awaited": true},
                {"taskId": "b", "kind": "subagent"},
            ]}),
            (Waiting, Some(CoordinationWait::Threads)),
        ),
        // The server resumes the run the limit stopped, and no other.
        (
            json!({"status": "failed", "limitRecovery": {"runId": "r", "autoResume": true}}),
            (Waiting, Some(CoordinationWait::UsageLimit)),
        ),
        (
            json!({"status": "failed", "limitRecovery": {"runId": "old", "autoResume": true}}),
            (Failed, None),
        ),
    ] {
        assert_eq!(at(fields.clone()), expected, "{fields}");
    }
}

#[test]
fn a_thread_says_when_it_ended_and_why_only_once_it_has() {
    let ended = member(
        &shell(json!({"status": "failed", "lastError": "No room"})),
        Vec::new(),
    );
    let ended = ended.unwrap().thread;
    assert_eq!(ended.error.as_deref(), Some("No room"));
    assert_eq!(
        ended.started_at.as_deref(),
        Some("2026-12-25T00:02:00.000Z")
    );
    assert_eq!(ended.ended_at.as_deref(), Some("2026-12-25T00:03:00.000Z"));
    let working = shell(json!({
        "activityRunStatus": "running", "lastError": "An earlier one",
        "activityRunStartedAt": "2026-12-25T00:04:00.000Z",
    }));
    let working = member(&working, Vec::new()).unwrap().thread;
    assert_eq!((working.error, working.ended_at), (None, None));
    assert_eq!(
        working.started_at.as_deref(),
        Some("2026-12-25T00:04:00.000Z")
    );
}

#[test]
fn links_come_without_the_hidden_ones_and_those_that_cannot_be_read() {
    let link = |number: u64, source: &str| {
        json!({
            "host": "github.com", "repository": "o/r", "number": number, "url": "u",
            "source": source, "linkedAt": "", "snapshot": null,
        })
    };
    let issue = json!({"projectId": "p", "displayKey": "#7", "title": "Bug", "url": "i"});
    let shell = shell(json!({
        "pullRequests": [link(1, "agent"), link(2, "stack-dismissed"), {"number": 3}],
        "issues": [issue],
    }));
    let thread = member(&shell, Vec::new()).unwrap().thread;
    let numbers: Vec<u64> = thread
        .pull_requests
        .iter()
        .map(|link| link.number)
        .collect();
    assert_eq!(numbers, [1]);
    assert_eq!(thread.issues[0].display_key, "#7");
}

#[test]
fn an_ask_says_what_it_is_about_and_offers_the_choices_of_its_one_question() {
    let stored = |kind: &str| json!({"id": "q", "kind": kind, "createdAt": "then"}).to_string();
    let question = |text: &str| json!({"question": text, "options": [{"label": "Yes"}, {"label": " No "}, {}]});
    let ask = |questions: Value| {
        let item = json!({"questions": questions}).to_string();
        request(&stored("user_input"), Some(&item)).unwrap()
    };
    let one = ask(json!([question("Ship it?")]));
    assert_eq!(one.kind, CoordinationAskKind::Question);
    assert_eq!(one.text.as_deref(), Some("Ship it?"));
    assert_eq!(one.choices, ["Yes", "No"]);
    let two = ask(json!([question("Ship it?"), question("Today?")]));
    assert_eq!(two.text.as_deref(), Some("Ship it?\nToday?"));
    assert!(two.choices.is_empty());

    let command = json!({"prompt": " ", "reason": "x".repeat(ASK_TEXT + 1)}).to_string();
    let approval = request(&stored("command"), Some(&command)).unwrap();
    assert_eq!(approval.kind, CoordinationAskKind::Approval);
    let said = approval.text.unwrap();
    assert!(said.chars().count() == ASK_TEXT + 1 && said.ends_with('…'));
    // It asks before the conversation says what.
    assert_eq!(request(&stored("command"), None).unwrap().text, None);

    let summary = json!({"id": "card", "createdAt": "then"});
    let secret = json!({"type": "secret_request", "label": "npm token"}).to_string();
    let secret = card(&summary, Some(&secret)).unwrap();
    assert_eq!(secret.kind, CoordinationAskKind::Secret);
    assert_eq!(secret.text.as_deref(), Some("npm token"));
}
