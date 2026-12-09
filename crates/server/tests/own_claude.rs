//! Claude's adapter (step 18n), with a fake Claude Code (`bridge/test/fixtures/fake-claude.mjs`)
//! in place of the real one, so nothing reaches a model.
//!
//! - `node_pipe` drives the adapter's Node program (`bridge/src/claude`) through
//!   `tern-server-claude`'s pipe.
//! - `differential` runs a turn through upstream and through own mode with the instance kept on
//!   the bridge's Claude adapter (`config.adapter: "bridge"`), and `differential_rust` on Claude's
//!   Rust adapter, the default, and compares what each projected.
//!
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> TERN_HARNESS_DIR=<empty dir> \
//!   cargo test -p tern-server --test own_claude -- --ignored --nocapture

mod harness;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server::own;
use tern_server_claude::pipe::node::NodePipe;
use tern_server_claude::pipe::{
    CallbackAnswer, CallbackError, Callbacks, ClaudeSdk, Control, QueryCallbacks, QueryEvent,
    QueryStart,
};
use tern_server_provider::registry::RustAdapters;

use harness::*;

const FAKE_CLAUDE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../bridge/test/fixtures/fake-claude.mjs"
);

/// Allows every tool and records the CLI's process.
#[derive(Default)]
struct Allow {
    pids: Mutex<Vec<u32>>,
    asked: Mutex<Vec<Value>>,
}

impl QueryCallbacks for Allow {
    fn spawned(&self, pid: u32) -> CallbackAnswer<()> {
        self.pids.lock().unwrap().push(pid);
        Box::pin(async { Ok(()) })
    }
    fn can_use_tool(&self, request: Value) -> CallbackAnswer {
        self.asked.lock().unwrap().push(request.clone());
        Box::pin(
            async move { Ok(json!({ "behavior": "allow", "updatedInput": request["input"] })) },
        )
    }
    fn elicitation(&self, _: Value) -> CallbackAnswer {
        Box::pin(async { Err(CallbackError("no elicitation expected".into())) })
    }
    fn user_dialog(&self, _: Value) -> CallbackAnswer {
        Box::pin(async { Err(CallbackError("no dialog expected".into())) })
    }
    fn hook(&self, _: Value) -> CallbackAnswer {
        Box::pin(async { Err(CallbackError("no hook expected".into())) })
    }
}

fn options(node: &Path, scratch: &Path) -> Map<String, Value> {
    let Value::Object(options) = json!({
        "pathToClaudeCodeExecutable": FAKE_CLAUDE,
        "executable": "node",
        "cwd": scratch,
        "permissionMode": "default",
        "env": {
            "PATH": node.parent().unwrap(),
            "HOME": scratch,
        },
    }) else {
        unreachable!()
    };
    options
}

#[tokio::test]
#[ignore = "needs Node and an installed upstream checkout"]
async fn node_pipe() {
    let node = PathBuf::from(std::env::var_os("TERN_NODE").expect("TERN_NODE"));
    let upstream = PathBuf::from(std::env::var_os("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let scratch = scratch_dir();
    let mut command = own::source_bridge(&node, &upstream).arg("claude-adapter");
    command.env.push(("HOME".into(), scratch.clone().into()));
    let pipe = NodePipe::spawn(command);

    let callbacks = Arc::new(Allow::default());
    let mut query = pipe
        .start(
            QueryStart {
                options: options(&node, &scratch),
                callbacks: Callbacks {
                    can_use_tool: true,
                    ..Callbacks::default()
                },
                hooks: Map::new(),
            },
            callbacks.clone(),
        )
        .await
        .unwrap();
    let init = query
        .control
        .control(Control::InitializationResult)
        .await
        .unwrap();
    assert_eq!(init["account"]["email"], "fake@example.invalid");

    query
        .control
        .input(json!({
            "type": "user",
            "message": { "role": "user", "content": "please ask" },
            "parent_tool_use_id": null,
        }))
        .await
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match query.events.recv().await {
                Some(QueryEvent::Message(message)) if message["type"] == "result" => {
                    break message;
                }
                Some(QueryEvent::Message(_)) => {}
                other => panic!("the query ended before its result: {other:?}"),
            }
        }
    })
    .await
    .expect("the result arrives");
    assert_eq!(result["result"], "decision: allow");
    assert_eq!(callbacks.pids.lock().unwrap().len(), 1);
    assert_eq!(callbacks.asked.lock().unwrap()[0]["toolName"], "Bash");

    query.control.close(false).await.unwrap();
    let end = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(QueryEvent::Ended(end)) = query.events.recv().await {
                break end;
            }
        }
    })
    .await
    .expect("the query ends");
    assert_eq!(end.error, None);
    pipe.shutdown().await;
}

const INSTANCE: &str = "fake-claude";
const THREAD: &str = "t-claude";
const PROMPTS: [&str; 2] = ["Say hello.", "Please ask before you list the files."];
const DISPATCH: &str = "orchestration.dispatchCommand";
const TABLES: &[&str] = &[
    "orchestration_v2_projection_provider_threads",
    "orchestration_v2_projection_provider_turns",
    "orchestration_v2_projection_messages",
    "orchestration_v2_projection_turn_items",
];

