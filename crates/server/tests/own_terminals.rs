//! Own mode's terminals against upstream's: open, attach, observe, write, resize, clear,
//! restart, close, persisted history on reattach, metadata stream, local server port discovery
//! and stopping, and thread settlement/cleanup effects.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<empty scratch dir> \
//!   cargo test -p tern-server --test own_terminals -- --ignored differential --nocapture
//! ```

mod harness;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tern_server::own;

use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const MUTATE: &str = "projects.mutate";

const PROFILES: &[&str] = &[
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
    ".bash_profile",
    ".profile",
    ".bashrc",
];

fn pinned_home(home: &Path, path: &str) {
    std::fs::create_dir_all(home).unwrap();
    for profile in PROFILES {
        std::fs::write(home.join(profile), format!("export PATH='{path}'\n")).unwrap();
    }
}

fn collect_until_output(
    socket: &mut Socket,
    id: u64,
    streamed: &mut Streamed,
    needle: &str,
    timeout: Duration,
) {
    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(collect(
            socket,
            id,
            streamed,
            |items| output_text(items).contains(needle),
            timeout,
        ))
    });
}

fn output_text(items: &[Value]) -> String {
    let mut out = String::new();
    for item in items {
        match item["type"].as_str() {
            Some("snapshot") => {
                if let Some(history) = item["snapshot"]["history"].as_str() {
                    out.push_str(history);
                }
            }
            Some("output") => {
                if let Some(data) = item["data"].as_str() {
                    out.push_str(data);
                }
            }
            _ => {}
        }
    }
    out
}

fn parse_port_marker(text: &str) -> Option<u16> {
    let idx = text.rfind("TERN_PORT=")?;
    let rest = &text[idx + "TERN_PORT=".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn metadata_entry<'a>(items: &'a [Value], terminal_id: &str) -> Option<&'a Value> {
    items
        .iter()
        .rev()
        .find_map(|item| match item["type"].as_str() {
            Some("upsert") if item["terminal"]["terminalId"] == terminal_id => {
                Some(&item["terminal"])
            }
            Some("snapshot") => item["terminals"]
                .as_array()
                .and_then(|arr| arr.iter().find(|t| t["terminalId"] == terminal_id)),
            _ => None,
        })
}

fn has_metadata_event(items: &[Value], event_type: &str, terminal_id: &str) -> bool {
    items.iter().any(|item| {
        if item["type"] != event_type {
            return false;
        }
        match event_type {
            "upsert" => item["terminal"]["terminalId"] == terminal_id,
            _ => item["terminalId"] == terminal_id,
        }
    })
}

#[derive(Debug, PartialEq, Eq)]
struct Summary {
    open_status: String,
    open_cols: u64,
    open_rows: u64,
    missing_cwd_tag: String,
    attach_saw_write: bool,
    observe_saw_snapshot: bool,
    cleared_event: bool,
    exited_code: Option<i64>,
    resumed_status: String,
    restarted_status: String,
    restart_saw_write: bool,
    reattach_history_kept: bool,
    close_single_metadata: bool,
    port_discovered_owned: bool,
    stop_server_outcome: String,
    stop_missing_tag: String,
    settle_closed_stop_on_settle: bool,
    settle_kept_persistent: bool,
    cleanup_deleted_history: bool,
}

