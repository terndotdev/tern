use std::sync::{Arc, Mutex};

use hyper::StatusCode;

use super::*;
use crate::cloud::fake::{Fake, json_response};

fn config() -> Config {
    Config {
        id: "fake-expo".into(),
        label: "Test Expo".into(),
        app_id: Some("test-app".into()),
        access_token: json!("fake-account-token"),
        max_concurrent_sessions: 1,
        ..Config::default()
    }
    .validate()
    .unwrap()
}

#[tokio::test]
async fn open_routes_preview_and_releases_the_agent_session_and_billing() {
    let temp = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let ledger = temp.path().join("device/eas/fake-expo.json");
    let fake = Fake::start({
        let requests = requests.clone();
        let ledger = ledger.clone();
        move |origin, method, uri, headers, value| {
            let auth = headers["authorization"].to_str().unwrap();
            let data = match uri.path() {
                "/vendor/serve-emu/api" => {
                    assert_eq!(auth, "Bearer fake-preview-token");
                    json!({"serial": "emu-remote"})
                }
                "/vendor/serve-emu/api/screenshot" => {
                    assert_eq!(method, Method::POST);
                    assert_eq!(auth, "Bearer fake-preview-token");
                    assert_eq!(uri.query(), Some("device=emu-remote"));
                    return (StatusCode::OK, Bytes::from_static(b"fake image"));
                }
                "/agent/rpc" => {
                    assert_eq!(auth, "Bearer fake-agent-token");
                    assert_eq!(value["params"]["command"], "close");
                    assert_eq!(value["params"]["session"], value["id"]);
                    assert!(value["id"].as_str().unwrap().starts_with("tern-"));
                    json!({"jsonrpc":"2.0","id":value["id"],"error":{"data":{"code":"SESSION_NOT_FOUND"}}})
                }
                "/graphql" => {
                    assert_eq!(auth, "Bearer fake-account-token");
                    let query = value["query"].as_str().unwrap();
                    requests.lock().unwrap().push(query.to_owned());
                    let data = match query {
                        CREATE => {
                            let input = &value["variables"]["input"];
                            assert_eq!(input["type"], "AGENT_DEVICE");
                            assert_eq!(input["maxRunTimeMinutes"], 30);
                            assert_eq!(input["maxIdleTimeMinutes"], 10);
                            assert_eq!(input["platform"], "ANDROID");
                            let record = &read_json(&ledger, 16_384).unwrap()[0];
                            assert_eq!(input["name"], record["name"]);
                            assert!(input["name"].as_str().unwrap().starts_with("tern · "));
                            assert!(record.get("sessionId").is_none());
                            json!({"deviceRunSession":{"createDeviceRunSession":{"id":"session-1"}}})
                        }
                        SESSION => json!({"deviceRunSessions":{"byId": {
                            "id": "session-1", "status": "IN_PROGRESS", "remoteConfig": {
                                "previewApiUrl": origin, "webPreviewToken": "fake-preview-token",
                                "agentDeviceRemoteSessionUrl": format!("{origin}/agent"),
                                "agentDeviceRemoteSessionToken": "fake-agent-token"
                            }
                        }}}),
                        STOP => json!({"deviceRunSession":{"ensureDeviceRunSessionStopped":{"id":"session-1","status":"STOPPED"}}}),
                        _ => panic!("unexpected Expo operation"),
                    };
                    json!({"data": data})
                }
                _ => panic!("unexpected request"),
            };
            json_response(data)
        }
    }).await;
    let mut host = EasHost::new(
        config(),
        temp.path(),
        Processes::new(temp.path()),
        tokio::sync::watch::channel(false).1,
    );
    host.api = format!("{}/graphql", fake.origin).parse().unwrap();
    let device = EasHost::catalog(DevicePlatform::Android, None);
    assert_eq!(host.boot(&device, None).await.unwrap(), "session-1");
    assert!(host.boot(&device, None).await.is_err());
    let ledger_bytes = std::fs::read_to_string(ledger).unwrap();
    assert!(ledger_bytes.contains("session-1"));
    assert!(!ledger_bytes.contains("token"));
    let route = host
        .route("/vendor/serve-emu/api", &HubQuery::for_device("session-1"))
        .unwrap();
    assert_eq!(route.uri.query(), Some("device=emu-remote"));
    assert_eq!(route.protocols, ["serve-emu.token.fake-preview-token"]);
    assert!(route.headers["authorization"].is_sensitive());
    assert!(
        host.route("/vendor/serve-sim/api", &HubQuery::for_device("session-1"))
            .is_none()
    );
    assert!(
        host.route("/vendor/serve-emu/api", &HubQuery::for_device("unowned"))
            .is_none()
    );

    let inventory = host.list().await.unwrap();
    let running = inventory.devices.iter().find(|entry| entry.booted).unwrap();
    assert_eq!(host.screenshot(running).await.unwrap(), "fake image");
    assert!(host.agent_binding(&running.id).await.unwrap().is_some());
    host.release(&Session {
        thread_id: "test-thread".into(),
        host_id: host.config.id.clone(),
        device_id: "session-1".into(),
        platform: DevicePlatform::Android,
        opened_at: String::new(),
    })
    .await
    .unwrap();
    host.shutdown("session-1", DevicePlatform::Android)
        .await
        .unwrap();
    assert!(!host.ledger.exists());
    assert!(host.running("session-1").unwrap().is_none());
    assert_eq!(*requests.lock().unwrap(), [CREATE, SESSION, STOP]);
}

