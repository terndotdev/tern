use super::*;
use crate::installation::tests::shadow_fixture;
use std::fs;
use tern_server_provider::adapter::Operation;
use tern_server_store::settings::{CodexShadowHome, Settings};

const FAKE: &str = r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
root=Path(os.environ["CODEX_HOME"])
assert root==Path.cwd()
assert not any(k in os.environ for k in ("OPENAI_API_KEY","CODEX_API_KEY","OPENAI_BASE_URL","RUST_LOG"))
def log(line):
    with (root/"requests").open("a",newline="\n") as out: print(line,file=out)
if sys.argv[1:]==["login","--device-auth"]:
    log("login")
    sys.exit(0)
assert sys.argv[1:]==["app-server"]
def emit(**data): print(json.dumps(data),flush=True)
for line in sys.stdin:
    msg=json.loads(line)
    if "id" not in msg: continue
    method=msg["method"]
    workspace=(root/"workspace").read_text()
    result={}
    if method=="initialize":
        result=dict(userAgent="codex_cli_rs/0.166.0 (fake)",codexHome=str(root))
    elif method=="account/read":
        result=dict(account=dict(type="chatgpt",email="same@example.test"))
    elif method=="account/rateLimits/read":
        result=dict(accountId=workspace,ordinaryUsageAllowed=True)
    elif method in ("thread/start","thread/resume"):
        if method=="thread/resume":
            assert msg["params"]["threadId"]=="native"
            assert (root/"persisted").read_text()==workspace
        log(method+" "+workspace)
        result=dict(thread=dict(id="other" if (root/"wrong").exists() else "native"))
    elif method=="thread/unsubscribe":
        (root/"persisted").write_text(workspace)
        result=dict(status="notLoaded")
    elif method=="turn/start":
        assert msg["params"]["threadId"]=="native"
        log("turn "+workspace)
        result=dict(turn=dict(id="turn",status="inProgress"))
    elif method=="config/read": result=dict(config={})
    elif method=="model/list": result=dict(data=[])
    emit(id=msg["id"],result=result)
    if method=="turn/steer":
        emit(method="turn/completed",params=dict(threadId="native",turn=dict(id="turn",status="completed")))
"#;

#[tokio::test]
async fn shadow_turns_require_the_registered_workspace_and_resume_the_same_thread() {
    let root = tempfile::tempdir().unwrap();
    let base = tern_server_paths::canonicalize(root.path()).unwrap();
    let settings = Settings::open(base.join("userdata/settings.json"));
    let id = settings
        .create_codex_shadow("Work", "00000000-0000-4000-8000-000000000001")
        .await
        .unwrap();
    let login = CodexShadowHome::prepare_for_login(&base, &id).unwrap();
    let home = login.path().to_owned();
    let workspace = home.join("workspace");
    fs::write(&workspace, "A").unwrap();
    let fixture = Arc::new(shadow_fixture(&base, FAKE).await);
    shadow::fake_login(login, fixture.clone()).await.unwrap();
    let (sink, mut events) = tokio::sync::mpsc::channel(128);
    let adapter = CodexAdapter::new(
        CodexHost {
            instance: Arc::new(|_| panic!("no Direct instance")),
            environment: Arc::new(|| panic!("no shell environment")),
            version: "1".into(),
            prepare_existing: Arc::new(|_| panic!("no Direct launch")),
            resolve_attachment: Arc::new(|_| None),
            prepare_managed: Arc::new(|_, _| panic!("no managed launch")),
            release_managed: Arc::new(|_| panic!("no managed grant")),
            publish_account: Arc::new(|_, _| {}),
            skill_roots: Vec::new(),
            hooks_root: None,
        },
        sink,
    );
    assert!(
        adapter
            .inner
            .shadow
            .set(shadow::Source {
                base: base.clone(),
                settings: Arc::downgrade(&settings),
                fixture: Some(fixture)
            })
            .is_ok()
    );
    let source = adapter.inner.shadow.get().unwrap();
    let snapshot = source
        .acquire(&id)
        .await
        .unwrap()
        .inspect(true)
        .await
        .unwrap();
    assert_eq!(snapshot.account["account"]["email"], "same@example.test");
    let mut input = json!({"providerSessionId":"session","threadId":"thread","runtimePolicy":{"cwd":base,"runtimeMode":"auto"},"modelSelection":{"model":"fake"},"message":{"text":"fixture"},"runId":"run","attemptId":"attempt","rootNodeId":"root","runOrdinal":1,"providerTurnOrdinal":1});
    let session = adapter.open_session(&id, input.clone()).await.unwrap();
    input["providerThread"] = session
        .run(Operation::EnsureThread, input.clone())
        .await
        .unwrap();
    session
        .run(Operation::StartTurn, input.clone())
        .await
        .unwrap();
    assert!(CodexShadowHome::prepare_for_login(&base, &id).is_err());
    input["providerTurnId"] = json!(tern_server_provider::ids::provider_turn("codex", "turn"));
    session
        .run(Operation::SteerTurn, input.clone())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while CodexShadowHome::prepare_for_login(&base, &id).is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let log = || fs::read_to_string(home.join("requests")).unwrap();
    assert_eq!(log(), "login\nthread/start A\nturn A\n");
    fs::write(&workspace, "B").unwrap();
    assert!(
        source
            .acquire(&id)
            .await
            .unwrap()
            .inspect(true)
            .await
            .is_err()
    );
    assert!(
        session
            .run(Operation::StartTurn, input.clone())
            .await
            .is_err()
    );
    assert!(adapter.open_session(&id, input.clone()).await.is_err());
    assert_eq!(log(), "login\nthread/start A\nturn A\n");
    fs::write(&workspace, "A").unwrap();
    fs::write(home.join("wrong"), "").unwrap();
    assert!(
        session
            .run(Operation::StartTurn, input.clone())
            .await
            .is_err()
    );
    fs::remove_file(home.join("wrong")).unwrap();
    session
        .run(Operation::StartTurn, input.clone())
        .await
        .unwrap();
    assert_eq!(
        log(),
        "login\nthread/start A\nturn A\nthread/resume A\nthread/resume A\nturn A\n"
    );
    session.close().await.unwrap();
    let next = adapter.open_session(&id, input.clone()).await.unwrap();
    // One that broke, or came in a backup file, starts anew, though Codex would resume it.
    let requested = log();
    let mut broken = input.clone();
    broken["providerThread"]["status"] = json!("error");
    let refused = next.run(Operation::ResumeThread, broken).await.unwrap_err();
    assert!(
        matches!(&refused, AdapterError::Failed(error) if error.code == RpcError::FAILED && error.data.is_none()),
        "{refused:?}"
    );
    assert_eq!(log(), requested);
    next.run(Operation::ResumeThread, input.clone())
        .await
        .unwrap();
    fs::write(&workspace, "B").unwrap();
    assert!(next.run(Operation::StartTurn, input.clone()).await.is_err());
    assert_eq!(log().matches("turn ").count(), 2);
    drop(settings);
    assert!(adapter.open_session(&id, input).await.is_err());
}
