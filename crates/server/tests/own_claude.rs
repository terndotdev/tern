//! Claude's adapter (step 18n). `node_pipe` drives the adapter's Node program
//! (`bridge/src/claude`) through `tern-server-claude`'s pipe, with a fake Claude Code
//! (`bridge/test/fixtures/fake-claude.mjs`) in place of the real one, so nothing reaches a model.
//!
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> TERN_HARNESS_DIR=<empty dir> \
//!   cargo test -p tern-server --test own_claude -- --ignored node_pipe --nocapture

mod harness;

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
