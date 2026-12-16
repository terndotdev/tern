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

mod common;

use std::io::{BufRead, BufReader, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha512};
use tern_server_claude::pipe::node::NodePipe;
use tern_server_claude::pipe::{
    CallbackAnswer, CallbackError, Callbacks, ClaudeSdk, Control, Probe, QueryCallbacks,
    QueryEvent, QueryStart,
};
use tern_server_claude::sdk::{self, Pin};
use tern_server_providers::drivers::claude::sdk::{Registry, SdkInstaller};
use tern_server_providers::install::Installer;

use common::*;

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
        let Ok(mut recorded) = self.pids.lock() else {
            return Box::pin(async { Err(CallbackError("recording lock poisoned".into())) });
        };
        recorded.push(pid);
        Box::pin(async { Ok(()) })
    }
    fn can_use_tool(&self, request: Value) -> CallbackAnswer {
        let Ok(mut recorded) = self.asked.lock() else {
            return Box::pin(async { Err(CallbackError("recording lock poisoned".into())) });
        };
        recorded.push(request.clone());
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

fn options(node: &Path, scratch: &Path) -> TestResult<Map<String, Value>> {
    let Value::Object(options) = json!({
        "pathToClaudeCodeExecutable": FAKE_CLAUDE,
        "executable": "node",
        "cwd": scratch,
        "permissionMode": "default",
        "env": {
            "PATH": node.parent().ok_or("missing Node directory")?,
            "HOME": scratch,
        },
    }) else {
        unreachable!()
    };
    Ok(options)
}

/// A query through the pipe: the account the adapter reads, a tool the fake asks to use and the
/// callback that allows it, the CLI's process, the result, and the query's end.
#[tokio::test]
#[ignore = "needs Node and the Claude adapter's packages; see the file's comment"]
async fn node_pipe() {
    let node = node().unwrap();
    let (_scratch, scratch) = scratch().unwrap();
    let mut command = source_bridge(&node).unwrap().arg("claude-adapter");
    command.env.push(("HOME".into(), scratch.clone().into()));
    let pipe = NodePipe::spawn(command);

    let callbacks = Arc::new(Allow::default());
    let mut query = pipe
        .start(
            QueryStart {
                options: options(&node, &scratch).unwrap(),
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

/// The SDK's package as npm installed it in `bridge/`, packed as the registry serves it.
fn packed_sdk() -> TestResult<(String, Vec<u8>)> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../bridge/node_modules")
        .join(sdk::PACKAGE);
    let version = sdk::version_in(&folder).ok_or("install the SDK in bridge/")?;
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    builder.append_dir_all("package", &folder)?;
    Ok((version, builder.into_inner()?.finish()?))
}

/// A registry on 127.0.0.1 that serves `tarball` at `path`.
fn serve(path: String, tarball: Vec<u8>) -> std::io::Result<Registry> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", listener.local_addr()?);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            let _ = reader.read_line(&mut request);
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
                line.clear();
            }
            let response = if request.split_whitespace().nth(1) == Some(path.as_str()) {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    tarball.len()
                );
                [head.into_bytes(), tarball.clone()].concat()
            } else {
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
            };
            let _ = reader.into_inner().write_all(&response);
        }
    });
    Ok(Registry {
        url,
        https_only: false,
    })
}

/// The adapter from source, told the server's SDK is in `folder`.
fn adapter(node: &Path, home: &Path, folder: &Path) -> TestResult<NodePipe> {
    let mut command = source_bridge(node)?
        .env(sdk::FOLDER_VARIABLE, folder)
        .arg("claude-adapter");
    command.env.push(("HOME".into(), home.to_owned().into()));
    Ok(NodePipe::spawn(command))
}

/// The server installs the SDK from a registry, and the adapter runs that copy rather than the
/// one beside it: it says so, and a probe through it reaches the fake Claude Code.
#[tokio::test]
#[ignore = "needs Node and the Claude adapter's packages; see the file's comment"]
async fn the_adapter_runs_the_sdk_the_server_installed() {
    let node = node().unwrap();
    let (_scratch, scratch) = scratch().unwrap();
    let base = scratch.join("base");
    let (version, tarball) = packed_sdk().unwrap();
    let pin = Pin {
        version: version.clone(),
        sha512: Sha512::digest(&tarball).to_vec(),
    };
    let registry = serve(pin.tarball_url(""), tarball).unwrap();
    let folder: PathBuf = sdk::root(&base).join(&version);

    let before = Arc::new(adapter(&node, &scratch, &folder).unwrap());
    let installer = SdkInstaller::with_pin(&base, pin, registry, before.clone());
    let mut changes = installer.changes();
    let state = changes.next().await.unwrap();
    assert_eq!(
        (&state["installedVersion"], &state["source"]),
        (&json!(version), &json!("local")),
        "from source, the adapter finds the SDK in node_modules: {state}"
    );

    let started = installer.start().await.unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(60), async {
        while let Some(state) = changes.next().await {
            let running = matches!(
                state["phase"].as_str(),
                Some("downloading" | "extracting" | "verifying")
            );
            if state["operationId"] == started["operationId"] && !running {
                return state;
            }
        }
        panic!("the install's states stopped");
    })
    .await
    .expect("the install ends");
    assert_eq!(ended["phase"], "succeeded", "{ended}");
    assert_eq!(
        (&ended["installedVersion"], &ended["source"]),
        (&json!(version), &Value::Null)
    );

    let after = adapter(&node, &scratch, &folder).unwrap();
    let info = after.sdk().await.unwrap();
    assert_eq!(info.version.as_deref(), Some(version.as_str()));
    assert_eq!(info.source.as_deref(), Some("installed"));
    let answer = after
        .probe(Probe {
            options: options(&node, &scratch).unwrap(),
            usage: false,
            settings: false,
            finish: false,
        })
        .await
        .unwrap();
    assert_eq!(answer["init"]["account"]["email"], "fake@example.invalid");
    after.shutdown().await;
    before.shutdown().await;
}
