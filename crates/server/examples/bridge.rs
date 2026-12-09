//! Runs one Replay turn through the real provider bridge, from source, or packed when
//! `TERN_BRIDGE` names the folder `scripts/bundle-bridge.sh` wrote. The turn goes through the
//! adapter seam as own mode's do: the bridge-backed adapter opens the session and runs it.
//!
//! ```sh
//! TERN_NODE=<node 26.13.1> TERN_UPSTREAM_DIR=<installed upstream checkout> \
//!   [TERN_BRIDGE=<packed bridge>] cargo run -p tern-server --example bridge -- <scratch dir>
//! ```
//!
//! The bridge runs with `HOME`, the base folder and `TMPDIR` inside the
//! scratch folder, a `PATH` of only Node and the system tools, and every
//! provider but upstream's dev Replay agent turned off, so no real provider
//! starts. The scratch `HOME`'s shell profiles set `PATH` to the same, since the
//! bridge puts its login shell's `PATH` first, as upstream's server does. It
//! prints the bridge's startup time and memory, and the events of the turn.
//! The upstream checkout still runs the Replay agent.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server::bridge::{Bridge, Command, Handler, Options, RpcError};
use tern_server::provider::{BridgeAdapter, Operation, ProviderAdapter, SessionEvent};

/// Answers the bridge's questions: no credentials are stored.
struct Server;