#[tokio::test]
async fn unresolved_create_is_reaped_after_restart_by_exact_owned_name() {
    let temp = tempfile::tempdir().unwrap();
    let name = Arc::new(Mutex::new(None::<String>));
    let fake = Fake::start(move |_, _, _, _, request| {
        let query = request["query"].as_str().unwrap();
        let data = match query {
            CREATE => {
                *name.lock().unwrap() = Some(request["variables"]["input"]["name"].as_str().unwrap().to_owned());
                return (StatusCode::BAD_GATEWAY, Bytes::new());
            }
            ACTIVE => {
                assert_eq!(request["variables"]["appId"], "test-app");
                json!({"app":{"byId":{"deviceRunSessionsPaginated":{"edges":[
                    {"node":{"id":"owned","name":*name.lock().unwrap()}},
                    {"node":{"id":"other","name":"another session"}}
                ]}}}})
            }
            STOP => {
                assert_eq!(request["variables"]["id"], "owned");
                json!({"deviceRunSession":{"ensureDeviceRunSessionStopped":{"id":"owned","status":"STOPPED"}}})
            }
            _ => panic!("unexpected Expo operation"),
        };
        json_response(json!({"data":data}))
    }).await;
    let api: Uri = format!("{}/graphql", fake.origin).parse().unwrap();
    let mut host = EasHost::new(
        config(),
        temp.path(),
        Processes::new(temp.path()),
        tokio::sync::watch::channel(false).1,
    );
    host.api = api.clone();
    let device = EasHost::catalog(DevicePlatform::Ios, None);
    assert!(host.boot(&device, None).await.is_err());
    assert!(host.ledger.exists());
    let mut replacement = EasHost::new(
        config(),
        temp.path(),
        Processes::new(temp.path()),
        tokio::sync::watch::channel(false).1,
    );
    replacement.api = api;
    replacement.list().await.unwrap();
    assert!(!replacement.ledger.exists());
}

#[tokio::test]
async fn poisoned_sessions_never_clear_the_ledger_or_confirm_a_stop() {
    let temp = tempfile::tempdir().unwrap();
    let host = EasHost::new(
        config(),
        temp.path(),
        Processes::new(temp.path()),
        tokio::sync::watch::channel(false).1,
    );
    std::fs::create_dir_all(host.ledger.parent().unwrap()).unwrap();
    std::fs::write(&host.ledger, b"saved").unwrap();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = host.running.write().unwrap();
        panic!("interrupted session update");
    }));
    assert!(host.list().await.is_err());
    assert!(
        host.shutdown("missing", DevicePlatform::Android)
            .await
            .is_err()
    );
    assert!(host.agent_binding("missing").await.is_err());
    host.stop().await;
    assert_eq!(std::fs::read(host.ledger).unwrap(), b"saved");
}

#[tokio::test]
async fn release_rejects_malformed_and_unrelated_agent_replies_before_retry() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let step = AtomicUsize::new(0);
    let fake = Fake::start(
        move |_, _, _, _, request| match step.fetch_add(1, Ordering::Relaxed) {
            0 => (StatusCode::OK, Bytes::from_static(b"{")),
            1 => json_response(json!({"jsonrpc":"2.0","id":"wrong","result":{"ok":true}})),
            2 => json_response(
                json!({"jsonrpc":"2.0","id":request["id"],"result":{"ok":true},"error":{"code":1}}),
            ),
            _ => json_response(json!({"jsonrpc":"2.0","id":request["id"],"result":{"ok":true}})),
        },
    )
    .await;
    let endpoint = Endpoint::new(&fake.origin, "fake-token", false).unwrap();
    let http = Http::default();
    let session = Session {
        thread_id: "thread".into(),
        host_id: "fake".into(),
        device_id: "phone".into(),
        platform: DevicePlatform::Android,
        opened_at: String::new(),
    };
    for _ in 0..3 {
        assert!(release(&http, &endpoint, &session).await.is_err());
    }
    release(&http, &endpoint, &session).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let disconnected = Endpoint::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        "fake-token",
        false,
    )
    .unwrap();
    let worker = tokio::spawn(async move {
        drop(listener.accept().await.unwrap());
    });
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            release(&http, &disconnected, &session)
        )
        .await
        .unwrap()
        .is_err()
    );
    worker.await.unwrap();
    release(&http, &endpoint, &session).await.unwrap();
}
