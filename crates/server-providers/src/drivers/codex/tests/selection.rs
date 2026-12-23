//! The stand-in app-server asks the real private broker on each turn.
//! Record only the account a known synthetic token represents.
use super::*;
use tern_server_codex::provider::oauth::{Registration, RegistrationStore};
use tern_server_codex::{CodexAdapter, CodexHost};
use tern_server_provider::adapter::Operation;
use tern_server_provider::{AdapterError, ProviderAdapter, ids};
use tern_server_wire::encoding::base64url_encode;

const APP: &str = r#"#!/usr/bin/env python3
import sys, os, json, socket
from pathlib import Path
if sys.argv[1] == "--version":
    print("codex-cli 0.166.0")
    sys.exit()
if "--help" in sys.argv:
    sys.exit()
root=Path(__file__).parent
config=next(a for a in sys.argv if a.startswith('model_providers.'))
_,endpoint,instance,environment,selector=json.JSONDecoder().raw_decode(config.split('args=',1)[1])[0]
def ask(request):
    if os.name=="nt":
        with open(endpoint,"r+b",buffering=0) as pipe:
            pipe.write(request)
            try: return pipe.readline()
            except OSError: return b""
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(3)
        s.connect(endpoint)
        s.sendall(request)
        return s.makefile().readline()
def account():
    request=dict(version=1,instanceId=instance,environmentId=environment,profileKey=selector)
    answer=ask((json.dumps(request)+'\n').encode())
    if not answer: return "denied"
    return {"fake-a":"subject-a","fake-b":"subject-b"}[json.loads(answer)["token"]]
def log(line):
    with (root/"requests").open("a",newline="\n") as out: print(line,file=out)
def emit(**data): print(json.dumps(data),flush=True)
for line in sys.stdin:
    msg=json.loads(line)
    if "id" not in msg: continue
    method=msg['method']
    result={}
    if method=='initialize': result=dict(userAgent="codex_cli_rs/0.166.0 (fake)",codexHome=os.environ["CODEX_HOME"])
    elif method in ('thread/start','thread/resume'):
        result=dict(thread=dict(id="native"))
        if method=='thread/resume': log("resume "+account())
    elif method=='thread/unsubscribe':
        log("close "+account())
        result=dict(status="notLoaded")
    elif method=='turn/start':
        log("start "+account())
        result=dict(turn=dict(id="turn",status="inProgress"))
    elif method=='turn/steer': log("retry "+account())
    elif method=='account/read': result=dict(account=None,requiresOpenaiAuth=False)
    elif method in ('model/list','skills/list'): result=dict(data=[])
    elif method=='config/read': result=dict(config={})
    emit(id=msg["id"],result=result)
    if method=="turn/steer":
        emit(method="turn/completed",params=dict(threadId="native",turn=dict(id="turn",status="completed")))
"#;

