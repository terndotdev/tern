//! Claude's adapter, the Node program in `bridge/src/claude`, driven through
//! `tern-server-claude`'s pipe, with a fake Claude Code (`bridge/test/fixtures/fake-claude.mjs`)
//! in place of the real one, so nothing reaches a model.
//!
//! The test runs the adapter from source with Node (`TERN_NODE`, or `node` on `PATH`), after
//! `npm ci --omit=optional` in `bridge/`:
//!
//! ```sh
//! cargo test -p tern-server --test claude_pipe -- --ignored
//! ```

mod harness;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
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

/// A query through the pipe: the account the adapter reads, a tool the fake asks to use and the
/// callback that allows it, the CLI's process, the result, and the query's end.
#[tokio::test]
#[ignore = "needs Node and the Claude adapter's packages; see the file's comment"]
async fn node_pipe() {
    let node = node();
    let (_scratch, scratch) = scratch();
    let mut command = source_bridge(&node).arg("claude-adapter");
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
