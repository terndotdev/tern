//! Another agent for a run's steps, as a client asks for it: for a step the first agent could not
//! finish, which leaves that one's thread and turn behind, and what an agent has to be able to do.

use futures_util::future::BoxFuture;
use tern_server_threads::turns::{PromptCommand, ProviderRegistry};

use super::*;

/// The providers clients see, for a server that runs no registry of its own.
struct Listed(Value);

impl ProviderRegistry for Listed {
    fn ready(&self) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn listed(&self) -> Value {
        self.0.clone()
    }

    fn refresh_usage(&self, _: &str, _: Option<std::time::Instant>) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn try_handle_prompt_command(
        &self,
        _: PromptCommand,
    ) -> BoxFuture<'static, Result<bool, String>> {
        Box::pin(async { Ok(false) })
    }
}

fn first() -> Value {
    model("codex", "gpt-5.4")
}

fn other() -> Value {
    model("work", "gpt-5.5")
}

fn with_other() -> Value {
    json!({ "providerInstances": { "work": { "driver": "codex", "enabled": true } } })
}

/// The agent `to` for the run's review, as a person who saw `expected` picks it.
fn review_by(run: &str, expected: &Value, to: &Value) -> Value {
    json!({ "runId": run, "changes": [
        { "step": "review", "expected": expected, "modelSelection": to },
    ] })
}

impl Server {
    /// The model the plan shows for the run's review.
    async fn reviewer(&self, run: &str) -> TestResult<Value> {
        let plan = self.engine.detail(run).await?.plan.ok_or("no plan")?;
        let review = plan.steps.into_iter().find(|step| step.name == "review");
        let model = review.and_then(|step| step.model_selection);
        Ok(model.ok_or("the review shows no model")?.0)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_whose_provider_ran_out_is_retried_by_another_in_a_new_thread() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), with_other()).await?;
    let run = server
        .run(json!({ "review": first(), "check": first() }))
        .await?;
    let turn = server.turn().await?;
    let left = turn.thread.clone();
    turn.fail(json!({
        "class": "usage_limit", "message": "You have used your plan's messages",
        "code": "rate_limit", "retryable": true, "resetAt": "2099-01-01T00:00:00.000Z",
    }))
    .await?;
    server.held(&run).await?;

    let retry = review_by(&run, &first(), &other());
    // A step that has started is not changed on the way: it is retried, and a person says so.
    let refused = server.asked("setStepAgents", retry.clone()).await?;
    let refused = refused.err().ok_or("a failed step was changed")?;
    assert_eq!(refused["reason"], "started", "{refused}");
    let retried = server.asked("retryWithAgents", retry).await?;
    assert_eq!(retried, Ok(Value::Null));

    let again = server.turn().await?;
    assert_eq!(again.input["modelSelection"], other());
    assert_eq!(again.input["message"]["text"], "Review the change.");
    assert_ne!(again.thread, left);
    let step = server.step(&run, "review")?;
    assert_eq!(
        (step.attempts, linked(&step)?.thread_id),
        (2, again.thread.clone())
    );
    again.answer("The change drops a lock.").await?;

    // The next step has the agent it was started with, though it had been the same one.
    let check = server.turn().await?;
    assert_eq!(check.input["modelSelection"], first());
    check.answer("It does.").await?;
    server.run_is(&run, RunStatus::Completed).await?;
    assert_eq!(server.output(&run, "review")?["instanceId"], "work");
    // The first agent's thread is as it left it.
    let shown = server.thread(&left)?.ok_or("the first thread is gone")?;
    assert_eq!(shown["modelSelection"], first());
    assert_eq!(server.runs(&left)?.len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_still_under_way_is_stopped_before_another_agent_takes_the_step() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), with_other()).await?;
    let run = server.run(json!({ "review": first() })).await?;
    let cut = server.turn().await?;
    server.begun(&cut.thread).await?;
    let base = server.killed(dir.path())?;
    {
        // The step was given up on, while its thread goes on by itself after the restart.
        let own = Own::open_with(&base, &base, scratch_tools(&dir.path().join("home")))?;
        let store = WorkflowStore::new(own.db.clone());
        store.step_interrupted(&run, "review", 1, "the server lost sight of it.")?;
        assert!(store.run_paused(&run, "Step review was interrupted.", true)?);
    }

    let mut server = Server::restarted(dir.path(), &base).await?;
    let continued = server.turn().await?;
    assert_eq!(continued.thread, cut.thread);
    server.begun(&cut.thread).await?;
    let retry = review_by(&run, &first(), &other());
    let retried = server.asked("retryWithAgents", retry).await?;
    assert_eq!(retried, Ok(Value::Null));
    let again = server.turn().await?;
    assert_ne!(again.thread, cut.thread);
    assert_eq!(again.input["modelSelection"], other());
    // Both would have worked in one folder.
    let left = server.runs(&cut.thread)?;
    assert!(
        left.iter().all(|(_, status)| status != "running"),
        "{left:?}"
    );
    again.answer("Fine.").await?;
    server.run_is(&run, RunStatus::Completed).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_cannot_do_the_step_is_refused_and_nothing_changes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), with_other()).await?;
    server.own.turns.attach_providers(Arc::new(Listed(json!([
        { "instanceId": "codex", "models": [] },
        { "instanceId": "work", "supportedRuntimeModes": ["full-access"], "models": [] },
    ]))));
    let run = server
        .run(json!({ "review": first(), "check": first(), "mode": "approval-required" }))
        .await?;
    server
        .turn()
        .await?
        .fail(json!({ "class": "usage_limit", "message": "Out of messages", "code": null, "retryable": true }))
        .await?;
    server.held(&run).await?;

    let check = |to: Value| {
        json!({ "runId": run, "changes": [
            { "step": "check", "expected": first(), "modelSelection": to },
        ] })
    };
    let own_mode = json!({
        "instanceId": "codex", "model": "gpt-5.4",
        "options": [{ "id": "_tern/session-mode", "value": "yolo" }],
    });
    let gone = model("gone", "gpt-5.4");
    let refusals = [
        // The provider cannot ask before it changes something, as the step needs.
        (
            "retryWithAgents",
            review_by(&run, &first(), &other()),
            "invalid",
            "approval-required",
        ),
        (
            "setStepAgents",
            check(other()),
            "invalid",
            "approval-required",
        ),
        (
            "setStepAgents",
            check(own_mode),
            "invalid",
            "_tern/session-mode",
        ),
        ("setStepAgents", check(gone), "not_found", "gone"),
        ("setStepAgents", check(json!("gpt-5.4")), "invalid", "check"),
        (
            "retryWithAgents",
            check(first()),
            "invalid",
            "has not started",
        ),
        (
            "retryWithAgents",
            review_by(&run, &other(), &first()),
            "stale",
            "review",
        ),
        (
            "setStepAgents",
            review_by("gone", &first(), &first()),
            "not_found",
            "gone",
        ),
    ];
    for (method, input, reason, about) in refusals {
        let refused = server.asked(method, input.clone()).await?;
        let refused = refused.err().ok_or_else(|| format!("{input} was taken"))?;
        assert_eq!(refused["reason"], reason, "{input}: {refused}");
        let message = refused["message"].as_str().unwrap_or_default();
        assert!(message.contains(about), "{input}: {message}");
    }
    assert_eq!(server.reviewer(&run).await?, first());
    assert_eq!(server.step(&run, "review")?.attempts, 1);
    assert!(server.turns.try_recv().is_err());
    Ok(())
}
