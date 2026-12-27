//! A Stop on an app-server that does not end the turn. The fake app-server reads what it does
//! wrong from the file `fault` in its home, and logs what it is asked to `requests`.

use std::fs;

use tern_server_provider::SessionEvent;
use tern_server_provider::adapter::Operation;
use tokio::sync::mpsc;

use super::*;

const FAKE: &str = r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
root=Path(os.environ["CODEX_HOME"])
def log(line):
    with (root/"requests").open("a",newline="\n") as out: print(line,file=out)
def emit(**data): print(json.dumps(data),flush=True)
interrupts=0
for line in sys.stdin:
    msg=json.loads(line)
    if "id" not in msg: continue
    method=msg["method"]
    fault=(root/"fault").read_text()
    result={}
    if method=="initialize":
        result=dict(userAgent="codex_cli_rs/0.166.0 (fake)",codexHome=str(root))
    elif method in ("thread/start","thread/resume"):
        log(method)
        result=dict(thread=dict(id="native"))
    elif method=="turn/start":
        log(method)
        result=dict(turn=dict(id="turn",status="inProgress"))
    elif method=="turn/interrupt":
        log(method)
        interrupts+=1
        if fault!="refuses once": continue
        if interrupts==1:
            emit(id=msg["id"],error=dict(code=-32600,message="no active turn"))
            continue
    elif method=="thread/unsubscribe":
        log(method)
        if fault=="hangs": continue
        result=dict(status="notLoaded")
    emit(id=msg["id"],result=result)
    if method=="turn/interrupt":
        emit(method="turn/completed",params=dict(threadId="native",turn=dict(id="turn",status="interrupted")))
"#;

struct Fake {
    _root: tempfile::TempDir,
    adapter: Arc<CodexAdapter>,
    events: mpsc::Receiver<SessionEvent>,
    session: Arc<dyn SessionRuntime>,
    /// What the session's operations are asked with.
    input: Value,
    requests: std::path::PathBuf,
}

/// A session whose turn runs on an app-server with `fault`.
async fn running(fault: &str) -> Fake {
    let root = tempfile::tempdir().unwrap();
    let home = tern_server_paths::canonicalize(root.path()).unwrap();
    fs::write(home.join("fault"), fault).unwrap();
    let program = tern_server_stand_ins::write(&home, "codex", FAKE).unwrap();
    let (command, folder) = (program.display().to_string(), home.display().to_string());
    let (sink, events) = mpsc::channel(128);
    let adapter = CodexAdapter::new(
        CodexHost {
            instance: Arc::new(|_| Some(json!({ "config": {} }))),
            environment: Arc::new(|| std::env::vars().collect()),
            version: "1".into(),
            prepare_existing: Arc::new(move |_| {
                let spawn = ExistingSpawn {
                    command: command.clone(),
                    args: vec!["app-server".into()],
                    home: Some(folder.clone()),
                };
                Box::pin(async move { Ok(spawn) })
            }),
            resolve_attachment: Arc::new(|_| None),
            prepare_managed: Arc::new(|_, _| panic!("no managed launch")),
            release_managed: Arc::new(|_| panic!("no managed grant")),
            publish_account: Arc::new(|_, _| {}),
            skill_roots: Vec::new(),
            hooks_root: None,
        },
        sink,
    );
    let mut input = json!({
        "providerSessionId": "session", "threadId": "thread",
        "runtimePolicy": { "cwd": home, "runtimeMode": "auto" },
        "modelSelection": { "model": "fake" }, "message": { "text": "fixture" },
        "runId": "run", "attemptId": "attempt", "rootNodeId": "root",
        "runOrdinal": 1, "providerTurnOrdinal": 1,
        "providerTurnId": tern_server_provider::ids::provider_turn(NAME, "turn"),
    });
    let session = adapter.open_session(NAME, input.clone()).await.unwrap();
    input["providerThread"] = session
        .run(Operation::EnsureThread, input.clone())
        .await
        .unwrap();
    session
        .run(Operation::StartTurn, input.clone())
        .await
        .unwrap();
    Fake {
        _root: root,
        adapter,
        events,
        session,
        input,
        requests: home.join("requests"),
    }
}

impl Fake {
    /// The status the turn's terminal ends it with.
    async fn terminal(&mut self) -> Value {
        loop {
            if let Some(SessionEvent::Event { event, .. }) = self.events.recv().await
                && event["type"] == "turn.terminal"
            {
                return event["status"].clone();
            }
        }
    }

    /// What the app-server was asked since the turn started.
    fn asked(&self) -> Vec<String> {
        let requests = fs::read_to_string(&self.requests).unwrap();
        requests.lines().skip(2).map(str::to_owned).collect()
    }
}

#[tokio::test]
async fn a_turn_codex_does_not_interrupt_ends_with_its_thread_which_the_next_turn_resumes() {
    let mut fake = running("ignores the interrupt").await;
    // The Stop's wait passes at once. What the app-server answers after it takes real time.
    tokio::time::pause();
    let stopping = tokio::spawn(
        fake.session
            .run(Operation::InterruptTurn, fake.input.clone()),
    );
    assert_eq!(fake.terminal().await, "interrupted");
    tokio::time::resume();
    stopping.await.unwrap().unwrap();
    assert_eq!(fake.asked(), ["turn/interrupt", "thread/unsubscribe"]);

    fake.session
        .run(Operation::StartTurn, fake.input.clone())
        .await
        .expect("the next turn starts");
    assert_eq!(fake.asked()[2..], ["thread/resume", "turn/start"]);
}

#[tokio::test]
async fn an_app_server_that_hangs_is_stopped_and_the_next_session_gets_another() {
    let mut fake = running("hangs").await;
    tokio::time::pause();
    fake.session
        .run(Operation::InterruptTurn, fake.input.clone())
        .await
        .unwrap();
    tokio::time::resume();
    assert_eq!(fake.terminal().await, "interrupted");
    while !matches!(
        fake.events.recv().await,
        Some(SessionEvent::Ended { .. }) | None
    ) {}

    let next = fake
        .adapter
        .open_session(NAME, fake.input.clone())
        .await
        .unwrap();
    next.run(Operation::ResumeThread, fake.input.clone())
        .await
        .unwrap();
    next.run(Operation::StartTurn, fake.input.clone())
        .await
        .expect("the next turn starts");
}

#[tokio::test]
async fn an_interrupt_codex_refuses_is_asked_again() {
    let mut fake = running("refuses once").await;
    fake.session
        .run(Operation::InterruptTurn, fake.input.clone())
        .await
        .unwrap();
    assert_eq!(fake.terminal().await, "interrupted");
    assert_eq!(fake.asked(), ["turn/interrupt", "turn/interrupt"]);
}
