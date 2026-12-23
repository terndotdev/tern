//! The terminals scenario, step by step, and the summary the test checks.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::support::*;
use crate::common::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const MUTATE: &str = "projects.mutate";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub open_status: String,
    pub open_cols: u64,
    pub open_rows: u64,
    pub missing_cwd_tag: String,
    pub attach_saw_write: bool,
    pub observe_saw_snapshot: bool,
    pub cleared_event: bool,
    pub exited_code: Option<i64>,
    pub resumed_status: String,
    pub restarted_status: String,
    pub restart_saw_write: bool,
    pub reattach_history_kept: bool,
    pub close_single_metadata: bool,
    pub port_discovered_owned: bool,
    pub stop_server_outcome: String,
    pub stop_missing_tag: String,
    pub settle_closed_stop_on_settle: bool,
    pub settle_kept_persistent: bool,
    pub cleanup_deleted_history: bool,
}

/// Runs the scenario against the server at `address`, in `workspace` from `prepare_workspace`.
pub async fn run(
    address: &str,
    workspace: &Path,
    node: &Path,
    logs_dir: &Path,
) -> TestResult<Summary> {
    let mut scenario = Scenario::start(address, workspace, node).await?;
    scenario.open_terminal().await?;
    scenario.drive_terminal().await?;
    scenario.reattach().await?;
    scenario.close_terminal().await?;
    scenario.local_server(node).await?;
    scenario.settle_and_delete(logs_dir).await?;
    Ok(scenario.summary)
}

/// What the steps share: the main socket, which carries the metadata stream, and the terminals'
/// directories and environment.
struct Scenario<'a> {
    address: &'a str,
    workspace: &'a Path,
    cwd: String,
    wt: String,
    env: Value,
    meta: Stream,
    summary: Summary,
}

impl<'a> Scenario<'a> {
    /// A project and two threads, one plain and one on a git worktree for settlement and
    /// cleanup, then the metadata subscription.
    async fn start(address: &'a str, workspace: &'a Path, node: &Path) -> TestResult<Self> {
        let mut socket = open(address).await?;
        let cwd = workspace.join("main").to_string_lossy().into_owned();
        let wt = workspace.join("wt").to_string_lossy().into_owned();
        let env = json!({
            "PATH": node_path(node)?,
            "TERM": "xterm-256color",
        });

        let project = json!({
            "type": "project.create",
            "commandId": "c-p",
            "projectId": "p-main",
            "title": "Main",
            "workspaceRoot": cwd,
        });
        assert_eq!(
            call(&mut socket, 1, MUTATE, &project).await?["_tag"],
            "Success"
        );
        let mut create_plain = replay::create_thread("t-term", "command-output");
        create_plain["runtimeMode"] = json!("full-access");
        assert_eq!(
            call(&mut socket, 2, DISPATCH, &create_plain).await?["_tag"],
            "Success"
        );
        let mut create_wt = replay::create_thread("t-settle", "command-output");
        create_wt["commandId"] = json!("c-t-settle");
        create_wt["branch"] = json!("wt-branch");
        create_wt["worktreePath"] = json!(wt);
        assert_eq!(
            call(&mut socket, 3, DISPATCH, &create_wt).await?["_tag"],
            "Success"
        );

        // Step 1: Metadata subscription.
        let mut meta = Stream::start(socket, 10, "subscribeTerminalMetadata", &json!({})).await?;
        meta.until_snapshot().await?;
        assert_eq!(meta.items()[0]["type"], "snapshot");

        Ok(Self {
            address,
            workspace,
            cwd,
            wt,
            env,
            meta,
            summary: Summary::default(),
        })
    }

    /// Step 2: `terminal.open` on a missing cwd fails, then a valid one opens `term-1`.
    async fn open_terminal(&mut self) -> TestResult {
        let missing = self
            .meta
            .call(
                11,
                "terminal.open",
                &json!({
                    "threadId": "t-term",
                    "terminalId": "term-missing",
                    "cwd": self.workspace.join("does-not-exist"),
                }),
            )
            .await?;
        self.summary.missing_cwd_tag = missing["cause"][0]["error"]["_tag"]
            .as_str()
            .unwrap_or_default()
            .to_owned();

        let opened = self
            .meta
            .ok(
                12,
                "terminal.open",
                &json!({
                    "threadId": "t-term",
                    "terminalId": "term-1",
                    "cwd": self.cwd,
                    "cols": 90,
                    "rows": 28,
                    "env": self.env,
                }),
            )
            .await?;
        let open_val = &opened["value"];
        self.summary.open_status = open_val["status"]
            .as_str()
            .ok_or("invalid terminal status")?
            .to_owned();
        self.summary.open_cols = open_val["cols"].as_u64().ok_or("invalid terminal cols")?;
        self.summary.open_rows = open_val["rows"].as_u64().ok_or("invalid terminal rows")?;
        Ok(())
    }

