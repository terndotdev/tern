//! Own mode's deletes of threads whose agent tools rendered files against upstream's: HTML
//! renders (`html_render`, and OpenCode's code mode running it), MCP app snapshots and preview
//! recordings, each stored in the attachments folder under the thread's own id, compared answer
//! by answer, table by table and file by file.
//!
//! The threads get real runs from the dev Replay agent on a scratch upstream, which also forks
//! one of them. The tool items are then written into upstream's projection as its recorders
//! write them, the files into both attachments folders, and the database copied for own mode.
//! Both get the same deletes: a thread with one item of each kind (and a failed render and a
//! render of another thread, whose files stay), the fork's source while the fork still shows
//! its first runs, and then the fork, which takes the source's files only it showed.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_rendered_files -- --ignored differential --nocapture
//! ```

mod harness;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";

/// The seeded threads: the Replay scenario each runs and how many messages it gets.
const THREADS: &[(&str, &str, usize)] = &[("t-plain", "showcase", 1), ("t-src", "showcase", 3)];

/// A stored file's id: the thread's segment, a uuid and the extension.
fn file_id(thread: &str, index: u32, extension: &str) -> String {
    format!("{thread}-00000000-0000-4000-8000-{index:012}-{extension}")
}

fn html_render(id: &str) -> Value {
    json!({ "htmlRender": { "attachmentId": id, "title": "Chart", "height": 320 } })
}

/// The rendering tool items: thread, run ordinal (none for an item without a run), tool name,
/// output.
fn items() -> Vec<(&'static str, Option<i64>, &'static str, Value)> {
    vec![
        (
            "t-plain",
            Some(1),
            "mcp__t3-code__html_render",
            html_render(&file_id("t-plain", 1, "html")),
        ),
        (
            "t-plain",
            Some(1),
            "execute",
            html_render(&file_id("t-plain", 2, "html")),
        ),
        (
            "t-plain",
            Some(1),
            "weather.forecast",
            json!({
                "result": { "content": [{ "type": "text", "text": "Sunny" }] },
                "t3McpApp": {
                    "attachmentId": file_id("t-plain", 3, "html"),
                    "server": "weather",
                    "tool": "forecast",
                    "resourceUri": "ui://weather/forecast",
                },
            }),
        ),
        (
            "t-plain",
            Some(1),
            "mcp__t3-code__preview_recording_stop",
            json!({ "id": file_id("t-plain", 4, "webm"), "path": "/recording.webm", "sizeBytes": 9 }),
        ),
        // A failed render and a render stored for another thread keep their files.
        (
            "t-plain",
            Some(1),
            "mcp__t3-code__html_render",
            json!({ "isError": true, "htmlRender": html_render(&file_id("t-plain", 5, "html"))["htmlRender"] }),
        ),
        (
            "t-plain",
            Some(1),
            "mcp__t3-code__html_render",
            html_render(&file_id("t-other", 6, "html")),
        ),
        // An app whose tool is not the item's keeps its file.
        (
            "t-plain",
            Some(1),
            "other.forecast",
            json!({
                "t3McpApp": {
                    "attachmentId": file_id("t-plain", 7, "html"),
                    "server": "weather",
                    "tool": "forecast",
                    "resourceUri": "ui://weather/forecast",
                },
            }),
        ),
        // The fork shows runs 1 and 2 of its source.
        (
            "t-src",
            Some(1),
            "mcp__t3-code__html_render",
            html_render(&file_id("t-src", 11, "html")),
        ),
        (
            "t-src",
            Some(3),
            "mcp__t3-code__html_render",
            html_render(&file_id("t-src", 13, "html")),
        ),
        (
            "t-fork",
            None,
            "mcp__t3-code__html_render",
            html_render(&file_id("t-fork", 21, "html")),
        ),
        // The fork's copy of a source render frees nothing of the source's.
        (
            "t-fork",
            None,
            "mcp__t3-code__html_render",
            html_render(&file_id("t-src", 12, "html")),
        ),
    ]
}

