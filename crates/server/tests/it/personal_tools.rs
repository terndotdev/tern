//! The tests start no CLI of the person who runs them, whatever is on that person's `PATH`.

use std::process::Stdio;

use serde_json::{Value, json};
use tern_protocol::server::SUBSCRIBE_SERVER_CONFIG;
use tokio::process::Command;

use crate::app_input;
use crate::common::{self, PATIENCE, Streamed, TestResult, collect, start_stream};

/// The agents a server looks for on its own, by instance and program.
const AGENTS: [(&str, &str); 2] = [("claudeAgent", "claude"), ("codex", "codex")];

/// What the newest list of providers says of `instance`, once a check has said it.
fn checked<'a>(items: &'a [Value], instance: &str) -> Option<&'a Value> {
    let lists = items.iter().rev().map(|item| match item["type"].as_str() {
        Some("snapshot") => &item["config"]["providers"],
        _ => &item["payload"]["providers"],
    });
    let mut rows = lists.filter_map(Value::as_array).flatten();
    let row = rows.find(|row| row["instanceId"] == instance)?;
    let waits = row["message"]
        .as_str()
        .is_some_and(|message| message.contains("has not been checked"));
    (!waits).then_some(row)
}

#[tokio::test]
async fn a_server_in_a_test_finds_no_agent() -> TestResult {
    let (_scratch, scratch) = common::scratch()?;
    let (_server, mut socket) = app_input::start(&scratch, &scratch.join("base")).await?;
    let mut config = Streamed::default();
    start_stream(&mut socket, 1, SUBSCRIBE_SERVER_CONFIG, &json!({})).await?;
    collect(&mut socket, 1, &mut config, |items| {
        AGENTS.iter().all(|(id, _)| checked(items, id).is_some())
    })
    .await?;
    for (instance, _) in AGENTS {
        let row = checked(&config.items, instance).ok_or("the server checked no agent")?;
        assert_eq!(row["installed"], false, "{row}");
    }
    Ok(())
}

/// A person's `claude` was started by the tests and stayed behind (#1830). The test above runs
/// again here, in a process that has the CLIs on its `PATH`.
#[tokio::test]
async fn the_clis_of_whoever_runs_the_tests_are_not_started() -> TestResult {
    let (_scratch, scratch) = common::scratch()?;
    let started = scratch.join("started");
    let script = format!(
        "#!/bin/sh\necho \"$0 $*\" >> '{}'\n",
        started.display().to_string().replace('\\', "/")
    );
    for (_, program) in AGENTS {
        let program = tern_server_stand_ins::write(&scratch, program, &script)?;
        // It says so when it is started.
        assert!(Command::new(program).status().await?.success());
    }
    let shown = std::fs::read_to_string(&started)?;
    assert_eq!(shown.lines().count(), AGENTS.len(), "{shown}");

    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::iter::once(scratch.clone()).chain(std::env::split_paths(&path));
    let output = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "personal_tools::a_server_in_a_test_finds_no_agent",
        ])
        .env("PATH", std::env::join_paths(path)?)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(PATIENCE * 2, output)
        .await
        .map_err(|_| "the other process did not end in time")??;
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{said}");
    assert!(said.contains("1 passed"), "{said}");
    assert_eq!(std::fs::read_to_string(&started)?, shown);
    Ok(())
}