    /// Step 3: Attach, observe, write, resize and clear on `term-1`, then output to keep in history
    /// and exit 7.
    async fn drive_terminal(&mut self) -> TestResult {
        let mut attached = Stream::open(
            self.address,
            "terminal.attach",
            &json!({
                "threadId": "t-term",
                "terminalId": "term-1",
                "cwd": self.cwd,
                "env": self.env,
                "supportsSnapshotSequenceState": true,
            }),
        )
        .await?;
        attached.until_snapshot().await?;

        let mut observed = Stream::open(
            self.address,
            "terminal.observe",
            &json!({
                "threadId": "t-term",
                "terminalId": "term-1",
                "supportsSnapshotSequenceState": true,
            }),
        )
        .await?;
        observed.until_snapshot().await?;
        self.summary.observe_saw_snapshot = has_type(observed.items(), "snapshot");

        attached
            .ok(
                2,
                "terminal.write",
                &write("term-1", &prints("TERN_FIRST_LINE")),
            )
            .await?;
        attached.until_output("TERN_FIRST_LINE").await?;
        self.summary.attach_saw_write = output_text(attached.items()).contains("TERN_FIRST_LINE");

        attached
            .ok(
                3,
                "terminal.resize",
                &json!({
                    "threadId": "t-term",
                    "terminalId": "term-1",
                    "cols": 110,
                    "rows": 36,
                }),
            )
            .await?;

        attached
            .ok(
                4,
                "terminal.clear",
                &json!({ "threadId": "t-term", "terminalId": "term-1" }),
            )
            .await?;
        attached
            .until(|items| has_type(items, "cleared"), QUIET)
            .await?;
        self.summary.cleared_event = has_type(attached.items(), "cleared");

        attached
            .ok(
                5,
                "terminal.write",
                &write("term-1", &format!("{}; exit 7", prints("KEEP_IN_HISTORY"))),
            )
            .await?;
        attached
            .until(|items| has_type(items, "exited"), QUIET)
            .await?;
        self.summary.exited_code = attached
            .items()
            .iter()
            .find(|i| i["type"] == "exited")
            .and_then(|i| i["exitCode"].as_i64());

        drop(observed);
        drop(attached);
        Ok(())
    }

    /// Step 4: Resuming keeps the exited state and history, and `restartIfNotRunning` restarts
    /// the shell.
    async fn reattach(&mut self) -> TestResult {
        let mut resumed = Stream::open(
            self.address,
            "terminal.attach",
            &json!({
                "threadId": "t-term",
                "terminalId": "term-1",
                "cwd": self.cwd,
                "resume": true,
                "env": self.env,
            }),
        )
        .await?;
        resumed.until_snapshot().await?;
        self.summary.resumed_status = resumed
            .items()
            .first()
            .and_then(|item| item["snapshot"]["status"].as_str())
            .ok_or("missing resumed terminal status")?
            .to_owned();
        self.summary.reattach_history_kept =
            output_text(resumed.items()).contains("KEEP_IN_HISTORY");
        drop(resumed);

        let mut restarted = Stream::open(
            self.address,
            "terminal.attach",
            &json!({
                "threadId": "t-term",
                "terminalId": "term-1",
                "cwd": self.cwd,
                "restartIfNotRunning": true,
                "env": self.env,
            }),
        )
        .await?;
        let restarts = |i: &Value| i["type"] == "snapshot" || i["type"] == "restarted";
        restarted
            .until(|items| items.iter().any(restarts), QUIET)
            .await?;
        self.summary.restarted_status = restarted
            .items()
            .iter()
            .filter(|i| restarts(i))
            .find_map(|i| i["snapshot"]["status"].as_str().map(str::to_owned))
            .unwrap_or_default();
        restarted
            .ok(
                2,
                "terminal.write",
                &write("term-1", &prints("AFTER_RESTART")),
            )
            .await?;
        restarted.until_output("AFTER_RESTART").await?;
        self.summary.restart_saw_write = output_text(restarted.items()).contains("AFTER_RESTART");
        Ok(())
    }

    /// Step 5: Closing one terminal sends its metadata removal.
    async fn close_terminal(&mut self) -> TestResult {
        self.meta
            .ok(
                20,
                "terminal.close",
                &json!({ "threadId": "t-term", "terminalId": "term-1" }),
            )
            .await?;
        self.meta
            .until(|items| has_metadata_event(items, "remove", "term-1"), QUIET)
            .await?;
        self.summary.close_single_metadata =
            has_metadata_event(self.meta.items(), "remove", "term-1");
        Ok(())
    }

