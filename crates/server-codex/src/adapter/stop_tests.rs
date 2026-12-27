//! A Stop on an app-server that does not end the turn. The fake app-server reads what it does
//! wrong from the file `fault` in its home, and logs what it is asked to `requests`.
//!
//! The clock is the real one, with short limits for the Stop. A paused clock would not move by
//! itself on Windows: there tokio reads a program's output with a blocking task, and holds the
//! clock while one runs.

use std::fs;

use tern_server_provider::SessionEvent;
use tern_server_provider::adapter::Operation;
use tokio::sync::mpsc;

use super::runtime::StopLimits;
use super::*;

/// A wait that takes this long fails its test.
const DEADLINE: Duration = Duration::from_secs(60);
/// The limit of a Stop on what the app-server does not do.
const SHORT: Duration = Duration::from_millis(200);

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

/// What `answer` gives, which must come by the deadline.
async fn within<T>(answer: impl Future<Output = T>) -> T {
    tokio::time::timeout(DEADLINE, answer)
        .await
        .expect("an answer by the deadline")
}

/// A session whose turn runs on an app-server with `fault`, and is stopped within `limits`.
async fn running(fault: &str, limits: StopLimits) -> Fake {
    let root = tempfile::tempdir().unwrap();
    let home = tern_server_paths::canonicalize(root.path()).unwrap();
    fs::write(home.join("fault"), fault).unwrap();
    let program = tern_server_stand_ins::write(&home, "codex", FAKE).unwrap();
    let (command, folder) = (program.display().to_string(), home.display().to_string());
    let (sink, events) = mpsc::channel(128);
    let adapter = CodexAdapter::with_stop_limits(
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
        limits,
    );
    let mut input = json!({
        "providerSessionId": "session", "threadId": "thread",
        "runtimePolicy": { "cwd": home, "runtimeMode": "auto" },
        "modelSelection": { "model": "fake" }, "message": { "text": "fixture" },
        "runId": "run", "attemptId": "attempt", "rootNodeId": "root",
        "runOrdinal": 1, "providerTurnOrdinal": 1,
        "providerTurnId": tern_server_provider::ids::provider_turn(NAME, "turn"),
    });
    let session = within(adapter.open_session(NAME, input.clone()))
        .await
        .unwrap();
    input["providerThread"] = within(session.run(Operation::EnsureThread, input.clone()))
        .await
        .unwrap();
    within(session.run(Operation::StartTurn, input.clone()))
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
    /// Runs `operation` on the session.
    async fn run(&self, operation: Operation) -> Result<Value, AdapterError> {
        within(self.session.run(operation, self.input.clone())).await
    }

    /// The status the turn's terminal ends it with.
    async fn terminal(&mut self) -> Value {
        loop {
            match within(self.events.recv()).await {
                Some(SessionEvent::Event { event, .. }) if event["type"] == "turn.terminal" => {
                    return event["status"].clone();
                }
                Some(SessionEvent::Ended { .. }) | None => {
                    panic!("the session ended before its turn did")
                }
                Some(_) => {}
            }
        }
    }

    /// Waits until the session reports its end.
    async fn ended(&mut self) {
        while !matches!(
            within(self.events.recv())
                .await
                .expect("the session reports its end"),
            SessionEvent::Ended { .. }
        ) {}
    }

    /// What the app-server was asked since the turn started.
    fn asked(&self) -> Vec<String> {
        let requests = fs::read_to_string(&self.requests).unwrap();
        requests.lines().skip(2).map(str::to_owned).collect()
    }
}

#[tokio::test]
async fn a_turn_codex_does_not_interrupt_ends_with_its_thread_which_the_next_turn_resumes() {
    let limits = StopLimits {
        turn: SHORT,
        ..StopLimits::default()
    };
    let mut fake = running("ignores the interrupt", limits).await;
    fake.run(Operation::InterruptTurn).await.unwrap();
    assert_eq!(fake.terminal().await, "interrupted");
    assert_eq!(fake.asked(), ["turn/interrupt", "thread/unsubscribe"]);

    fake.run(Operation::StartTurn)
        .await
        .expect("the next turn starts");
    assert_eq!(fake.asked()[2..], ["thread/resume", "turn/start"]);
}

#[tokio::test]
async fn an_app_server_that_hangs_is_stopped_and_the_next_session_gets_another() {
    let limits = StopLimits {
        turn: SHORT,
        close: SHORT,
    };
    let mut fake = running("hangs", limits).await;
    fake.run(Operation::InterruptTurn).await.unwrap();
    assert_eq!(fake.terminal().await, "interrupted");
    fake.ended().await;

    let opening = fake.adapter.open_session(NAME, fake.input.clone());
    fake.session = within(opening).await.unwrap();
    fake.run(Operation::ResumeThread).await.unwrap();
    fake.run(Operation::StartTurn)
        .await
        .expect("the next turn starts");
}

#[tokio::test]
async fn an_interrupt_codex_refuses_is_asked_again() {
    let mut fake = running("refuses once", StopLimits::default()).await;
    fake.run(Operation::InterruptTurn).await.unwrap();
    assert_eq!(fake.terminal().await, "interrupted");
    assert_eq!(fake.asked(), ["turn/interrupt", "turn/interrupt"]);
}
