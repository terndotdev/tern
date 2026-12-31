//! The restart on a real agent program ([`super::model_restart`]): the old one and what it started
//! are gone, and the new one gets the thread's session and the prompt.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_provider::adapter::{Operation, ProviderAdapter};
use tern_server_provider::event::SessionEvent;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use super::tests::{host, turn};
use crate::{AcpAdapter, AcpHost};

/// An agent that reads its models once, as it starts, and keeps a program of its own running. Both
/// hold a connection to the test, which ends with them. Windows ends them together; Unix asks the
/// agent, which ends what it started itself.
const AGENT: &str = r#"#!/usr/bin/env python3
import json, os, signal, socket, subprocess, sys

folder, port = sys.argv[1], sys.argv[2]
HELPER = "import socket, sys, time; s = socket.create_connection(('127.0.0.1', int(sys.argv[1]))); s.sendall(b'helper\\n'); time.sleep(600)"
# On Windows a program that shares the agent's input does not start while the agent reads it.
nothing = subprocess.DEVNULL
helper = subprocess.Popen([sys.executable, "-c", HELPER, port], stdin=nothing, stdout=nothing)

def stop(*_):
    helper.kill()
    os._exit(0)

signal.signal(signal.SIGTERM, stop)
with open(os.path.join(folder, "models")) as file:
    models = file.read().split()
link = socket.create_connection(("127.0.0.1", int(port)))
link.sendall(b"agent\n")

def log(line):
    with open(os.path.join(folder, "log"), "a") as file:
        file.write(line + "\n")

def setup(current):
    return {"configOptions": [{"id": "model", "name": "Model", "category": "model",
        "type": "select", "currentValue": current,
        "options": [{"value": model, "name": model} for model in models]}]}

for line in sys.stdin:
    request = json.loads(line)
    method, params = request.get("method"), request.get("params") or {}
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
    elif method == "session/new":
        result = {"sessionId": "s%d" % os.getpid(), **setup(models[0])}
    elif method == "session/load":
        log("load " + params["sessionId"])
        result = setup(models[0])
    elif method == "session/set_config_option":
        result = setup(params["value"])
    elif method == "session/prompt":
        log("prompt " + params["sessionId"])
        result = {"stopReason": "end_turn"}
    else:
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
stop()
"#;

/// The programs one agent runs, by the connections they hold.
async fn programs(listener: &TcpListener) -> Vec<BufReader<TcpStream>> {
    let mut names = Vec::new();
    let mut links = Vec::new();
    while links.len() < 2 {
        let accepted = tokio::time::timeout(Duration::from_secs(60), listener.accept()).await;
        let (link, _) = accepted.expect("the agent's programs start").unwrap();
        let mut link = BufReader::new(link);
        let mut name = String::new();
        link.read_line(&mut name).await.unwrap();
        names.push(name.trim().to_owned());
        links.push(link);
    }
    names.sort();
    assert_eq!(names, ["agent", "helper"]);
    links
}

/// Waits for the connection's program to end. Windows resets it where Unix closes it.
async fn ends(mut link: BufReader<TcpStream>) {
    let mut rest = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), link.read_to_end(&mut rest))
        .await
        .expect("a program of the old agent still runs");
}

/// The adapter on a real agent program in `folder`, which connects to `port`.
fn adapter(folder: &Path, port: u16) -> (Arc<AcpAdapter>, mpsc::Receiver<SessionEvent>) {
    let program: PathBuf = tern_server_stand_ins::write(folder, "agent", AGENT).unwrap();
    let entry = json!({ "driver": "acpRegistry", "config": {
        "source": "local", "commandPath": program,
        "commandArgs": [folder, port.to_string()],
    } });
    let models = folder.join("models");
    let host = AcpHost {
        instance: Arc::new(move |_| Some(entry.clone())),
        models: Arc::new(move |_| {
            let listed = std::fs::read_to_string(&models).unwrap();
            listed.split_whitespace().map(str::to_owned).collect()
        }),
        environment: Arc::new(|| std::env::vars().collect::<HashMap<_, _>>()),
        ..Arc::into_inner(host()).expect("a host of its own")
    };
    let (sink, events) = mpsc::channel(1024);
    (AcpAdapter::new(host, sink), events)
}

/// The end of the turn under way.
async fn terminal(events: &mut mpsc::Receiver<SessionEvent>) -> Value {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await.expect("the session goes on") {
                SessionEvent::Event { event, .. } if event["type"] == "turn.terminal" => {
                    return event;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends")
}

/// On a real program: unlike one a watchdog stopped, the old agent is well when it is replaced,
/// and must not run on beside the new one.
#[tokio::test]
async fn nothing_of_the_old_agent_runs_on_after_the_restart() {
    let folder = tempfile::tempdir().unwrap();
    let models = folder.path().join("models");
    std::fs::write(&models, "old").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (adapter, mut events) = adapter(folder.path(), listener.local_addr().unwrap().port());
    let work = folder.path().display().to_string();
    let mut open = super::open_tests::input(None);
    open["runtimePolicy"]["cwd"] = json!(work);
    let session = adapter.open_session("local", open).await;
    let session = session.unwrap_or_else(|error| panic!("{}", error.explained()));
    let old = programs(&listener).await;
    let thread = session.run(Operation::EnsureThread, json!({ "threadId": "t1" }));
    let thread = thread.await.expect("the thread is there");
    let native = thread["nativeThreadRef"]["nativeId"].as_str().unwrap();
    let message = |model: &str| {
        let mut input = turn("hi", "full-access");
        input["providerThread"] = thread.clone();
        input["runtimePolicy"]["cwd"] = json!(work);
        input["modelSelection"]["model"] = json!(model);
        session.run(Operation::StartTurn, input)
    };
    message("old").await.expect("the turn starts");
    assert_eq!(terminal(&mut events).await["status"], "completed");

    std::fs::write(&models, "old new").unwrap();
    message("new").await.expect("the turn starts");
    assert_eq!(terminal(&mut events).await["status"], "completed");
    for program in old {
        ends(program).await;
    }
    let new = programs(&listener).await;
    let log = std::fs::read_to_string(folder.path().join("log")).unwrap();
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        [
            format!("prompt {native}"),
            format!("load {native}"),
            format!("prompt {native}")
        ]
    );
    session.close().await.unwrap();
    for program in new {
        ends(program).await;
    }
}
