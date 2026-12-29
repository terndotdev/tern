//! A step whose agent returns data beside its words: how it is asked, what a run does with an answer
//! that lacks it, and what the step after it reads.

use tern_server_scheduled::workflows::definitions::{compiled, format};

use super::*;

pub(super) const WORKFLOW: &str = "count";

/// One agent counts and says whether that is all, and another goes on with the count.
pub(super) fn template() -> TestResult<Template> {
    let agent = |prompt: &str| json!({ "role": "counter", "access": "approval-required", "prompt": prompt });
    let mut count = agent("Count them.");
    count["returns"] = json!({
        "type": "object",
        "properties": {
            "state": { "type": "string", "enum": ["whole", "part"] },
            "patch": { "type": "string" },
            "found": { "type": "array", "items": {
                "type": "object", "required": ["name"],
                "properties": { "name": { "type": "string" }, "size": { "type": "integer" } },
            } },
        },
        "required": ["state", "found"],
    });
    let mut report = agent("Say what they are.");
    report["quotes"] = json!([
        { "tag": "found", "from": { "step": "count", "field": "returns.found" } },
    ]);
    let content = json!({
        "format": 1, "name": "count",
        "inputs": [{ "name": "project", "type": "project" }],
        "roles": [{ "name": "counter", "agent": model("codex", "gpt-5.4") }],
        "start": "count",
        "steps": [
            { "id": "count", "agent": count, "next": {
                "on": "returns.state", "cases": [{ "is": "whole", "next": "report" }],
                "otherwise": { "end": "stopped" },
            } },
            { "id": "report", "agent": report },
        ],
    });
    Ok(compiled(WORKFLOW, 1, format::read(content)?))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_without_what_the_step_returns_pauses_the_run_until_one_has_it() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = Server::start(dir.path(), json!({})).await?;
    let input = json!({ "project": "p", "counter": model("codex", "gpt-5.4") });
    let run = server.run_of(WORKFLOW, input).await?;
    let first = server.turn().await?;
    let thread = first.thread.clone();
    let asked = prompt(&first)?;
    assert!(asked.starts_with("Count them.\n\nEnd your last message with a ```json block"));
    assert!(
        asked.contains("\"found\"") && asked.ends_with("```"),
        "{asked}"
    );
    first.answer("There are two.").await?;
    let why = "the agent did not return what the step asks for";
    let detail = server.held(&run).await?;
    assert!(
        detail.contains(&format!("{why}: its last message has no ```json block")),
        "{detail}"
    );

    // It is asked again where it was, and nothing goes on with half of it.
    assert!(server.engine.resume(&run).await?);
    let half = r#"{ "state": "whole", "found": [{ "name": "one" }, { "size": 2 }] }"#;
    let second = server.turn().await?;
    assert_eq!(second.thread, thread);
    second.answer(&format!("```json\n{half}\n```")).await?;
    let failed = server.until("the count failing again", |server| {
        let step = server.step(&run, "count")?;
        Ok((step.attempts == 2 && step.status == StepStatus::Failed).then_some(step))
    });
    let detail = failed.await?.detail.unwrap_or_default();
    assert!(
        detail.contains(&format!("{why}: found[1].name is missing")),
        "{detail}"
    );
    server.held(&run).await?;
    assert!(server.output(&run, "count").is_err());

    // The server that starts after the agent was asked again checks its answer as this one would.
    assert!(server.engine.resume(&run).await?);
    let third = server.turn().await?;
    server.begun(&third.thread).await?;
    let base = server.killed(dir.path())?;
    let mut server = Server::restarted(dir.path(), &base).await?;
    let found = json!([{ "name": "one", "size": 1 }, { "name": "two" }]);
    let returned = json!({ "state": "whole", "patch": "none", "found": found });
    let said = format!("There are two.\n\n```json\n{returned:#}\n```");
    server.turn().await?.answer(&said).await?;
    let report = server.turn().await?;
    let asked = prompt(&report)?;
    assert!(
        asked.ends_with(&format!("<found>\n{found:#}\n</found>")),
        "{asked}"
    );
    assert_eq!(server.output(&run, "count")?["returns"], returned);
    // A person reads what was returned, and what was said beside it.
    let shown = server.engine.detail(&run).await?;
    let count = shown.steps.first().ok_or("no count")?;
    assert_eq!(count.result.as_ref(), Some(&returned));
    assert_eq!(count.said.as_deref(), Some(said.as_str()));
    report.answer("One and two.").await?;
    server.run_is(&run, RunStatus::Completed).await?;
    Ok(())
}
