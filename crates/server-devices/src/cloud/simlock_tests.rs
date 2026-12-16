use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

use super::*;
use crate::cloud::fake::{Fake, json_response};
use crate::local::tools::AGENT_VERSION;

fn fake_cli(base: &Path) -> std::io::Result<(Processes, Cli)> {
    let install = base.join("tools/agent-device").join(AGENT_VERSION);
    let entry = install.join("node_modules/agent-device/bin/agent-device.mjs");
    std::fs::create_dir_all(install.join("node_modules/agent-device/bin"))?;
    std::fs::write(install.join(".install-complete"), AGENT_VERSION)?;
    std::fs::write(entry, "")?;
    let node = base.join("fake-node");
    std::fs::write(
        &node,
        r#"#!/bin/sh
shift
command="$1"
shift
file=
[ "$command" != screenshot ] || { file="$1"; shift; }
printf '%s %s\n' "$command" "$*" >> "$SIMLOCK_TEST_LOG"
session=
config=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --session) session="$2"; shift ;;
        --config) config="$2"; shift ;;
    esac
    shift
done
[ -z "${AGENT_DEVICE_DAEMON_AUTH_TOKEN:-}" ] || exit 4
[ -f "$config" ] || exit 5
case "$command" in
    open)
        dir="${config%/*}/remote-connections"
        mkdir -p "$dir"
        echo '{"leaseId":"active-lease"}' > "$dir/$session.json"
        ;;
    screenshot) printf '%s' "fake image" > "$file" ;;
esac
"#,
    )?;
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700))?;
    let mut processes = Processes::new(base);
    processes
        .env
        .insert("TERN_NODE".into(), node.into_os_string());
    processes.env.insert(
        "SIMLOCK_TEST_LOG".into(),
        base.join("cli.log").into_os_string(),
    );
    processes.env.insert(
        "AGENT_DEVICE_DAEMON_AUTH_TOKEN".into(),
        "unrelated-token".into(),
    );
    let cli = Cli::new(base, processes.clone());
    Ok((processes, cli))
}

#[tokio::test]
async fn simlock_opens_a_shared_lease_through_the_cli_and_routes_only_live_leases() {
    let temp = tempfile::tempdir().unwrap();
    let (processes, cli) = fake_cli(temp.path()).unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let fake = Fake::start({
        let requests = requests.clone();
        move |_, method, uri, headers, _| {
            assert_eq!(headers["authorization"], "Bearer test-gateway-token");
            requests.lock().unwrap().push((method, uri.path().to_owned()));
            json_response(match uri.path() {
                "/v1/catalog" => json!({"platforms":[
                    {"platform":"ios", "modelRuntimes":{"iPhone 16":["18.1"],"missing-worker":["18.1"]},
                     "modelWorkers":{"missing-worker":[]}},
                    {"platform":"android","modelRuntimes":{},"virtualDevices":false}
                ]}),
                "/v1/status" => json!({
                    "workers":[{"id":"connected","connection":"connected","drained":false}],
                    "devices":[
                        {"spec":{"platform":"android","model":"My Pixel","osVersion":"15"},"physical":true,"workerId":"connected","state":"ready"},
                        {"spec":{"platform":"ios","model":"Quarantined","osVersion":"18"},"physical":true,"state":"quarantined"}
                    ]
                }),
                "/v1/leases/active-lease" => json!({}),
                _ => panic!("unexpected Simlock request"),
            })
        }
    }).await;
    let host = SimlockHost::new(
        Config {
            id: "fake-simlock".into(),
            label: "Test Simlock".into(),
            gateway_url: fake.origin.clone(),
            agent_token: json!("test-gateway-token"),
            max_leases: 1,
            ..Config::default()
        }
        .validate()
        .unwrap(),
        temp.path(),
        processes,
        cli,
        tokio::sync::watch::channel(false).1,
    );
    let inventory = host.list().await.unwrap();
    assert_eq!(inventory.devices.len(), 2);
    let phone = inventory
        .devices
        .iter()
        .find(|entry| entry.physical)
        .unwrap();
    assert_eq!(phone.id, "simlock:android@15:My Pixel");
    let id = host.boot(phone, None).await.unwrap();
    assert!(host.boot(phone, None).await.is_err());
    assert_eq!(id, "active-lease");
    let lease = host.runtime.lease(&id).unwrap().unwrap();
    let log = std::fs::read_to_string(temp.path().join("cli.log")).unwrap();
    assert!(log.contains("open --platform android --device My Pixel --physical --os 15"));
    assert!(!log.contains("test-gateway-token"));
    let stat = std::fs::metadata(&lease.config_path).unwrap();
    assert_eq!(stat.permissions().mode() & 0o777, 0o600);
    assert_eq!(host.screenshot(&lease.device).await.unwrap(), "fake image");
    assert!(host.agent_binding(&id).await.unwrap().is_some());
    let stream = host
        .route(
            "/vendor/serve-sim/helper/active-lease/stream.avcc",
            &HubQuery::default(),
        )
        .unwrap();
    assert_eq!(stream.uri.path(), "/v1/leases/active-lease/stream");
    assert_eq!(stream.headers["authorization"], "Bearer test-gateway-token");
    let input = host
        .route("/vendor/serve-sim/helper/ws", &HubQuery::for_device(&id))
        .unwrap();
    assert_eq!(input.uri.path(), "/v1/leases/active-lease/input");
    assert!(
        host.route(
            "/vendor/serve-sim/helper/ws",
            &HubQuery::for_device("other")
        )
        .is_none()
    );
    host.shutdown(&id, DevicePlatform::Android).await.unwrap();
    assert!(host.runtime.lease(&id).unwrap().is_none());
    assert!(host.agent_binding(&id).await.unwrap().is_none());
    assert!(
        requests
            .lock()
            .unwrap()
            .contains(&(Method::DELETE, "/v1/leases/active-lease".into()))
    );
}

#[tokio::test]
async fn leased_token_environment_is_scoped_to_the_configured_gateway() {
    let temp = tempfile::tempdir().unwrap();
    let (mut processes, cli) = fake_cli(temp.path()).unwrap();
    processes.env.insert(
        "AGENT_DEVICE_DAEMON_BASE_URL".into(),
        "https://local.invalid/v1/agent-device/".into(),
    );
    let host = |gateway: &str| {
        SimlockHost::new(
            Config {
                id: "simlock".into(),
                label: "Simlock".into(),
                gateway_url: gateway.into(),
                ..Config::default()
            }
            .validate()
            .unwrap(),
            temp.path(),
            processes.clone(),
            cli.clone(),
            tokio::sync::watch::channel(false).1,
        )
    };
    assert!(host("https://other.invalid").endpoint().await.is_err());
    assert!(host("https://local.invalid").endpoint().await.is_ok());
}

#[tokio::test]
async fn interrupted_leases_are_not_treated_as_released() {
    let temp = tempfile::tempdir().unwrap();
    let (processes, cli) = fake_cli(temp.path()).unwrap();
    let host = SimlockHost::new(
        Config {
            id: "fake".into(),
            label: "Fake".into(),
            gateway_url: "https://fake.invalid".into(),
            ..Config::default()
        }
        .validate()
        .unwrap(),
        temp.path(),
        processes,
        cli,
        tokio::sync::watch::channel(false).1,
    );
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = host.runtime.leases.write().unwrap();
        panic!("interrupted lease update");
    }));
    assert!(
        host.shutdown("missing", DevicePlatform::Android)
            .await
            .is_err()
    );
    assert!(host.agent_binding("missing").await.is_err());
    assert!(host.list().await.is_err());
    host.stop().await;
}