async fn run_scenario(
    address: &str,
    workspace: &Path,
    node: &Path,
    logs_dir: &Path,
    db_path: &Path,
) -> Summary {
    let mut socket = open(address).await;
    let main_dir = workspace.join("main");
    let wt_dir = workspace.join("wt");
    let cwd = main_dir.to_string_lossy().into_owned();
    let wt = wt_dir.to_string_lossy().into_owned();
    let env_map = json!({
        "PATH": format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", node.parent().unwrap().display()),
        "TERM": "xterm-256color",
    });

    // Project and two threads: one plain, one with a git worktree for settlement/cleanup.
    assert_eq!(
        call(
            &mut socket,
            1,
            MUTATE,
            &json!({
                "type": "project.create",
                "commandId": "c-p",
                "projectId": "p-main",
                "title": "Main",
                "workspaceRoot": cwd,
            })
        )
        .await["_tag"],
        "Success"
    );
    let mut create_plain = replay::create_thread("t-term", "command-output");
    create_plain["runtimeMode"] = json!("full-access");
    assert_eq!(
        call(&mut socket, 2, DISPATCH, &create_plain).await["_tag"],
        "Success"
    );

    let mut create_wt = replay::create_thread("t-settle", "command-output");
    create_wt["commandId"] = json!("c-t-settle");
    create_wt["branch"] = json!("wt-branch");
    create_wt["worktreePath"] = json!(wt);
    assert_eq!(
        call(&mut socket, 3, DISPATCH, &create_wt).await["_tag"],
        "Success"
    );

    // 1. Metadata subscription.
    let meta_id = 10_u64;
    let mut meta = Streamed::default();
    start_stream(
        &mut socket,
        meta_id,
        "subscribeTerminalMetadata",
        &json!({}),
    )
    .await;
    collect(
        &mut socket,
        meta_id,
        &mut meta,
        |items| items.iter().any(|i| i["type"] == "snapshot"),
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(meta.items[0]["type"], "snapshot");

    // 2. terminal.open error on nonexistent cwd, then valid terminal.open.
    let missing = call_beside(
        &mut socket,
        11,
        "terminal.open",
        &json!({
            "threadId": "t-term",
            "terminalId": "term-missing",
            "cwd": workspace.join("does-not-exist"),
        }),
        meta_id,
        &mut meta,
    )
    .await;
    let missing_cwd_tag = missing["cause"][0]["error"]["_tag"]
        .as_str()
        .unwrap_or_default()
        .to_owned();

    let opened = call_beside(
        &mut socket,
        12,
        "terminal.open",
        &json!({
            "threadId": "t-term",
            "terminalId": "term-1",
            "cwd": cwd,
            "cols": 90,
            "rows": 28,
            "env": env_map,
        }),
        meta_id,
        &mut meta,
    )
    .await;
    assert_eq!(opened["_tag"], "Success", "open failed: {opened}");
    let open_val = &opened["value"];
    let open_status = open_val["status"].as_str().unwrap().to_owned();
    let open_cols = open_val["cols"].as_u64().unwrap();
    let open_rows = open_val["rows"].as_u64().unwrap();

    // 3. Attach + observe + write + resize + clear on term-1.
    let mut attach_sock = open(address).await;
    let attach_id = 1_u64;
    let mut attached = Streamed::default();
    start_stream(
        &mut attach_sock,
        attach_id,
        "terminal.attach",
        &json!({
            "threadId": "t-term",
            "terminalId": "term-1",
            "cwd": cwd,
            "env": env_map,
            "supportsSnapshotSequenceState": true,
        }),
    )
    .await;
    collect(
        &mut attach_sock,
        attach_id,
        &mut attached,
        |items| items.iter().any(|i| i["type"] == "snapshot"),
        Duration::from_secs(10),
    )
    .await;

    let mut obs_sock = open(address).await;
    let obs_id = 1_u64;
    let mut observed = Streamed::default();
    start_stream(
        &mut obs_sock,
        obs_id,
        "terminal.observe",
        &json!({
            "threadId": "t-term",
            "terminalId": "term-1",
            "supportsSnapshotSequenceState": true,
        }),
    )
    .await;
    collect(
        &mut obs_sock,
        obs_id,
        &mut observed,
        |items| items.iter().any(|i| i["type"] == "snapshot"),
        Duration::from_secs(10),
    )
    .await;
    let observe_saw_snapshot = observed.items.iter().any(|i| i["type"] == "snapshot");

    let write_res = call_beside(
        &mut attach_sock,
        2,
        "terminal.write",
        &json!({
            "threadId": "t-term",
            "terminalId": "term-1",
            "data": "printf 'TERN_FIRST_LINE\\n'\n",
        }),
        attach_id,
        &mut attached,
    )
    .await;
    assert_eq!(write_res["_tag"], "Success");
    collect_until_output(
        &mut attach_sock,
        attach_id,
        &mut attached,
        "TERN_FIRST_LINE",
        Duration::from_secs(10),
    );
    let attach_saw_write = output_text(&attached.items).contains("TERN_FIRST_LINE");

    assert_eq!(
        call_beside(
            &mut attach_sock,
            3,
            "terminal.resize",
            &json!({
                "threadId": "t-term",
                "terminalId": "term-1",
                "cols": 110,
                "rows": 36,
            }),
            attach_id,
            &mut attached,
        )
        .await["_tag"],
        "Success"
    );

    assert_eq!(
        call_beside(
            &mut attach_sock,
            4,
            "terminal.clear",
            &json!({
                "threadId": "t-term",
                "terminalId": "term-1",
            }),
            attach_id,
            &mut attached,
        )
        .await["_tag"],
        "Success"
    );
    collect(
        &mut attach_sock,
        attach_id,
        &mut attached,
        |items| items.iter().any(|i| i["type"] == "cleared"),
        Duration::from_secs(10),
    )
    .await;
    let cleared_event = attached.items.iter().any(|i| i["type"] == "cleared");

    // Persistable output after clear, then exit 7.
    assert_eq!(
        call_beside(
            &mut attach_sock,
            5,
            "terminal.write",
            &json!({
                "threadId": "t-term",
                "terminalId": "term-1",
                "data": "printf 'KEEP_IN_HISTORY\\n'; exit 7\n",
            }),
            attach_id,
            &mut attached,
        )
        .await["_tag"],
        "Success"
    );
    collect(
        &mut attach_sock,
        attach_id,
        &mut attached,
        |items| items.iter().any(|i| i["type"] == "exited"),
        Duration::from_secs(10),
    )
    .await;
    let exited_code = attached
        .items
        .iter()
        .find(|i| i["type"] == "exited")
        .and_then(|i| i["exitCode"].as_i64());

    drop(obs_sock);
    drop(attach_sock);

    // 4. Resume keeps exited state & history; restartIfNotRunning restarts the shell.
    let mut resume_sock = open(address).await;
    let mut resumed = Streamed::default();
    start_stream(
        &mut resume_sock,
        1,
        "terminal.attach",
        &json!({
            "threadId": "t-term",
            "terminalId": "term-1",
            "cwd": cwd,
            "resume": true,
            "env": env_map,
        }),
    )
    .await;
    collect(
        &mut resume_sock,
        1,
        &mut resumed,
        |items| items.iter().any(|i| i["type"] == "snapshot"),
        Duration::from_secs(10),
    )
    .await;
    let resumed_status = resumed.items[0]["snapshot"]["status"]
        .as_str()
        .unwrap()
        .to_owned();
    let reattach_history_kept = output_text(&resumed.items).contains("KEEP_IN_HISTORY");
    drop(resume_sock);

    let mut restart_sock = open(address).await;
    let mut restarted = Streamed::default();
    start_stream(
        &mut restart_sock,
        1,
        "terminal.attach",
        &json!({
            "threadId": "t-term",
            "terminalId": "term-1",
            "cwd": cwd,
            "restartIfNotRunning": true,
            "env": env_map,
        }),
    )
    .await;
    collect(
        &mut restart_sock,
        1,
        &mut restarted,
        |items| {
            items
                .iter()
                .any(|i| i["type"] == "snapshot" || i["type"] == "restarted")
        },
        Duration::from_secs(10),
    )
    .await;
    let restarted_status = restarted
        .items
        .iter()
        .find_map(|i| {
            if i["type"] == "snapshot" || i["type"] == "restarted" {
                i["snapshot"]["status"].as_str().map(str::to_owned)
            } else {
                None
            }
        })
        .unwrap_or_default();
    assert_eq!(
        call_beside(
            &mut restart_sock,
            2,
            "terminal.write",
            &json!({
                "threadId": "t-term",
                "terminalId": "term-1",
                "data": "printf 'AFTER_RESTART\\n'\n",
            }),
            1,
            &mut restarted,
        )
        .await["_tag"],
        "Success"
    );
    collect_until_output(
        &mut restart_sock,
        1,
        &mut restarted,
        "AFTER_RESTART",
        Duration::from_secs(10),
    );
    let restart_saw_write = output_text(&restarted.items).contains("AFTER_RESTART");
    drop(restart_sock);

    // 5. Close single terminal and observe metadata closed event.
    assert_eq!(
        call_beside(
            &mut socket,
            20,
            "terminal.close",
            &json!({ "threadId": "t-term", "terminalId": "term-1" }),
            meta_id,
            &mut meta,
        )
        .await["_tag"],
        "Success"
    );
    collect(
        &mut socket,
        meta_id,
        &mut meta,
        |items| has_metadata_event(items, "remove", "term-1"),
        Duration::from_secs(10),
    )
    .await;
    let close_single_metadata = has_metadata_event(&meta.items, "remove", "term-1");

    // 6. Local server port discovery + preview.stopLocalServer.
    let mut port_sock = open(address).await;
    let mut port_stream = Streamed::default();
    start_stream(
        &mut port_sock,
        1,
        "terminal.attach",
        &json!({
            "threadId": "t-term",
            "terminalId": "term-port",
            "cwd": cwd,
            "env": env_map,
        }),
    )
    .await;
    collect(
        &mut port_sock,
        1,
        &mut port_stream,
        |items| items.iter().any(|i| i["type"] == "snapshot"),
        Duration::from_secs(10),
    )
    .await;
    let server_cmd = format!(
        "{} -e \"require('http').createServer((_,r)=>r.end('ok')).listen(0,'127.0.0.1',function(){{console.log('TERN_PORT='+this.address().port)}})\"\n",
        node.display()
    );
    assert_eq!(
        call_beside(
            &mut port_sock,
            2,
            "terminal.write",
            &json!({
                "threadId": "t-term",
                "terminalId": "term-port",
                "data": server_cmd,
            }),
            1,
            &mut port_stream,
        )
        .await["_tag"],
        "Success"
    );
    collect(
        &mut port_sock,
        1,
        &mut port_stream,
        |items| parse_port_marker(&output_text(items)).is_some(),
        Duration::from_secs(10),
    )
    .await;
    let discovered_port = parse_port_marker(&output_text(&port_stream.items))
        .expect("listening node server printed TERN_PORT=");

    // Wait until the subprocess poll registers the listening node process with port discovery.
    collect(
        &mut socket,
        meta_id,
        &mut meta,
        |items| {
            metadata_entry(items, "term-port")
                .is_some_and(|snap| snap["hasRunningSubprocess"] == true)
        },
        Duration::from_secs(10),
    )
    .await;

    let mut ports_sock = open(address).await;
    let mut ports_sub = Streamed::default();
    start_stream(
        &mut ports_sock,
        1,
        "subscribeDiscoveredLocalServers",
        &json!({}),
    )
    .await;
    collect(
        &mut ports_sock,
        1,
        &mut ports_sub,
        |items| {
            items.iter().any(|list| {
                list["servers"].as_array().is_some_and(|servers| {
                    servers.iter().any(|s| {
                        s["port"] == discovered_port
                            && s["terminal"]["threadId"] == "t-term"
                            && s["terminal"]["terminalId"] == "term-port"
                    })
                })
            })
        },
        Duration::from_secs(15),
    )
    .await;

    let entry = ports_sub
        .items
        .iter()
        .rev()
        .find_map(|list| {
            list["servers"].as_array()?.iter().find(|s| {
                s["port"] == discovered_port
                    && s["terminal"]["threadId"] == "t-term"
                    && s["terminal"]["terminalId"] == "term-port"
            })
        })
        .cloned();
    let port_discovered_owned = entry.is_some();
    let server_pid = entry.as_ref().and_then(|s| s["pid"].as_u64()).unwrap_or(1);

    let stop_res = call_beside(
        &mut ports_sock,
        2,
        "preview.stopLocalServer",
        &json!({ "pid": server_pid, "port": discovered_port }),
        1,
        &mut ports_sub,
    )
    .await;
    let stop_server_outcome = match stop_res["_tag"].as_str() {
        Some("Success") => "Success".to_owned(),
        Some("Failure") => stop_res["cause"][0]["error"]["reason"]
            .as_str()
            .unwrap_or("Failure")
            .to_owned(),
        other => other.unwrap_or_default().to_owned(),
    };

    let stop_missing = call_beside(
        &mut ports_sock,
        3,
        "preview.stopLocalServer",
        &json!({ "pid": 999_999_u32, "port": free_port() }),
        1,
        &mut ports_sub,
    )
    .await;
    let stop_missing_tag = stop_missing["cause"][0]["error"]["reason"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    drop(ports_sock);
    drop(port_sock);

    // 7. Settlement (`stopOnSettle`) and thread delete cleanup (`terminal.cleanup` + history delete).
    assert_eq!(
        call_beside(
            &mut socket,
            30,
            "terminal.open",
            &json!({
                "threadId": "t-settle",
                "terminalId": "term-ephemeral",
                "cwd": wt,
                "stopOnSettle": true,
                "env": env_map,
            }),
            meta_id,
            &mut meta,
        )
        .await["_tag"],
        "Success"
    );
    assert_eq!(
        call_beside(
            &mut socket,
            31,
            "terminal.open",
            &json!({
                "threadId": "t-settle",
                "terminalId": "term-keep",
                "cwd": wt,
                "stopOnSettle": false,
                "env": env_map,
            }),
            meta_id,
            &mut meta,
        )
        .await["_tag"],
        "Success"
    );

    assert_eq!(
        call_beside(
            &mut socket,
            32,
            DISPATCH,
            &json!({ "type": "thread.settle", "commandId": "c-settle", "threadId": "t-settle" }),
            meta_id,
            &mut meta,
        )
        .await["_tag"],
        "Success"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !has_metadata_event(&meta.items, "remove", "term-ephemeral")
    {
        collect(
            &mut socket,
            meta_id,
            &mut meta,
            |items| has_metadata_event(items, "remove", "term-ephemeral"),
            Duration::from_millis(200),
        )
        .await;
    }
    let settle_closed_stop_on_settle = has_metadata_event(&meta.items, "remove", "term-ephemeral");
    let settle_kept_persistent = metadata_entry(&meta.items, "term-keep")
        .is_some_and(|snap| snap["status"] == "running")
        && !has_metadata_event(&meta.items, "remove", "term-keep");

    // Delete `t-term` and verify all open terminals + history files for `t-term` are cleaned up.
    assert_eq!(
        call_beside(
            &mut socket,
            33,
            DISPATCH,
            &json!({ "type": "thread.delete", "commandId": "c-del-term", "threadId": "t-term" }),
            meta_id,
            &mut meta,
        )
        .await["_tag"],
        "Success"
    );
    collect(
        &mut socket,
        meta_id,
        &mut meta,
        |items| has_metadata_event(items, "remove", "term-port"),
        Duration::from_secs(10),
    )
    .await;

    // Close remaining t-settle terminals cleanly before inspecting db/disk.
    assert_eq!(
        call_beside(
            &mut socket,
            34,
            "terminal.close",
            &json!({ "threadId": "t-settle", "deleteHistory": true }),
            meta_id,
            &mut meta,
        )
        .await["_tag"],
        "Success"
    );

    let _ = db_path;
    let cleanup_deleted_history = match std::fs::read_dir(logs_dir) {
        Ok(entries) => !entries
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains("t-term")),
        Err(_) => true,
    };

    Summary {
        open_status,
        open_cols,
        open_rows,
        missing_cwd_tag,
        attach_saw_write,
        observe_saw_snapshot,
        cleared_event,
        exited_code,
        resumed_status,
        restarted_status,
        restart_saw_write,
        reattach_history_kept,
        close_single_metadata,
        port_discovered_owned,
        stop_server_outcome,
        stop_missing_tag,
        settle_closed_stop_on_settle,
        settle_kept_persistent,
        cleanup_deleted_history,
    }
}

fn prepare_workspace(root: &Path) {
    let main_dir = root.join("main");
    let wt_dir = root.join("wt");
    repository(&main_dir);
    std::fs::write(main_dir.join("README.md"), "main\n").unwrap();
    git(&main_dir, &["add", "README.md"]);
    git(
        &main_dir,
        &[
            "-c",
            "user.name=tern",
            "-c",
            "user.email=tern@example.invalid",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    );
    git(
        &main_dir,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "wt-branch",
            &wt_dir.to_string_lossy(),
            "main",
        ],
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let path = format!(
        "{}:/usr/bin:/bin:/usr/sbin:/sbin",
        node.parent().unwrap().display()
    );

    let upstream_root = scratch.join("upstream-workspace");
    let own_root = scratch.join("own-workspace");
    prepare_workspace(&upstream_root);
    prepare_workspace(&own_root);

    pinned_home(&scratch.join("upstream-home"), &path);
    let upstream_base = scratch.join("upstream");
    std::fs::create_dir_all(upstream_base.join("userdata")).unwrap();
    std::fs::write(
        upstream_base.join("userdata/settings.json"),
        replay::settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let upstream = start_upstream_with(&checkout, &node, &scratch, &[("PATH", path.clone())]);
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let upstream_summary = run_scenario(
        &upstream_address,
        &upstream_root,
        &node,
        &upstream_base.join("userdata/logs/terminals"),
        &upstream_base.join("userdata/statev2.sqlite"),
    )
    .await;
    drop(upstream);

    let own_base = scratch.join("own");
    std::fs::create_dir_all(own_base.join("userdata")).unwrap();
    std::fs::write(
        own_base.join("userdata/settings.json"),
        replay::settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let home = scratch.join("own-home");
    pinned_home(&home, &path);
    let (own, own_address) = start_own_with(&own_base, scratch_tools(&home)).await;
    let tmp = scratch.join("own-tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let mut command = own::source_bridge(&node, &checkout)
        .env("HOME", &home)
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    own.attach_bridge(command);

    let own_summary = run_scenario(
        &own_address,
        &own_root,
        &node,
        &own_base.join("userdata/logs/terminals"),
        own.db.path(),
    )
    .await;
    own.terminals.shutdown().await;

    assert_eq!(upstream_summary, own_summary);
    assert_eq!(own_summary.open_status, "running");
    assert_eq!(own_summary.missing_cwd_tag, "TerminalCwdNotFoundError");
    assert!(own_summary.attach_saw_write);
    assert!(own_summary.observe_saw_snapshot);
    assert!(own_summary.cleared_event);
    assert_eq!(own_summary.exited_code, Some(7));
    assert_eq!(own_summary.resumed_status, "exited");
    assert_eq!(own_summary.restarted_status, "running");
    assert!(own_summary.restart_saw_write);
    assert!(own_summary.reattach_history_kept);
    assert!(own_summary.close_single_metadata);
    assert!(own_summary.port_discovered_owned);
    assert_eq!(own_summary.stop_missing_tag, "not-found");
    assert!(own_summary.settle_closed_stop_on_settle);
    assert!(own_summary.settle_kept_persistent);
    assert!(own_summary.cleanup_deleted_history);
}
