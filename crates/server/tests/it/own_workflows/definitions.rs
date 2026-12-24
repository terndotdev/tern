//! Workflows people define, over the connection: one is saved as a draft, approved by the hash of
//! what was read and started, and its run goes on with it after it changed.

use tern_protocol::workflow::{
    WorkflowDefinitionDetail, WorkflowDefinitionStatus, WorkflowDefinitionsSnapshot,
    WorkflowInputKind, WorkflowStartKind,
};

use super::*;

const SAVE: &str = "workflows.saveDraft";
const READ_ONE: &str = "workflows.readDefinition";
const APPROVE: &str = "workflows.approveDefinition";
const REMOVE: &str = "workflows.removeDefinition";
const FOLLOW: &str = "workflows.subscribeDefinitions";

/// Has an agent write a note, and a person keep it or not.
fn note(prompt: &str) -> Value {
    let end = |ending: &str| json!({ "end": ending });
    json!({
        "format": 1, "name": "note", "title": "Note",
        "inputs": [
            { "name": "project", "type": "project" },
            { "name": "topic", "type": "text", "maxLength": 40 },
        ],
        "roles": [{ "name": "writer", "agent": fake_provider::selection() }],
        "start": "write",
        "steps": [
            { "id": "write", "next": "decide", "agent": {
                "role": "writer", "access": "approval-required", "prompt": prompt,
                "quotes": [{ "tag": "topic", "from": { "input": "topic" } }],
            } },
            { "id": "decide", "ask": { "title": "Keep it?", "references": ["write"], "choices": [
                { "value": "keep", "next": end("completed") },
                { "value": "drop", "next": end("stopped") },
            ] } },
        ],
    })
}