/// `seconds` from now, as the projection writes times: the items fall beside the runs they
/// belong to on whatever day the test runs, not on a fixed day that slides out of the week the
/// settlement sweep leaves a quiet thread alone for.
fn iso_in(seconds: i64) -> String {
    jiff::Timestamp::from_second(jiff::Timestamp::now().as_second() + seconds)
        .unwrap()
        .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// Writes the items into the projection as `dynamic_tool` turn items of the thread's runs.
fn seed_items(db: &Path) {
    let started = iso_in(-1);
    let completed = iso_in(0);
    let connection = Connection::open(db).unwrap();
    connection.busy_timeout(Duration::from_secs(5)).unwrap();
    for (index, (thread, ordinal, tool, output)) in items().into_iter().enumerate() {
        let run = ordinal.map(|ordinal| format!("run:thread:{thread}:ordinal:{ordinal}"));
        let id = format!("item-render-{index}");
        let payload = json!({
            "id": id,
            "threadId": thread,
            "runId": run,
            "nodeId": null,
            "providerThreadId": null,
            "providerTurnId": null,
            "nativeItemRef": null,
            "parentItemId": null,
            "ordinal": 1000 + index,
            "status": "completed",
            "title": null,
            "startedAt": started,
            "completedAt": completed,
            "updatedAt": completed,
            "type": "dynamic_tool",
            "toolName": tool,
            "input": {},
            "output": output,
        });
        connection
            .execute(
                "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, thread_id, \
                 run_id, node_id, provider_thread_id, provider_turn_id, parent_item_id, ordinal, \
                 type, status, updated_at, payload_json) \
                 VALUES (?1, ?2, ?3, NULL, NULL, NULL, NULL, ?4, 'dynamic_tool', 'completed', \
                 ?5, ?6)",
                rusqlite::params![
                    id,
                    thread,
                    run,
                    1000 + index as i64,
                    completed,
                    payload.to_string()
                ],
            )
            .unwrap();
    }
}

/// Writes every item's file into the attachments folder.
fn seed_files(attachments: &Path) {
    std::fs::create_dir_all(attachments).unwrap();
    for (_, _, _, output) in items() {
        let id = ["htmlRender", "t3McpApp"]
            .iter()
            .find_map(|key| output[key]["attachmentId"].as_str())
            .or_else(|| output["id"].as_str())
            .unwrap()
            .to_owned();
        let extension = id.rsplit('-').next().unwrap();
        std::fs::write(attachments.join(format!("{id}.{extension}")), id.as_bytes()).unwrap();
    }
}

/// The attachments folder's file names.
fn folder(attachments: &Path) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(attachments)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    files
}

/// Waits until no effect waits, so the files a delete frees are gone.
async fn effects_done(db: &Path) {
    let started = Instant::now();
    loop {
        let waiting: i64 =
            Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .and_then(|connection| {
                    connection.query_row(
                        "SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
                     WHERE status IN ('pending', 'running')",
                        [],
                        |row| row.get(0),
                    )
                })
                .unwrap_or(1);
        if waiting == 0 {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{waiting} effects still waiting"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The deletes, each answer followed by the attachments folder once its effects ran.
async fn script(address: &str, db: &Path, attachments: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut replies = vec![json!({ "step": "before", "files": folder(attachments) })];
    for (index, thread) in ["t-plain", "t-src", "t-fork"].iter().enumerate() {
        let delete = json!({
            "type": "thread.delete",
            "commandId": format!("c-delete-{thread}"),
            "threadId": thread,
        });
        let exit = call(&mut socket, 100 + index as u64, DISPATCH, &delete).await;
        effects_done(db).await;
        replies.push(json!({ "step": format!("delete {thread}"), "exit": exit }));
        replies.push(json!({ "step": format!("after {thread}"), "files": folder(attachments) }));
    }
    replies
}

fn bridge_command(node: &Path, scratch: &Path) -> tern_server::bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    let mut command = source_bridge(node)
        .env("HOME", &home)
        .env("PATH", path)
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    command
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs upstream's checkout and Node"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let mut settings = settings(&node, &checkout);
    settings["responseStreamingMode"] = json!("turn");
    std::fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );

    let mut socket = open(&upstream_address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    let exit = call(&mut socket, 1, "projects.mutate", &project).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let mut id = 1;
    for (thread, scenario, messages) in THREADS {
        id += 1;
        let exit = call(&mut socket, id, DISPATCH, &create_thread(thread, scenario)).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
        for index in 0..*messages {
            id += 1;
            let exit = call(&mut socket, id, DISPATCH, &message(thread, index)).await;
            assert_eq!(exit["_tag"], "Success", "{exit}");
            settle(&upstream_db, thread, index + 1).await;
        }
    }
    let fork = json!({
        "type": "thread.fork",
        "commandId": "s-fork",
        "createdBy": "user",
        "creationSource": "web",
        "sourceThreadId": "t-src",
        "targetThreadId": "t-fork",
        "sourcePoint": { "type": "run", "runId": "run:thread:t-src:ordinal:2" },
    });
    let exit = call(&mut socket, id + 1, DISPATCH, &fork).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    drop(socket);
    effects_done(&upstream_db).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    seed_items(&upstream_db);
    let upstream_attachments = upstream.base_dir.join("userdata/attachments");
    seed_files(&upstream_attachments);

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();
    let own_attachments = own_base.join("userdata/attachments");
    seed_files(&own_attachments);
    let (own, own_address) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &scratch));

    let upstream_replies = script(&upstream_address, &upstream_db, &upstream_attachments).await;
    let own_replies = script(&own_address, own.db.path(), &own_attachments).await;

    let mut differences = table_differences(
        &dump(&upstream_db, &root, None),
        &dump(own.db.path(), &root, None),
    );
    let normalized = |replies: &[Value]| -> Vec<Value> {
        replies
            .iter()
            .map(|reply| normalize_value(reply, &root))
            .collect()
    };
    differences.extend(reply_differences(
        &normalized(&upstream_replies),
        &normalized(&own_replies),
    ));
    for reply in &upstream_replies {
        eprintln!("upstream: {reply}");
    }
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
