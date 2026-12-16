use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::timeout;

use super::{DeviceHost, DeviceService, Fixture, Registry, Settings, SshHost};
use crate::ssh::{Probe, SUMMARY_FAILURE};
use crate::{DevicePlatform, HostKind, HostStatus, Session};

fn poison(host: &SshHost, interrupt: impl FnOnce()) {
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let Ok(mut summary) = host.inner.summary.lock() else {
                return;
            };
            summary.id = "partial".into();
            summary.label = "partial".into();
            summary.hub_installed = true;
            interrupt();
        }))
        .is_err()
    );
    assert!(host.inner.summary.is_poisoned());
}

fn unavailable(error: Value) {
    assert_eq!(
        error,
        json!({
            "_tag": "DeviceHostUnavailableError", "hostId": "remote",
            "hostLabel": "Fake remote", "reason": SUMMARY_FAILURE,
        })
    );
}

#[tokio::test]
async fn failed_read_and_publication_stop_waiters_before_ssh() {
    let fixture = Fixture::new().unwrap();
    let host = SshHost::new(fixture.connection("remote"), Arc::new(|_, _| {}));
    let connection = host.inner.connection.lock().await;
    let agent = host.inner.agent.lock().await;
    let mut ready = host.ensure_ready(&|_, _| panic!("unexpected phase"));
    let mut binding = host.agent_binding("emulator");
    assert!(
        ready
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
            .is_pending()
    );
    assert!(
        binding
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
            .is_pending()
    );
    poison(&host, || panic!("interrupted publication"));
    drop(connection);
    drop(agent);

    timeout(Duration::from_secs(2), async {
        unavailable(ready.await.unwrap_err());
        unavailable(binding.await.err().unwrap());
        unavailable(host.inspect().await.err().unwrap());
        unavailable(
            host.platform_availability(DevicePlatform::Android)
                .await
                .err()
                .unwrap(),
        );
        unavailable(host.inner.connect().await.err().unwrap());
        let probe = Probe {
            node_path: "/fake/node".into(),
            platforms: vec![],
            tools: None,
        };
        unavailable(host.inner.publish_probe(&probe, true).err().unwrap());
        let summary = host.summary();
        assert_eq!(summary.id, "remote");
        assert_eq!(summary.label, "Fake remote");
        assert!(summary.kind == HostKind::Ssh);
        assert_eq!(
            summary.tool_inspection_error.as_deref(),
            Some(SUMMARY_FAILURE)
        );
        assert!(!summary.hub_installed);
        assert!(host.inner.summary.is_poisoned());
        assert!(fixture.records().unwrap().is_empty());
    })
    .await
    .unwrap();

    let replacement = SshHost::new(fixture.connection("remote"), Arc::new(|_, _| {}));
    let fresh = timeout(Duration::from_secs(5), replacement.inspect())
        .await
        .unwrap()
        .unwrap();
    assert!(fresh.hub_installed && fresh.tools.is_some());
    assert!(fresh.tool_inspection_error.is_none());
}

#[tokio::test]
async fn failed_summary_blocks_agent_and_inventory_and_survives_reconciliation() {
    timeout(Duration::from_secs(12), async {
        let fixture = Fixture::new().unwrap();
        let path = fixture.base().join("settings.json");
        let mut config = json!({
            "enableDeviceSupport": true, "enableAgentDeviceAccess": true,
            "deviceHosts": [{"id":"remote","target":"remote","label":"Fake remote"}],
        });
        std::fs::write(&path, config.to_string()).unwrap();
        let settings = Settings::open(&path);
        let mut service = DeviceService::new(settings.clone(), []);
        service.registry = Some(Registry::new(fixture.base(), fixture.processes.clone()));
        service.sync_config().await.unwrap();
        let registry = service.registry.as_ref().unwrap();
        let host = registry.ssh("remote").unwrap().unwrap();
        service.inspect().await.unwrap();
        let healthy = host.summary();
        assert!(healthy.hub_installed);
        service.state.publish(|state| {
            state.hosts[0].tool_inspection_error = Some("ordinary inspection failure".into());
        });
        assert!(service.host("remote").is_ok());
        host.ensure_ready(&|_, _| {}).await.unwrap();
        service.refresh(&healthy, host.as_ref()).await.unwrap();
        let mut listed = host.list().await.unwrap();
        listed.ends_devices = true;
        listed.devices.clear();
        service.state.publish(|state| {
            state.sessions.push(Session {
                thread_id: "thread".into(),
                host_id: "remote".into(),
                device_id: "emulator-5554".into(),
                platform: DevicePlatform::Android,
                opened_at: "now".into(),
            });
        });
        poison(&host, || panic!("interrupted publication"));
        unavailable(
            service
                .publish_inventory(&healthy, host.summary(), listed)
                .unwrap_err(),
        );
        let state = service.state.snapshot();
        assert!(state.host_statuses["remote"].status == HostStatus::Failed);
        assert_eq!(state.sessions.len(), 1);
        assert_eq!(state.devices.len(), 1);
        let before = fixture.records().unwrap().len();
        unavailable(service.agent_ready("remote").await.unwrap_err());
        service.inspect().await.unwrap();
        assert_eq!(fixture.records().unwrap().len(), before);
        assert_eq!(
            service.state.snapshot().hosts[0]
                .tool_inspection_error
                .as_deref(),
            Some(SUMMARY_FAILURE)
        );

        // A settings edit must not restore the previous healthy snapshot.
        service.state.publish(|state| {
            state.hosts[0] = healthy;
            state.host_statuses.get_mut("remote").unwrap().status = HostStatus::Ready;
        });
        config["deviceHosts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"other","target":"other","label":"Other"}));
        std::fs::write(&path, config.to_string()).unwrap();
        settings.reload();
        service.sync_config().await.unwrap();
        let state = service.state.snapshot();
        assert!(state.host_statuses["remote"].status == HostStatus::Failed);
        assert_eq!(
            state.hosts[0].tool_inspection_error.as_deref(),
            Some(SUMMARY_FAILURE)
        );
        assert!(!state.hosts[0].hub_installed);
        assert_eq!(state.sessions.len(), 1);
        assert!(service.host("other").is_ok());
        assert!(state.hosts[1].tool_inspection_error.is_none());
        host.stop().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn supervisor_reports_failure_and_stops_without_reconnecting() {
    let fixture = Fixture::new().unwrap();
    let (report, mut reports) = tokio::sync::mpsc::unbounded_channel();
    let host = SshHost::new(
        fixture.connection("remote"),
        Arc::new(move |status, detail| report.send((status, detail)).unwrap()),
    );
    host.inner.connection.lock().await.activated = true;
    poison(&host, || panic!("interrupted publication"));
    timeout(
        Duration::from_secs(3),
        crate::ssh::Inner::supervise(Arc::downgrade(&host.inner), 0),
    )
    .await
    .unwrap();
    let (status, detail) = reports.try_recv().unwrap();
    assert!(status == HostStatus::Failed);
    assert_eq!(detail.as_deref(), Some(SUMMARY_FAILURE));
    assert!(reports.try_recv().is_err());
    assert!(fixture.records().unwrap().is_empty());
}