fn named(name: &str) -> Value {
    json!({ "name": name })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_definition_is_saved_approved_and_started_over_the_connection() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut server = Server::start(root.path(), templates(), true).await?;
    let (mut desk, desk_secrets) = server.client("Desk", &[READ, OPERATE]).await?;
    let (mut phone, phone_secrets) = server.client("Phone", &[READ, OPERATE]).await?;
    let mut all = Streamed::default();
    start_stream(&mut desk, 1, FOLLOW, &json!({})).await?;
    let none: WorkflowDefinitionsSnapshot = follow(&mut desk, 1, &mut all, |_| true).await?;
    assert!(none.definitions.is_empty());

    let draft = json!({ "content": note("Write a note.") });
    let saved: WorkflowDefinitionDetail = success(&call(&mut phone, 1, SAVE, &draft).await?)?;
    let seen: WorkflowDefinitionsSnapshot = follow(
        &mut desk,
        1,
        &mut all,
        |now: &WorkflowDefinitionsSnapshot| !now.definitions.is_empty(),
    )
    .await?;
    assert_eq!(seen.definitions, std::slice::from_ref(&saved.definition));
    assert_eq!(saved.definition.status, WorkflowDefinitionStatus::Draft);
    let by = saved.definition.saved.as_ref().ok_or("nobody saved it")?;
    assert_eq!(by.by.as_deref(), Some("Phone"));

    // Everything a person decides by is there, and what a form that starts it asks for.
    let exit = call(&mut desk, 2, READ_ONE, &named("note")).await?;
    let read: WorkflowDefinitionDetail = success(&exit)?;
    let shown = read.draft.ok_or("no draft")?;
    assert_eq!(Value::Object(shown.content), note("Write a note."));
    let access = shown.plan.steps[0].access.as_ref().ok_or("no access")?;
    assert_eq!(access.runtime_mode.as_deref(), Some("approval-required"));
    assert!(!access.publishes);
    let inputs: Vec<_> = shown
        .template
        .inputs
        .iter()
        .map(|input| (input.name.as_str(), input.kind))
        .collect();
    assert_eq!(
        inputs,
        [
            ("project", WorkflowInputKind::Project),
            ("topic", WorkflowInputKind::Text),
            ("writer", WorkflowInputKind::Model),
        ]
    );
    assert_eq!(shown.template.starts, [WorkflowStartKind::Manual]);
    let hash = read.definition.hash.ok_or("no hash")?;

    // It starts nothing until it is approved, and only what was read is approved.
    let input = json!({ "project": "p", "topic": "Tea" });
    let begin = |key: &str| start(&saved.definition.workflow, key, input.clone());
    let error = failure(&call(&mut phone, 2, "workflows.start", &begin("early")).await?)?;
    assert_eq!(error.reason, WorkflowErrorReason::NotFound);
    let other = json!({ "name": "note", "hash": "sha256:other" });
    let error = failure(&call(&mut desk, 3, APPROVE, &other).await?)?;
    assert_eq!(error.reason, WorkflowErrorReason::Stale);
    let approve = json!({ "name": "note", "hash": hash });
    let approved: WorkflowDefinitionDetail =
        success(&call(&mut desk, 4, APPROVE, &approve).await?)?;
    assert_eq!(
        approved.definition.status,
        WorkflowDefinitionStatus::Approved
    );
    let approval = approved.definition.approved.ok_or("no approval")?;
    assert_eq!((approval.version, &approval.hash), (1, &hash));
    assert_eq!(approval.mark.by.as_deref(), Some("Desk"));

    let mut runs = Streamed::default();
    start_stream(&mut desk, 5, "workflows.subscribe", &json!({})).await?;
    let offers: WorkflowRunsSnapshot = follow(&mut desk, 5, &mut runs, |_| true).await?;
    let offer = offers.workflows.last().ok_or("nothing is offered")?;
    assert_eq!(offer.name, saved.definition.workflow);
    assert_eq!(offer.definition_hash.as_ref(), Some(&hash));

    // The role's own agent runs it, since the start names no other.
    let exit = call(&mut phone, 3, "workflows.start", &begin("k")).await?;
    let made: WorkflowStartResult = success(&exit)?;
    let write = server.turn().await?;
    assert_eq!(write.input["modelSelection"], fake_provider::selection());
    let asked = write.input.to_string();
    assert!(
        asked.contains("Write a note.") && asked.contains("Tea"),
        "{asked}"
    );

    // Changed and then deleted while its agent works, the run is as it was started.
    let changed = json!({ "content": note("Write a poem."), "madeFrom": hash });
    success::<WorkflowDefinitionDetail>(&call(&mut phone, 4, SAVE, &changed).await?)?;
    for id in [5, 6] {
        success::<Value>(&call(&mut phone, id, REMOVE, &named("note")).await?)?;
    }
    write.answer("Tea is warm.").await?;
    let open = |now: &WorkflowRunsSnapshot| !now.questions.is_empty();
    let open: WorkflowRunsSnapshot = follow(&mut desk, 5, &mut runs, open).await?;
    assert_eq!(open.runs[0].definition_hash.as_ref(), Some(&hash));
    let offered = open.workflows.iter().map(|template| &template.name);
    assert!(!offered.collect::<Vec<_>>().contains(&&offer.name));
    let keep = asking(&open, json!({ "choice": "keep" }));
    success::<WorkflowDecision>(&call(&mut desk, 6, "workflows.answer", &keep).await?)?;
    let reference = json!({ "runId": made.run_id });
    let (details, _) = call_stream(&mut desk, 7, "workflows.subscribeRun", &reference).await?;
    let last = details.last().ok_or("the run was not shown")?;
    assert_eq!(last["run"]["status"], "completed");

    // Neither who did it nor where the files are leaves the server.
    let seen = Value::Array([all.items, runs.items, details].concat()).to_string();
    let place = root.path().to_str().ok_or("the path is not UTF-8")?;
    let secrets = desk_secrets.iter().chain(&phone_secrets);
    for private in secrets.map(String::as_str).chain([place, "sessionId"]) {
        assert!(!seen.contains(private), "{private} was sent to a client");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_definition_the_server_cannot_stand_behind_is_not_saved() -> TestResult {
    let root = tempfile::tempdir()?;
    let server = Server::start(root.path(), templates(), true).await?;
    let (mut client, _) = server.client("Desk", &[READ, OPERATE]).await?;
    for (id, (method, payload)) in (1..).zip([
        (SAVE, json!({ "content": "{}" })),
        (SAVE, json!({ "name": "note" })),
        (APPROVE, named("note")),
        (READ_ONE, json!({})),
        (REMOVE, json!({ "name": ["note"] })),
    ]) {
        let exit = call(&mut client, id, method, &payload).await?;
        let defect = format!("{method} payload does not match its schema");
        assert_eq!(exit["cause"][0]["defect"], defect.as_str(), "{exit}");
    }

    let with = |change: fn(&mut Value)| {
        let mut content = note("Write a note.");
        change(&mut content);
        json!({ "content": content })
    };
    let approve = |name: &str| json!({ "name": name, "hash": "sha256:0" });
    use WorkflowErrorReason::{Invalid, NotFound, Stale};
    let mut made_from = with(|_| ());
    made_from["madeFrom"] = json!("sha256:0");
    let refused = [
        (
            SAVE,
            with(|content| {
                content["steps"][0] = json!({ "id": "write", "do": "shell", "with": {} });
            }),
            Invalid,
            "no command and no script",
        ),
        (
            SAVE,
            with(|content| content["name"] = json!("../../settings")),
            Invalid,
            "cannot name it",
        ),
        (
            SAVE,
            with(|content| content["steps"][0]["next"] = json!("write")),
            Invalid,
            "cycle",
        ),
        (SAVE, made_from, Stale, "note"),
        (APPROVE, approve("note"), NotFound, "note"),
        (READ_ONE, named("../settings"), NotFound, "settings"),
        (READ_ONE, named("note"), NotFound, "note"),
    ];
    for (id, (method, input, reason, about)) in (100..).zip(refused) {
        let error = failure(&call(&mut client, id, method, &input).await?)?;
        assert_eq!(error.reason, reason, "{input}: {error:?}");
        assert!(error.message.contains(about), "{about}: {error:?}");
    }
    let folder = root.path().join("own/userdata/workflows");
    assert!(!folder.exists());

    // What the system said of its folder stays on the server.
    std::fs::write(&folder, "")?;
    let exit = call(&mut client, 200, SAVE, &with(|_| ())).await?;
    let error = failure(&exit)?;
    assert_eq!(error.reason, WorkflowErrorReason::Failed);
    let place = root.path().to_str().ok_or("the path is not UTF-8")?;
    assert!(!error.message.contains(place) && error.message.contains("try again"));
    Ok(())
}
