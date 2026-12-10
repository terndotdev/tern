//! Own mode's native device service against upstream, with devices turned off so neither side
//! installs a tool, starts a hub or reaches a simulator: the `device.*` answers and the device
//! state stream, a settings write through `device.configure`, the hub proxy's refusals and its
//! answer while no hub runs, and an archive whose cleanup releases the thread's devices.
//!
//! Own mode gets upstream's database, session signing key and environment id, so one session
//! token works on both. Every home's shell profiles pin `PATH`. Run it with an installed
//! upstream checkout and Node:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> TERN_HARNESS_DIR=<scratch dir> \
//!   cargo test -p tern-server --test own_devices -- --ignored differential --nocapture
//! ```

mod harness;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};

use harness::*;

const PROFILES: &[&str] = &[
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
    ".bash_profile",
    ".profile",
    ".bashrc",
];

/// A scratch home whose shell profiles keep `PATH` to `path`.
fn pinned_home(home: &Path, path: &str) {
    std::fs::create_dir_all(home).unwrap();
    for profile in PROFILES {
        std::fs::write(home.join(profile), format!("export PATH='{path}'\n")).unwrap();
    }
}

/// The device calls, in order. None turns devices on.
fn script() -> Vec<(&'static str, &'static str, Value)> {
    vec![
        ("inspect", "device.list", json!({ "inspectOnly": true })),
        ("list", "device.list", json!({})),
        (
            "retry unknown host",
            "device.list",
            json!({ "retryHostId": "nowhere" }),
        ),
        (
            "configure onboarding",
            "device.configure",
            json!({ "onboardingCompleted": true }),
        ),
        (
            "configure agent access",
            "device.configure",
            json!({ "agentAccessEnabled": true }),
        ),
        ("list after", "device.list", json!({})),
        (
            "close a thread's devices",
            "device.close",
            json!({ "threadId": "t-a" }),
        ),
        (
            "open while off",
            "device.open",
            json!({ "threadId": "t-a", "deviceId": "d", "platform": "ios" }),
        ),
        (
            "detail while off",
            "device.detail",
            json!({ "deviceId": "d" }),
        ),
        (
            "action while off",
            "device.action",
            json!({ "deviceId": "d", "type": "shake" }),
        ),
        (
            "shutdown while off",
            "device.shutdown",
            json!({ "deviceId": "d", "platform": "android" }),
        ),
    ]
}

/// Answers that name where each server keeps its files, and trace ids, made comparable.
fn comparable(value: &Value, roots: &[&Path]) -> Value {
    let mut text = value.to_string();
    for root in roots {
        text = text.replace(&root.display().to_string(), "<root>");
    }
    let mut value: Value = serde_json::from_str(&text).unwrap();
    if let Some(object) = value.as_object_mut() {
        object.remove("traceId");
    }
    if homebrew_android_sdk() {
        mask_android(&mut value);
    }
    value
}

/// Whether this Mac has the SDK Homebrew's `android-commandlinetools` installs. tern finds it and
/// upstream does not look there, so the two servers' Android availability differs by design.
fn homebrew_android_sdk() -> bool {
    cfg!(target_os = "macos")
        && ["/opt/homebrew", "/usr/local"].iter().any(|prefix| {
            let sdk = Path::new(prefix).join("share/android-commandlinetools");
            sdk.join("platform-tools/adb").exists() || sdk.join("emulator/emulator").exists()
        })
}

/// Every host's Android availability, replaced with one placeholder.
fn mask_android(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if let Some(Value::Array(platforms)) = object.get_mut("platforms") {
                for platform in platforms
                    .iter_mut()
                    .filter(|platform| platform["platform"] == "android")
                {
                    *platform = json!({ "platform": "android", "homebrewSdk": true });
                }
            }
            object.values_mut().for_each(mask_android);
        }
        Value::Array(items) => items.iter_mut().for_each(mask_android),
        _ => {}
    }
}

