use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tern_protocol::device::DevicePlatform;
use tern_server_store::settings::Settings;
use tern_server_wire::Answer;
use tokio::sync::Notify;

use super::*;

#[derive(Default)]
struct FakeHost {
    inventory: Mutex<Vec<Device>>,
    releases: Mutex<Vec<String>>,
    fail_release: Option<&'static str>,
    boot_started: Notify,
    block_boot: bool,
    block_stop: bool,
    stop_started: Notify,
    finish_stop: Notify,
    /// The languages set, each as it starts and as it is done.
    languages: Mutex<Vec<String>>,
    language_started: Notify,
    finish_language: Notify,
}

impl FakeHost {
    fn with_devices(ids: &[&str]) -> Self {
        Self {
            inventory: Mutex::new(
                ids.iter()
                    .map(|id| Device {
                        id: (*id).into(),
                        platform: DevicePlatform::Android,
                        name: (*id).into(),
                        version: "1".into(),
                        booted: false,
                        physical: false,
                    })
                    .collect(),
            ),
            ..Self::default()
        }
    }
}

impl DeviceHost for FakeHost {
    fn summary(&self) -> HostSummary {
        HostSummary {
            id: LOCAL_HOST_ID.into(),
            label: "Fake Android".into(),
            kind: HostKind::Local,
            platforms: vec![PlatformAvailability {
                platform: DevicePlatform::Android,
                available: true,
                reason: None,
            }],
            hub_installed: true,
            agent_device_installed: false,
            tools: None,
            tool_inspection_error: None,
        }
    }

    fn list(&self) -> HostTask<'_, Inventory> {
        Box::pin(async {
            Ok(Inventory {
                devices: self.inventory.lock().unwrap().clone(),
                ..Inventory::default()
            })
        })
    }

    fn boot<'a>(&'a self, device: &'a Device, root: Option<&'a str>) -> HostTask<'a, String> {
        Box::pin(async move {
            self.boot_started.notify_one();
            if self.block_boot {
                std::future::pending::<()>().await;
            }
            assert_eq!(root, Some("/fake-worktree"));
            let mut inventory = self.inventory.lock().unwrap();
            let device = inventory
                .iter_mut()
                .find(|entry| entry.id == device.id)
                .unwrap();
            device.id.push_str("-serial");
            device.booted = true;
            Ok(device.id.clone())
        })
    }

    fn release<'a>(&'a self, session: &'a Session) -> HostTask<'a, ()> {
        Box::pin(async move {
            self.releases
                .lock()
                .unwrap()
                .push(session.device_id.clone());
            if self.fail_release == Some(session.device_id.as_str()) {
                return Err(json!({ "_tag": "DeviceOperationError", "operation": "release" }));
            }
            Ok(())
        })
    }

    fn shutdown<'a>(&'a self, id: &'a str, _platform: DevicePlatform) -> HostTask<'a, ()> {
        Box::pin(async move {
            self.inventory
                .lock()
                .unwrap()
                .iter_mut()
                .find(|entry| entry.id == id)
                .unwrap()
                .booted = false;
            Ok(())
        })
    }

    fn detail<'a>(&'a self, _device: &'a Device) -> HostTask<'a, Detail> {
        Box::pin(async {
            Ok(Detail {
                settings: json!({ "appearance": "dark" }),
                foreground_app: Value::Null,
            })
        })
    }

    fn stop(&self) -> futures_util::future::BoxFuture<'_, ()> {
        Box::pin(async {
            if self.block_stop {
                self.stop_started.notify_one();
                self.finish_stop.notified().await;
            }
        })
    }

    fn action<'a>(&'a self, _device: &'a Device, action: &'a Value) -> HostTask<'a, ()> {
        Box::pin(async move {
            assert_eq!(action["url"], "https://example.test");
            Ok(())
        })
    }

    fn set_keyboard_language<'a>(
        &'a self,
        _device: &'a Device,
        language: &'a str,
        _known: &'a mut Keyboards,
    ) -> HostTask<'a, ()> {
        Box::pin(async move {
            self.languages.lock().unwrap().push(format!("{language}…"));
            self.language_started.notify_one();
            self.finish_language.notified().await;
            self.languages.lock().unwrap().push(language.to_owned());
            Ok(())
        })
    }
}

fn setup(host: Arc<FakeHost>) -> (tempfile::TempDir, Arc<DeviceService>) {
    let scratch = tempfile::tempdir().unwrap();
    let settings = Settings::open(scratch.path().join("settings.json"));
    (
        scratch,
        Arc::new(DeviceService::new(settings, [host as Arc<dyn DeviceHost>])),
    )
}

async fn call(service: &Arc<DeviceService>, method: &str, payload: Value) -> Value {
    let input = Request::decode(method, Some(payload)).unwrap();
    match service.call(input, Some("/fake-worktree")).await {
        Answer::Exit(Ok(value)) => value,
        other => panic!("{method}: {other:?}"),
    }
}