/// One side's server folder, with the fake Claude Code as its Claude instance's binary.
/// `adapter` is own mode's for the instance, `None` for upstream, which reads no such setting.
fn setup(scratch: &Path, side: &str, node: &Path, adapter: Option<Adapter>) -> PathBuf {
    let base = scratch.join(side);
    let userdata = base.join("userdata");
    let claude_home = base.join("claude-home");
    fs::create_dir_all(&userdata).unwrap();
    fs::create_dir_all(&claude_home).unwrap();
    let binary = base.join("claude");
    let args = [node, Path::new(FAKE_CLAUDE)]
        .map(|path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''")))
        .join(" ");
    fs::write(&binary, format!("#!/bin/sh\nexec {args} \"$@\"\n")).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    let mut config = json!({ "binaryPath": binary, "homePath": claude_home });
    if adapter == Some(Adapter::Bridge) {
        config["adapter"] = json!("bridge");
    }
    let settings = json!({
        "providerInstances": {
            INSTANCE: {
                "displayName": "Claude (fake)",
                "driver": "claudeAgent",
                "config": config,
            },
        },
    });
    fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
    base
}

/// A project, a thread on the fake Claude and two turns on it, until the first completes and the
/// second waits on the approval of the tool it asks to run.
async fn run(address: &str, db: &Path, workspace: &Path, base: &Path) {
    let mut socket = open(address).await;
    let project = json!({
        "type": "project.create", "commandId": "s-p-main", "projectId": "p-main",
        "title": "Claude", "workspaceRoot": workspace,
    });
    let reply = call(&mut socket, 1, "projects.mutate", &project).await;
    assert_eq!(reply["_tag"], "Success", "{reply}");

    let mut create = replay::create_thread(THREAD, "default");
    create["modelSelection"] = json!({ "instanceId": INSTANCE, "model": "claude-opus-4-6" });
    let reply = call(&mut socket, 2, DISPATCH, &create).await;
    assert_eq!(reply["_tag"], "Success", "{reply}");

    for (index, prompt) in PROMPTS.iter().enumerate() {
        let mut message = replay::message(THREAD, index);
        message["text"] = json!(prompt);
        let reply = call(&mut socket, 3 + index as u64, DISPATCH, &message).await;
        assert_eq!(reply["_tag"], "Success", "{reply}");
        let settled = async {
            replay::settle(db, THREAD, index + 1).await;
            replay::effects_done(db, THREAD).await;
        };
        assert!(
            tokio::time::timeout(Duration::from_secs(30), settled)
                .await
                .is_ok(),
            "turn {} on the fake Claude did not settle ({})",
            index + 1,
            base.display()
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    compare(Adapter::Bridge).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential_rust() {
    compare(Adapter::Rust).await;
}

/// Which of own mode's Claude adapters runs the instance.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Adapter {
    /// The bridge's, which the instance's `config.adapter` keeps it on.
    Bridge,
    /// Claude's Rust adapter, the default.
    Rust,
}

async fn compare(adapter: Adapter) {
    let checkout = PathBuf::from(std::env::var_os("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var_os("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let workspace = scratch.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());

    let upstream_base = setup(&scratch, "upstream", &node, None);
    let upstream = start_upstream_with(
        &checkout,
        &node,
        &scratch,
        &[
            ("PATH", path.clone()),
            ("npm_config_offline", "true".to_owned()),
        ],
    );
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    run(&upstream_address, &upstream_db, &workspace, &upstream_base).await;

    let own_base = setup(&scratch, "own", &node, Some(adapter));
    let bridge_home = scratch.join("bridge-home");
    fs::create_dir(&bridge_home).unwrap();
    let (own, own_address) = start_own_with(&own_base, scratch_tools(&bridge_home)).await;
    let mut command = own::source_bridge(&node, &checkout)
        .env("HOME", &bridge_home)
        .env("PATH", path)
        .env("TMPDIR", &scratch)
        .env("npm_config_offline", "true");
    command.clear_env = true;
    own.attach_bridge_with_adapters(command, RustAdapters::default());
    run(&own_address, own.db.path(), &workspace, &own_base).await;

    let upstream_rows = dump(&upstream_db, &scratch, Some(TABLES));
    assert!(
        upstream_rows
            .values()
            .flatten()
            .any(|row| row.contains(&format!("echo: {}", PROMPTS[0]))),
        "{upstream_rows:#?}"
    );
    // The second turn's tool call waits on the person's approval.
    assert!(
        upstream_rows["orchestration_v2_projection_turn_items"]
            .iter()
            .any(|row| row.contains(r#""type":"approval_request""#)),
        "{upstream_rows:#?}"
    );
    let own_rows = dump(own.db.path(), &scratch, Some(TABLES));
    let differences = table_differences(&upstream_rows, &own_rows);
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}