async fn http(port: u16, method: &str, path: &str, token: Option<&str>) -> (u16, Value) {
    let client: hyper_util::client::legacy::Client<_, http_body_util::Empty<bytes::Bytes>> =
        hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
            .build_http();
    let mut request = hyper::Request::builder()
        .method(method)
        .uri(format!("http://127.0.0.1:{port}{path}"));
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = client
        .request(request.body(http_body_util::Empty::new()).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    use http_body_util::BodyExt;
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&body)
        .unwrap_or_else(|_| json!(String::from_utf8_lossy(&body).into_owned()));
    (status, body)
}

/// Waits until no effect is left to run, then the cleanup effects' states.
async fn cleanup_effects(db: &Path) -> Vec<(String, String)> {
    let started = Instant::now();
    loop {
        let connection =
            Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let busy: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM orchestration_v2_effect_outbox WHERE status IN ('pending', 'running')",
                [],
                |row| row.get(0),
            )
            .unwrap_or(1);
        if busy == 0 {
            let mut statement = connection
                .prepare(
                    "SELECT effect_type, status FROM orchestration_v2_effect_outbox \
                     WHERE effect_type = 'terminal.cleanup' ORDER BY effect_id",
                )
                .unwrap();
            return statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the effects never ran"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node"]
async fn differential() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "warn".to_owned()))
        .with_writer(std::io::stderr)
        .try_init();
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("demo")).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    pinned_home(&scratch.join("upstream-home"), &path);
    let upstream = start_upstream_with(&checkout, &node, &scratch, &[("PATH", path.clone())]);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");

    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2",
        upstream.port
    );
    let mut socket = connect(&upstream_address, &upstream.token).await;
    let project = json!({ "type": "project.create", "commandId": "s-p", "projectId": "p-demo", "title": "Demo", "workspaceRoot": root.join("demo") });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await["_tag"],
        "Success"
    );
    let create = json!({ "type": "thread.create", "commandId": "s-t-a", "threadId": "t-a", "projectId": "p-demo", "title": "t-a", "createdBy": "user", "creationSource": "web", "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" }, "runtimeMode": "full-access", "interactionMode": "default", "branch": null, "worktreePath": null });
    assert_eq!(
        call(&mut socket, 2, "orchestration.dispatchCommand", &create).await["_tag"],
        "Success"
    );
    drop(socket);

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    for file in ["secrets/server-signing-key.bin", "environment-id"] {
        let to = own_base.join("userdata").join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(upstream.base_dir.join("userdata").join(file), to).unwrap();
    }
    if let Some(settings) = settings_text(&upstream.base_dir) {
        std::fs::write(own_base.join("userdata/settings.json"), settings).unwrap();
    }
    let (_own, own_address) = start_own(&own_base).await;
    let own_port: u16 = own_address
        .trim_start_matches("ws://127.0.0.1:")
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let roots = [upstream.base_dir.as_path(), own_base.as_path()];

    let mut differences = Vec::new();
    let mut upstream_socket = connect(&upstream_address, &upstream.token).await;
    let mut own_socket = connect(
        &format!("ws://127.0.0.1:{own_port}/ws?orchestrationProtocol=2"),
        &upstream.token,
    )
    .await;
    for (index, (step, method, payload)) in script().into_iter().enumerate() {
        let id = 10 + index as u64;
        let upstream_exit = call(&mut upstream_socket, id, method, &payload).await;
        let own_exit = call(&mut own_socket, id, method, &payload).await;
        let (upstream_exit, own_exit) = (
            comparable(&upstream_exit, &roots),
            comparable(&own_exit, &roots),
        );
        println!("{step}: {}", own_exit);
        if upstream_exit != own_exit {
            differences.push(format!(
                "{step}:\n  upstream {upstream_exit}\n  own      {own_exit}"
            ));
        }
    }

    // The first element is the state the calls left. The next configuration reaches the
    // existing subscription and advances its revision.
    let mut snapshots = Vec::new();
    for socket in [&mut upstream_socket, &mut own_socket] {
        start_stream(socket, 50, "subscribeDeviceState", &json!({})).await;
        let mut streamed = Streamed {
            items: Vec::new(),
            exit: None,
        };
        collect(
            socket,
            50,
            &mut streamed,
            |items| !items.is_empty(),
            Duration::from_secs(20),
        )
        .await;
        let first = streamed
            .items
            .first()
            .expect("initial device state")
            .clone();
        let updated = call_beside(
            socket,
            51,
            "device.configure",
            &json!({ "agentAccessEnabled": false }),
            50,
            &mut streamed,
        )
        .await;
        assert_eq!(updated["_tag"], "Success");
        if streamed.items.len() < 2 {
            collect(
                socket,
                50,
                &mut streamed,
                |items| items.len() >= 2,
                Duration::from_secs(20),
            )
            .await;
        }
        let next = &streamed.items[1];
        assert!(next["revision"].as_u64() > first["revision"].as_u64());
        assert_eq!(next["agentAccessEnabled"], false);
        snapshots.push([comparable(&first, &roots), comparable(next, &roots)]);
    }
    if snapshots[0] != snapshots[1] {
        differences.push(format!(
            "subscribeDeviceState:\n  upstream {:?}\n  own      {:?}",
            snapshots[0], snapshots[1],
        ));
    }

    // What `device.configure` wrote.
    let flags = |base: &Path| {
        let settings: Value =
            serde_json::from_str(&settings_text(base).unwrap_or_else(|| "{}".into())).unwrap();
        json!({
            "deviceOnboardingCompleted": settings["deviceOnboardingCompleted"],
            "enableAgentDeviceAccess": settings["enableAgentDeviceAccess"],
            "enableDeviceSupport": settings["enableDeviceSupport"],
        })
    };
    let (upstream_flags, own_flags) = (flags(&upstream.base_dir), flags(&own_base));
    assert_eq!(upstream_flags["deviceOnboardingCompleted"], true);
    if upstream_flags != own_flags {
        differences.push(format!(
            "settings:\n  upstream {upstream_flags}\n  own      {own_flags}"
        ));
    }

    // The hub proxy: unknown paths, wrong methods, no credential, and no hub running.
    for (method, path, token) in [
        ("GET", "/api/device-hub/api/devices", None),
        (
            "GET",
            "/api/device-hub/api/devices",
            Some(upstream.token.as_str()),
        ),
        (
            "GET",
            "/api/device-hub/vendor/serve-sim/exec",
            Some(upstream.token.as_str()),
        ),
        (
            "POST",
            "/api/device-hub/api/devices",
            Some(upstream.token.as_str()),
        ),
        (
            "POST",
            "/api/device-hub/vendor/serve-emu/api/fold",
            Some(upstream.token.as_str()),
        ),
    ] {
        let (upstream_status, upstream_body) = http(upstream.port, method, path, token).await;
        let (own_status, own_body) = http(own_port, method, path, token).await;
        let (upstream_body, own_body) = (
            comparable(&upstream_body, &roots),
            comparable(&own_body, &roots),
        );
        println!("{method} {path}: {own_status} {own_body}");
        if (upstream_status, &upstream_body) != (own_status, &own_body) {
            differences.push(format!(
                "{method} {path}:\n  upstream {upstream_status} {upstream_body}\n  own      {own_status} {own_body}"
            ));
        }
    }

    // An archive's cleanup releases the thread's devices too, and succeeds with none held.
    let archive = json!({ "type": "thread.archive", "commandId": "s-archive", "threadId": "t-a" });
    for socket in [&mut upstream_socket, &mut own_socket] {
        assert_eq!(
            call(socket, 60, "orchestration.dispatchCommand", &archive).await["_tag"],
            "Success"
        );
    }
    let upstream_effects = cleanup_effects(&upstream_db).await;
    let own_effects = cleanup_effects(&own_base.join("userdata/statev2.sqlite")).await;
    assert!(!own_effects.is_empty(), "the archive queues a cleanup");
    if upstream_effects != own_effects {
        differences.push(format!(
            "cleanup:\n  upstream {upstream_effects:?}\n  own      {own_effects:?}"
        ));
    }

    assert!(
        differences.is_empty(),
        "{} differences:\n{}",
        differences.len(),
        differences.join("\n")
    );
}