#[tokio::test]
async fn boot_uses_the_discovered_serial_and_publishes_each_revision() {
    let host = Arc::new(FakeHost::with_devices(&["phone"]));
    let (_scratch, service) = setup(host.clone());
    let (initial, mut stream) = service.subscribe();
    assert_eq!(initial["revision"], 0);

    call(&service, "device.configure", json!({ "enabled": true })).await;
    let opened = call(
        &service,
        "device.open",
        json!({
            "threadId": "thread", "platform": "android", "deviceId": "phone"
        }),
    )
    .await;
    assert_eq!(opened["deviceId"], "phone-serial");
    let (_, mut full) = service.subscribe();
    let end = service.state.wire()["revision"].as_u64().unwrap();
    let mut marked = false;
    for revision in 1..=end {
        let item = stream.next().await.unwrap();
        assert_eq!(item["revision"], revision);
        marked |= item["bootingDevices"][0]["id"] == "phone";
    }
    assert!(marked);
    let detail = call(
        &service,
        "device.action",
        json!({
            "deviceId": "phone-serial", "type": "openUrl", "url": " https://example.test "
        }),
    )
    .await;
    assert_eq!(detail["settings"]["appearance"], "dark");
    call(
        &service,
        "device.close",
        json!({
            "threadId": "thread", "shutdown": true,
        }),
    )
    .await;
    let first = full.next().await.unwrap();
    assert_eq!(first["revision"], end + 1);
    assert_eq!(service.state.wire()["sessions"], json!([]));
    assert!(!host.inventory.lock().unwrap()[0].booted);
}

#[tokio::test]
async fn cleanup_tries_all_devices_and_leaves_failed_claims_for_retry() {
    let host = Arc::new(FakeHost {
        fail_release: Some("a"),
        ..FakeHost::with_devices(&["a", "b"])
    });
    let (_scratch, service) = setup(host.clone());
    call(&service, "device.configure", json!({ "enabled": true })).await;
    for id in ["a", "b"] {
        call(
            &service,
            "device.open",
            json!({
                "threadId": "thread", "deviceId": id, "platform": "android", "boot": false
            }),
        )
        .await;
    }
    call(
        &service,
        "device.open",
        json!({
            "threadId": "another", "deviceId": "b", "platform": "android", "boot": false
        }),
    )
    .await;
    assert_eq!(
        service.close_thread("thread").await.unwrap_err()["operation"],
        "release"
    );
    assert_eq!(*host.releases.lock().unwrap(), ["a", "b"]);
    let claims = service.state.snapshot().sessions;
    assert_eq!(claims.len(), 2);
    assert_eq!(claims[0].device_id, "a");
    assert_eq!(claims[1].thread_id, "another");
    call(&service, "device.configure", json!({ "enabled": false })).await;
    assert!(service.state.snapshot().sessions.is_empty());
}

#[tokio::test]
async fn interrupted_boot_removes_its_marker_and_does_not_claim_the_device() {
    let host = Arc::new(FakeHost {
        block_boot: true,
        ..FakeHost::with_devices(&["phone"])
    });
    let (_scratch, service) = setup(host.clone());
    call(&service, "device.configure", json!({ "enabled": true })).await;
    let opening = tokio::spawn({
        let service = service.clone();
        async move {
            call(
                &service,
                "device.open",
                json!({
                    "threadId": "thread", "platform": "android", "deviceId": "phone"
                }),
            )
            .await
        }
    });
    host.boot_started.notified().await;
    assert_eq!(service.state.wire()["bootingDevices"][0]["id"], "phone");
    opening.abort();
    assert!(opening.await.unwrap_err().is_cancelled());
    assert_eq!(service.state.wire()["bootingDevices"], json!([]));
    assert_eq!(service.state.wire()["sessions"], json!([]));
}

#[tokio::test]
async fn committed_settings_finish_disabling_devices_after_a_disconnect() {
    let host = Arc::new(FakeHost {
        block_stop: true,
        ..FakeHost::with_devices(&["a"])
    });
    let (_scratch, service) = setup(host.clone());
    call(&service, "device.configure", json!({ "enabled": true })).await;
    let disabling = tokio::spawn({
        let service = service.clone();
        async move { call(&service, "device.configure", json!({ "enabled": false })).await }
    });
    host.stop_started.notified().await;
    disabling.abort();
    assert!(disabling.await.unwrap_err().is_cancelled());
    host.finish_stop.notify_one();
    // The next RPC waits for the committed settings change's host cleanup.
    let state = call(&service, "device.list", json!({})).await;
    assert_eq!(state["hostStatus"], "disabled");
    assert_eq!(state["devices"], json!([]));
}