async fn accounts(fixture: &Fixture) {
    let dir = tern_server_store::secrets::dir(&fixture.host.state_dir);
    let registrations = RegistrationStore::new(dir.clone(), "work");
    let mut saved = Saved::default();
    for suffix in ["a", "b"] {
        let client = format!("oaiapp_{suffix}");
        let subject = format!("subject-{suffix}");
        let issuer = "https://auth.openai.com";
        let claims = json!({"iss":issuer,"aud":client,"sub":subject});
        let payload = base64url_encode(claims.to_string().as_bytes());
        registrations
            .save(Registration {
                client_id: client.clone(),
                subject: Some(subject.clone()),
                email: Some(Some("shared@example.test".into())),
                sharing_enabled: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        saved.sessions.push(Record {
            client_id: client,
            subject,
            access_token: format!("fake-{suffix}"),
            refresh_token: None,
            issuer: Some(issuer.into()),
            id_token: Some(format!("fixture.{payload}.fixture")),
            ..record(REQUIRED_SCOPE)
        });
    }
    saved.active_client_id = Some("oaiapp_a".into());
    Store::new(dir, "work").write(&saved).await.unwrap();
}

struct NoRelease;
impl crate::auth::Sessions for NoRelease {
    fn release(
        &self,
        _: Vec<String>,
    ) -> futures_util::future::BoxFuture<'static, Result<(), crate::auth::SessionsError>> {
        panic!("manual selection must preserve running turns")
    }
}

#[tokio::test]
async fn the_first_turn_after_selection_uses_the_new_registration() {
    let fixture = Fixture::with_settings(&json!({"providerInstances":{
        "work":{"driver":"codex","enabled":true,"config":{"setupMode":"managed"}}
    }}));
    tern_server_stand_ins::write(&fixture.bin, "codex", APP).unwrap();
    accounts(&fixture).await;
    let url = serve(json!({"models":[{"slug":"fake","display_name":"Fake","visibility":"list"}]}));
    let driver = fixture.driver(&url);
    let registry = crate::Registry::new(fixture.host.clone(), vec![driver]);
    registry.start().await;
    let instance = registry.instance("work").unwrap();
    let service = crate::auth::AuthService::new(registry.clone(), Arc::new(NoRelease));
    let select = |method: &str| json!({"instanceId":"work","methodId":method});
    let codex = codex_instance(&instance).unwrap();
    let (sink, mut events) = tokio::sync::mpsc::channel(128);
    let (start, release) = (instance.clone(), instance.clone());
    let adapter = CodexAdapter::new(
        CodexHost {
            instance: Arc::new(|_| Some(json!({"config":{"setupMode":"managed"}}))),
            environment: fixture.host.environment.clone(),
            version: "1".into(),
            prepare_existing: Arc::new(|_| Box::pin(async { Err(AdapterError::Closed) })),
            resolve_attachment: Arc::new(|_| None),
            prepare_managed: Arc::new(move |_, lease| {
                let prepared = codex_instance(&start).unwrap().prepare_managed(lease);
                Box::pin(async move { prepared.await.map_err(|_| AdapterError::Closed) })
            }),
            release_managed: Arc::new(move |lease| {
                codex_instance(&release).unwrap().release_managed(&lease)
            }),
            publish_account: Arc::new(|_, _| {}),
            skill_roots: Vec::new(),
            hooks_root: None,
        },
        sink,
    );
    let mut input = json!({"providerSessionId":"session","threadId":"thread","runtimePolicy":{"cwd":fixture.root,"runtimeMode":"auto"},"modelSelection":{"model":"fake"},"message":{"text":"fixture"},"runId":"run","attemptId":"attempt","rootNodeId":"root","runOrdinal":1,"providerTurnOrdinal":1});
    let session = adapter.open_session("work", input.clone()).await.unwrap();
    input["providerThread"] = session
        .run(Operation::EnsureThread, input.clone())
        .await
        .unwrap();
    session
        .run(Operation::StartTurn, input.clone())
        .await
        .unwrap();
    for method in [
        "chatgpt",
        "chatgpt-change-account",
        "oaiapp_b",
        "chatgpt-profile:oaiapp_missing",
    ] {
        assert!(
            service
                .select_account(&select(method), "owner")
                .await
                .is_err()
        );
    }
    let flow = instance.auth().unwrap();
    flow.refresh_methods().await;
    assert_eq!(flow.current()["accounts"][1]["active"], true);
    let reply = service
        .select_account(&select("chatgpt-profile:oaiapp_b"), "owner")
        .await
        .unwrap();
    assert_eq!(reply["accounts"][0]["active"], true);
    assert_eq!(flow.current()["accounts"][0]["active"], true);
    assert_eq!(flow.current()["accounts"][1]["active"], false);
    assert_eq!(instance.snapshot().get()["auth"]["profileId"], "oaiapp_b");
    input["providerTurnId"] = json!(ids::provider_turn("codex", "turn"));
    session
        .run(Operation::SteerTurn, input.clone())
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap();
    let mut unrelated = input.clone();
    unrelated["providerThread"]["nativeThreadRef"]["nativeId"] = json!("other");
    assert!(session.run(Operation::StartTurn, unrelated).await.is_err());
    session
        .run(Operation::StartTurn, input.clone())
        .await
        .unwrap();
    assert_eq!(
        fixture.log("requests"),
        "start subject-a\nretry subject-a\nclose denied\nresume subject-b\nstart subject-b\n"
    );
    session.close().await.unwrap();
    drop(session);
    // A fresh runtime has no cached process to identify its account.
    input["providerSessionId"] = json!("reconnected");
    let fresh = adapter.open_session("work", input.clone()).await.unwrap();
    fresh
        .run(Operation::ResumeThread, input.clone())
        .await
        .unwrap();
    fresh
        .run(Operation::StartTurn, input.clone())
        .await
        .unwrap();
    assert!(
        fixture
            .log("requests")
            .ends_with("resume subject-b\nstart subject-b\n")
    );
    // Retire B while its turn is still running. Signing out A must
    // revoke that old B launch even though its registration remains.
    codex.select_account("oaiapp_a").await.unwrap();
    instance
        .auth()
        .unwrap()
        .logout(Box::pin(async { Ok(()) }))
        .await
        .unwrap();
    assert!(matches!(
        fresh.run(Operation::SteerTurn, input).await,
        Err(AdapterError::Closed)
    ));
    assert!(codex.prepare_managed("codex-99").await.is_err());
    registry.close();
}

#[tokio::test]
async fn logout_during_catalog_discovery_invalidates_selection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let fixture = Fixture::new();
    accounts(&fixture).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let driver = fixture.driver(&format!(
        "http://{}/v1/models",
        listener.local_addr().unwrap()
    ));
    let instance = fixture
        .create(&driver, "work", json!({"setupMode":"managed"}))
        .await;
    let codex = codex_instance(&instance).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let delayed = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            assert!(String::from_utf8(request).unwrap().contains("fake-b"));
            instance
                .auth()
                .unwrap()
                .logout(Box::pin(async { Ok(()) }))
                .await
                .unwrap();
            let body =
                json!({"models":[{"slug":"fake","display_name":"Fake","visibility":"list"}]})
                    .to_string();
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        };
        let (result, ()) = tokio::join!(codex.select_account("oaiapp_b"), delayed);
        assert!(result.is_err());
        assert!(codex.prepare_managed("codex-90").await.is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn account_selection_lists_the_active_registration_without_sign_in_hints() {
    let fixture = Fixture::new();
    accounts(&fixture).await;
    let driver = fixture.driver("http://127.0.0.1:1/models");
    let instance = fixture
        .create(&driver, "work", json!({"setupMode":"managed"}))
        .await;
    let flow = instance.auth().unwrap();
    flow.refresh_methods().await;
    let state = flow.current();
    let list = state["accounts"].as_array().expect("managed accounts");
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["methodId"], "chatgpt-profile:oaiapp_b");
    assert_eq!(list[0]["active"], false);
    assert_eq!(list[1]["active"], true);
    assert_eq!(list[0]["canSelect"], true);
    for account in list {
        assert_eq!(account.as_object().unwrap().len(), 4);
        assert!(account["displayName"].is_string());
    }
    assert_ne!(list[0]["displayName"], list[1]["displayName"]);
    assert!(list.iter().all(|a| {
        a["displayName"]
            .as_str()
            .unwrap()
            .contains("shared@example.test")
    }));
    let codex = codex_instance(&instance).unwrap();
    assert!(
        codex
            .select_method("chatgpt-profile:oaiapp_b")
            .await
            .is_err()
    );
    assert_eq!(flow.current()["accounts"], state["accounts"]);
    let dir = tern_server_store::secrets::dir(&fixture.host.state_dir);
    let registrations = RegistrationStore::new(dir, "work");
    for index in 0..30 {
        registrations
            .save(Registration {
                client_id: format!("oaiapp_extra{index}"),
                ..Default::default()
            })
            .await
            .unwrap();
    }
    flow.refresh_methods().await;
    let full = flow.current();
    assert_eq!(full["methods"].as_array().unwrap().len(), 32);
    assert_eq!(full["accounts"][0]["canSelect"], false);
    assert_eq!(full["accounts"][30], list[0]);
    assert_eq!(full["accounts"][31], list[1]);
    flow.logout(Box::pin(async { Ok(()) })).await.unwrap();
    assert!(
        flow.current()["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["active"] == false)
    );
}
