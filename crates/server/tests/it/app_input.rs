//! `tern-server` while it waits for tern's app on its standard input, as it always does with
//! `--exit-with-stdin`: what it starts must not wait there too.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::common::{Socket, TestResult, call, connect, git, repository, scratch};

/// Far longer than it takes, so a busy CI machine does not fail it.
const PATIENCE: Duration = Duration::from_secs(30);

/// The server on `base`, started as the app starts it, and the app's connection to it. Its input
/// stays open as long as the child is held.
async fn start(home: &Path, base: &Path) -> TestResult<(Child, Socket)> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tern-server"));
    command
        .args(["--listen", "127.0.0.1:0", "--own"])
        .arg(base)
        .args(["--exit-with-stdin", "--no-dev-session", "--app-session"])
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("TERN_KEYCHAIN", "off")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("TERN_NODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if cfg!(unix) {
        // It takes its PATH from a login shell, and looks there for the agents.
        command.env("PATH", "/usr/bin:/bin").env("SHELL", "/bin/sh");
    }
    let mut server = command.spawn()?;
    let stdout = server.stdout.take().ok_or("missing server stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    let mut after = async |prefix: &str| -> TestResult<String> {
        while let Some(line) = lines.next_line().await? {
            if let Some(rest) = line.strip_prefix(prefix) {
                return Ok(rest.to_owned());
            }
        }
        Err(format!("tern-server ended before it printed {prefix:?}").into())
    };
    let socket = tokio::time::timeout(PATIENCE, async {
        let token = after("tern-server session ").await?;
        let address = after("tern-server listening on http://").await?;
        connect(&format!("ws://{address}/ws"), &token).await
    })
    .await
    .map_err(|_| "tern-server did not take the app's connection in time")??;
    Ok((server, socket))
}

async fn success(socket: &mut Socket, id: u64, method: &str, payload: Value) -> TestResult<Value> {
    let exit = tokio::time::timeout(PATIENCE, call(socket, id, method, &payload))
        .await
        .map_err(|_| format!("{method} did not answer in time"))??;
    assert_eq!(exit["_tag"], "Success", "{method}: {exit}");
    Ok(exit["value"].clone())
}

/// On Windows a new conversation stayed at "Working" for good (#1793): the Git that looks whether
/// the project is a repository got the server's input, and waited there for the server's own read
/// of it to end, which it does when the app quits.
#[tokio::test]
async fn a_conversation_starts_on_the_projects_branch_while_the_server_waits_for_the_app()
-> TestResult {
    let (_scratch, scratch) = scratch()?;
    let (project, base) = (scratch.join("project"), scratch.join("base"));
    repository(&project)?;
    git(&project, &["symbolic-ref", "HEAD", "refs/heads/topic"])?;
    let (_server, mut socket) = start(&scratch, &base).await?;

    let create = json!({
        "type": "project.create",
        "commandId": "create",
        "projectId": "project",
        "title": "Project",
        "workspaceRoot": project,
    });
    success(&mut socket, 1, "projects.mutate", create).await?;
    let launch = json!({
        "commandId": "launch",
        "projectId": "project",
        "title": "Sketch a parser",
        "generateTitle": false,
        "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "workspaceStrategy": { "type": "root" },
    });
    let launched = success(&mut socket, 2, "orchestration.launchThread", launch).await?;

    // Without Git's answer the thread would start on no branch.
    let database = base.join("userdata/statev2.sqlite");
    let branch: Option<String> =
        Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?.query_row(
            "SELECT json_extract(payload_json, '$.branch') \
             FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [launched["threadId"].as_str().ok_or("no thread id")?],
            |row| row.get(0),
        )?;
    assert_eq!(branch.as_deref(), Some("topic"));
    Ok(())
}