#[tokio::test]
async fn languages_of_one_simulator_are_set_one_after_another() {
    let host = Arc::new(FakeHost::with_devices(&["phone", "emulator"]));
    host.inventory.lock().unwrap()[0].platform = DevicePlatform::Ios;
    let (_scratch, service) = setup(host.clone());
    call(&service, "device.configure", json!({ "enabled": true })).await;
    let set = |device: &str, language: &str| {
        let input = json!({ "deviceId": device, "type": "setKeyboardLanguage", "value": language });
        let input = Request::decode("device.action", Some(input)).unwrap();
        let service = service.clone();
        tokio::spawn(async move { service.call(input, None).await })
    };
    let korean = set("phone", "ko");
    host.language_started.notified().await;
    let english = set("phone", "en");
    // It waits for the one before it, which would else come last.
    let started = host.language_started.notified();
    assert!(
        tokio::time::timeout(Duration::from_millis(50), started)
            .await
            .is_err()
    );
    host.finish_language.notify_one();
    // The answer does not wait for the settings, which are dark here.
    let Answer::Exit(Ok(answer)) = korean.await.unwrap() else {
        panic!("the first language was not set");
    };
    assert_eq!(answer["settings"], json!({}));
    host.language_started.notified().await;
    host.finish_language.notify_one();
    assert!(matches!(english.await.unwrap(), Answer::Exit(Ok(_))));
    assert_eq!(*host.languages.lock().unwrap(), ["ko…", "ko", "en…", "en"]);

    // An emulator takes finished text.
    let refused = set("emulator", "ko").await.unwrap();
    assert!(matches!(
        refused,
        Answer::Exit(Err(error)) if error["_tag"] == "DeviceActionUnavailableError"
    ));
}

#[test]
fn the_device_boundary_rejects_invalid_optional_fields_and_actions() {
    for (method, input) in [
        ("device.close", json!({ "threadId": "   " })),
        ("device.list", json!({ "inspectOnly": "true" })),
        (
            "device.open",
            json!({ "threadId": "a", "deviceId": "b", "platform": "ios", "hostId": null }),
        ),
        (
            "device.action",
            json!({ "deviceId": "a", "type": "setLocation", "latitude": 91, "longitude": 0 }),
        ),
        (
            "device.action",
            json!({ "deviceId": "a", "type": "setKeyboardLanguage", "value": "../ko" }),
        ),
    ] {
        assert!(matches!(
            Request::decode(method, Some(input)),
            Err(Answer::Defect(_))
        ));
    }
}

#[tokio::test]
async fn saved_device_flags_apply_to_the_live_subscription() {
    let (_scratch, service) = setup(Arc::new(FakeHost::with_devices(&["phone"])));
    let watcher = tokio::spawn(service.clone().watch_device_settings());
    let (_, mut stream) = service.subscribe();

    service.settings.update(&json!({ "patch": {
        "enableDeviceSupport": true, "enableAgentDeviceAccess": true, "deviceOnboardingCompleted": true,
    }})).await.unwrap();
    tokio::time::timeout(PATIENCE, async {
        loop {
            let state = stream.next().await.unwrap();
            if state["devices"]
                .as_array()
                .is_some_and(|devices| !devices.is_empty())
            {
                assert_eq!(state["agentAccessEnabled"], true);
                assert_eq!(state["onboardingCompleted"], true);
                break;
            }
        }
    })
    .await
    .unwrap();

    service
        .settings
        .update(&json!({ "patch": {
            "enableDeviceSupport": false, "enableAgentDeviceAccess": false,
        }}))
        .await
        .unwrap();
    tokio::time::timeout(PATIENCE, async {
        loop {
            let state = stream.next().await.unwrap();
            if state["hostStatus"] == "disabled" {
                assert_eq!(state["agentAccessEnabled"], false);
                assert_eq!(state["devices"], json!([]));
                break;
            }
        }
    })
    .await
    .unwrap();
    watcher.abort();
}

/// Own mode hands the device service what the user's login shell set, such as the
/// `ANDROID_HOME` a profile exports, over tern-server's own environment.
#[tokio::test]
async fn the_local_host_looks_for_the_sdk_the_given_environment_names() {
    let scratch = tempfile::tempdir().unwrap();
    // An SDK with only the emulator, which the reason then names.
    let sdk = scratch.path().join("shell sdk");
    process::stand_in(&sdk.join("emulator/emulator"), "#!/bin/sh\n").unwrap();
    let settings = Settings::open(scratch.path().join("settings.json"));
    let service = DeviceService::local_with_environment(
        settings,
        scratch.path(),
        scratch.path(),
        [("ANDROID_HOME".to_owned(), sdk.display().to_string())],
    );
    let android = service.hosts[0]
        .0
        .platforms
        .iter()
        .find(|platform| platform.platform == DevicePlatform::Android)
        .unwrap();
    assert!(!android.available);
    let reason = android.reason.as_deref().unwrap();
    assert!(reason.contains(&sdk.display().to_string()), "{reason}");
}