    /// Step 6: A server a terminal starts is discovered as that terminal's, and
    /// `preview.stopLocalServer` stops it.
    async fn local_server(&mut self, node: &Path) -> TestResult {
        let mut port_terminal = Stream::open(
            self.address,
            "terminal.attach",
            &json!({
                "threadId": "t-term",
                "terminalId": "term-port",
                "cwd": self.cwd,
                "env": self.env,
            }),
        )
        .await?;
        port_terminal.until_snapshot().await?;
        // PowerShell runs a quoted path only after an `&`.
        let run = if cfg!(windows) { "& " } else { "" };
        let server_cmd = format!(
            "{run}'{}' -e \"require('http').createServer((_,r)=>r.end('ok')).listen(0,'127.0.0.1',function(){{console.log('TERN_PORT='+this.address().port)}})\"",
            node.display()
        );
        port_terminal
            .ok(2, "terminal.write", &write("term-port", &server_cmd))
            .await?;
        port_terminal
            .until(
                |items| parse_port_marker(&output_text(items)).is_some(),
                QUIET,
            )
            .await?;
        let discovered_port = parse_port_marker(&output_text(port_terminal.items()))
            .ok_or("listening node server did not print TERN_PORT=")?;

        // Wait until the subprocess poll registers the listening node process with port discovery.
        self.meta
            .until(
                |items| {
                    metadata_entry(items, "term-port")
                        .is_some_and(|snap| snap["hasRunningSubprocess"] == true)
                },
                QUIET,
            )
            .await?;

        let mut servers =
            Stream::open(self.address, "subscribeDiscoveredLocalServers", &json!({})).await?;
        servers
            .until(
                |items| owned_server(items, discovered_port).is_some(),
                Duration::from_secs(15),
            )
            .await?;
        let entry = owned_server(servers.items(), discovered_port).cloned();
        self.summary.port_discovered_owned = entry.is_some();
        let server_pid = entry.as_ref().and_then(|s| s["pid"].as_u64()).unwrap_or(1);

        let stopped = servers
            .call(
                2,
                "preview.stopLocalServer",
                &json!({ "pid": server_pid, "port": discovered_port }),
            )
            .await?;
        self.summary.stop_server_outcome = match stopped["_tag"].as_str() {
            Some("Success") => "Success".to_owned(),
            Some("Failure") => failure_reason(&stopped).unwrap_or("Failure").to_owned(),
            other => other.unwrap_or_default().to_owned(),
        };

        let stop_missing = servers
            .call(
                3,
                "preview.stopLocalServer",
                &json!({ "pid": 999_999_u32, "port": free_port()? }),
            )
            .await?;
        self.summary.stop_missing_tag =
            failure_reason(&stop_missing).unwrap_or_default().to_owned();
        drop(servers);
        drop(port_terminal);
        Ok(())
    }

    /// Step 7: Settlement (`stopOnSettle`), then deleting a thread cleans up its terminals and
    /// history.
    async fn settle_and_delete(&mut self, logs_dir: &Path) -> TestResult {
        for (id, terminal_id, stop_on_settle) in
            [(30, "term-ephemeral", true), (31, "term-keep", false)]
        {
            self.meta
                .ok(
                    id,
                    "terminal.open",
                    &json!({
                        "threadId": "t-settle",
                        "terminalId": terminal_id,
                        "cwd": self.wt,
                        "stopOnSettle": stop_on_settle,
                        "env": self.env,
                    }),
                )
                .await?;
        }
        self.meta
            .ok(
                32,
                DISPATCH,
                &json!({
                    "type": "thread.settle",
                    "commandId": "c-settle",
                    "threadId": "t-settle",
                }),
            )
            .await?;

        let ephemeral_removed =
            |items: &[Value]| has_metadata_event(items, "remove", "term-ephemeral");
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !ephemeral_removed(self.meta.items()) {
            self.meta
                .until(ephemeral_removed, Duration::from_millis(200))
                .await?;
        }
        self.summary.settle_closed_stop_on_settle = ephemeral_removed(self.meta.items());
        self.summary.settle_kept_persistent = metadata_entry(self.meta.items(), "term-keep")
            .is_some_and(|snap| snap["status"] == "running")
            && !has_metadata_event(self.meta.items(), "remove", "term-keep");

        // Deleting `t-term` closes its terminals and deletes their history files.
        self.meta
            .ok(
                33,
                DISPATCH,
                &json!({
                    "type": "thread.delete",
                    "commandId": "c-del-term",
                    "threadId": "t-term",
                }),
            )
            .await?;
        self.meta
            .until(
                |items| has_metadata_event(items, "remove", "term-port"),
                QUIET,
            )
            .await?;

        // Close the remaining `t-settle` terminals before reading the disk.
        self.meta
            .ok(
                34,
                "terminal.close",
                &json!({ "threadId": "t-settle", "deleteHistory": true }),
            )
            .await?;

        self.summary.cleanup_deleted_history = match std::fs::read_dir(logs_dir) {
            Ok(entries) => !entries
                .flatten()
                .any(|e| e.file_name().to_string_lossy().contains("t-term")),
            Err(_) => true,
        };
        Ok(())
    }
}

/// Types `command` and Enter in one of `t-term`'s terminals.
fn write(terminal_id: &str, command: &str) -> Value {
    json!({ "threadId": "t-term", "terminalId": terminal_id, "data": format!("{command}\r") })
}