impl Handler for Server {
    fn request(&self, method: String, _: Value) -> BoxFuture<'static, Result<Value, RpcError>> {
        Box::pin(async move {
            match method.as_str() {
                "credentials.get" => Ok(json!({ "value": null })),
                "thread.hasPendingWake" => Ok(json!(false)),
                "environment.id" => Ok(json!({ "id": "environment-example" })),
                "secrets.get" => Ok(json!({ "value": null })),
                "secrets.set" | "secrets.create" | "secrets.remove" => Ok(Value::Null),
                _ => Err(RpcError::method_not_found(&method)),
            }
        })
    }
}

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter("tern_server=info")
        .init();
    let scratch = PathBuf::from(std::env::args().nth(1).expect("a scratch folder"));
    let node = PathBuf::from(var("TERN_NODE"));
    let upstream = var("TERN_UPSTREAM_DIR");
    let bridge_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bridge");
    let (home, base, tmp, project) = (
        scratch.join("home"),
        scratch.join("base"),
        scratch.join("tmp"),
        scratch.join("project"),
    );
    for dir in [&home, &base, &tmp, &project] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    for profile in [
        ".zshenv",
        ".zprofile",
        ".zshrc",
        ".zlogin",
        ".bash_profile",
        ".profile",
        ".bashrc",
    ] {
        std::fs::write(home.join(profile), format!("export PATH={path}\n")).unwrap();
    }
    let command = match std::env::var_os("TERN_BRIDGE") {
        Some(packed) => tern_server::own::packed_bridge(&node, Path::new(&packed)),
        None => Command::new(&node)
            .arg("--import")
            .arg(bridge_dir.join("src/dev.mjs"))
            .arg(bridge_dir.join("src/bin.ts")),
    };
    let mut command = command
        .env("HOME", &home)
        .env("SHELL", "/bin/zsh")
        .env("PATH", &path)
        .env("TMPDIR", &tmp)
        .env("TERN_UPSTREAM_DIR", &upstream);
    command.clear_env = true;

    let disabled = [
        "codex",
        "claudeAgent",
        "cursor",
        "grok",
        "fx",
        "opencode",
        "antigravity",
        "kiro",
        "pi",
        "muse",
    ];
    let mut instances = serde_json::Map::new();
    for driver in disabled {
        instances.insert(driver.into(), json!({ "driver": driver, "enabled": false }));
    }
    instances.insert(
        "devReplay".into(),
        json!({
            "driver": "acpRegistry",
            "displayName": "Replay (dev)",
            "config": {
                "source": "local",
                "commandPath": node,
                "commandArgs": [format!("{upstream}/apps/server/scripts/dev-replay-agent.ts")],
            },
        }),
    );
    let init = json!({
        "paths": { "cwd": project, "baseDir": base },
        "settings": { "providerInstances": instances },
        "environment": { "HOME": home, "PATH": path, "TMPDIR": tmp },
    });
    let mut options = Options::new(command, Arc::new(Server));
    options.initialize = Box::new(move || init.clone());
    let (bridge, bridge_events) = Bridge::new(options);
    let (sink, mut events) = tokio::sync::mpsc::channel(256);
    let adapter = BridgeAdapter::new(bridge.clone(), bridge_events, sink);

    let started = Instant::now();
    let client = bridge.client().await.expect("the bridge starts");
    let startup = started.elapsed();
    let pid = client.info["pid"].as_u64().unwrap();

    let selection = json!({ "instanceId": "devReplay", "model": "showcase" });
    let policy = json!({
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "cwd": project,
    });
    let now = "2026-12-02T00:00:00.000Z";
    let session = adapter
        .open_session(
            "devReplay",
            json!({
                "threadId": "thread-e2e",
                "providerSessionId": "session-e2e",
                "modelSelection": selection,
                "runtimePolicy": policy,
            }),
        )
        .await
        .expect("session.open");
    let operations: Vec<&str> = Operation::ALL
        .into_iter()
        .filter(|operation| session.supports(*operation))
        .map(Operation::method)
        .collect();
    println!("session {}, operations {operations:?}", session.id());
    let thread = session
        .run(
            Operation::EnsureThread,
            json!({
                "threadId": "thread-e2e",
                "modelSelection": selection,
                "runtimePolicy": policy,
                "providerSessionId": "session-e2e",
            }),
        )
        .await
        .expect("thread.ensure");
    println!("provider thread {}", thread["id"]);
    let app_thread = json!({
        "createdBy": "user",
        "creationSource": "web",
        "id": "thread-e2e",
        "projectId": "project-e2e",
        "title": "Replay",
        "providerInstanceId": "devReplay",
        "modelSelection": selection,
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
        "activeProviderThreadId": thread["id"],
        "lineage": { "parentThreadId": null, "relationshipToParent": null, "rootThreadId": "thread-e2e" },
        "forkedFrom": null,
        "createdAt": now,
        "updatedAt": now,
        "archivedAt": null,
        "deletedAt": null,
    });
    let turn_started = Instant::now();
    session
        .run(
            Operation::StartTurn,
            json!({
                "appThread": app_thread,
                "threadId": "thread-e2e",
                "runId": "run-e2e",
                "runOrdinal": 1,
                "providerTurnOrdinal": 1,
                "attemptId": "attempt-e2e",
                "rootNodeId": "node-e2e",
                "providerThread": thread,
                "message": {
                    "messageId": "message-e2e",
                    "text": "Show me what you can do",
                    "attachments": [],
                    "createdBy": "user",
                    "creationSource": "web",
                },
                "modelSelection": selection,
                "runtimePolicy": policy,
            }),
        )
        .await
        .expect("turn.start");

    let mut kinds = std::collections::BTreeMap::<String, usize>::new();
    let mut text = String::new();
    let outcome = loop {
        let event = tokio::time::timeout(Duration::from_secs(120), events.recv())
            .await
            .expect("an event in time")
            .expect("events");
        let event = match event {
            SessionEvent::Event { event, .. } => event,
            SessionEvent::Exited { .. } | SessionEvent::Ended { .. } => {
                panic!("the session ended: {event:?}")
            }
            SessionEvent::ContinuationOffer(_) | SessionEvent::GuardedContinuationOffer { .. } => {
                continue;
            }
        };
        let kind = event["type"].as_str().unwrap_or("?").to_owned();
        *kinds.entry(kind.clone()).or_default() += 1;
        if kind == "message.updated"
            && let Some(message) = event["message"]["text"].as_str()
        {
            text = message.to_owned();
        }
        if kind == "turn.terminal" {
            break event;
        }
    };
    println!(
        "turn ended in {:?}: {}",
        turn_started.elapsed(),
        outcome["status"]
    );
    println!("events {kinds:?}");
    println!(
        "last message: {}",
        text.chars().take(200).collect::<String>()
    );
    let rss = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    println!("bridge startup {startup:?}, resident memory {rss} KB after the turn");

    session.close().await.expect("session.close");
    bridge.shutdown().await;
}
