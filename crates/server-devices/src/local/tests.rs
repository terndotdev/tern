use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{Value, json};
use tern_server_store::settings::Settings;
use tern_server_wire::Answer;

use super::{AndroidSdk, LocalHost, Processes};
use crate::process::stand_in;
use crate::{DeviceHost, DeviceService, DeviceTool, PATIENCE, Request};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\0\0\0\0";
const NPM: &str = r#"#!/bin/sh
set -eu
[ "$1" = install ]
[ "$2" = --prefix ]
printf '%s\n' "$6" >> "$FAKE_LOG"
case "$6" in
  expo-device-hub@*) dest="$3/node_modules/expo-device-hub/dist/server/cli.mjs";;
  agent-device@*) dest="$3/node_modules/agent-device/bin/agent-device.mjs";;
  *) exit 23;;
esac
/bin/mkdir -p "${dest%/*}"
/bin/cp "$FAKE_HUB_SCRIPT" "$dest"
"#;

const ADB: &str = r#"#!/bin/sh
set -eu
printf '%s\n' "$*" >> "$FAKE_LOG"
case "$*" in
  *"uimode night") printf 'Night mode: yes\n';;
  *"get system font_scale") printf '1.15\n';;
  *"get global animator_duration_scale") printf '0\n';;
  *"get global wifi_on") printf '1\n';;
  *"dumpsys window") printf 'mCurrentFocus=Window{abc u0 test.package/.Main}\n';;
esac
"#;

const EMULATOR: &str = r#"#!/bin/sh
case "$1" in
  -list-avds) printf 'Pixel_API_36\n';;
  -help-camera-front|-help-camera-back) printf 'emulated camera\n';;
  *) exit 12;;
esac
"#;

const FAKE_HUB: &str = r#"
import http.server
import json
import os
import socketserver
import sys
import threading

args = sys.argv[1:]
assert "--require-token" in args
# Only a Mac has the hub look for Apple's simulators too.
platform = args[args.index("--platform") + 1] if "--platform" in args else None
assert platform == (None if sys.platform == "darwin" else "android")
assert args[args.index("--host") + 1] == "127.0.0.1"
assert os.environ["EXPO_DEVICE_HUB_EMULATOR_EXTRA_ARGS"] == "-camera-front emulated -camera-back emulated"
assert os.path.isdir(os.environ["EXPO_DEVICE_HUB_STATE_DIR"])
port = int(args[args.index("--port") + 1])
token = "fake-hub-token"
booted = False

class Hub(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args): pass

    def reply(self, content, status=200):
        self.send_response(status)
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    def json(self, value):
        self.reply(json.dumps(value).encode())

    def do_GET(self):
        if self.path == "/readyz":
            self.reply(b"ready")
        elif self.path == "/test/stop":
            self.reply(b"stopping")
            threading.Thread(target=self.server.shutdown, daemon=True).start()
        elif self.headers.get("Authorization") != "Bearer " + token:
            self.reply(b"unauthorized", 401)
        elif self.path == "/api/devices":
            device = dict(id="emulator-5554", name="Pixel_API_36", version="Android 16.0", platform="android", booted=True, physical=False)
            self.json(dict(simulators=[], emulators=[device] if booted else []))
        else:
            self.reply(b"missing", 404)

    def do_POST(self):
        global booted
        if self.headers.get("Authorization") != "Bearer " + token:
            self.reply(b"unauthorized", 401)
            return
        if self.path == "/api/devices/boot":
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert body["id"] == "Pixel_API_36" and body["platform"] == "android"
            booted = True
            self.json(dict(ok=True, serial="emulator-5554"))
        elif self.path == "/api/devices/shutdown":
            booted = False
            self.json(dict(ok=True))
        elif self.path == "/vendor/serve-emu/api/screenshot?device=emulator-5554":
            self.reply(b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\0\0\0\0")
        else:
            self.reply(b"missing", 404)

class Server(http.server.ThreadingHTTPServer):
    # The usual one looks up the name of this address first, which can take a Mac many seconds.
    server_bind = socketserver.TCPServer.server_bind

server = Server(("127.0.0.1", port), Hub)
print("http://127.0.0.1:%d/?token=%s" % (port, token), flush=True)
server.serve_forever()
"#;

struct Fixture {
    scratch: tempfile::TempDir,
    processes: Processes,
    sdk: PathBuf,
    bin: PathBuf,
    log: PathBuf,
}

impl Fixture {
    fn new() -> std::io::Result<Self> {
        let scratch = tempfile::tempdir()?;
        let base = scratch.path();
        let sdk = base.join("Android Sdk");
        let bin = base.join("bin");
        let log = base.join("commands");
        let mock = base.join("hub-fixture");
        fs::write(&mock, FAKE_HUB)?;
        stand_in(&sdk.join("platform-tools/adb"), ADB)?;
        stand_in(&sdk.join("emulator/emulator"), EMULATOR)?;
        stand_in(&bin.join("npm"), NPM)?;
        stand_in(
            &bin.join("ffmpeg"),
            "#!/bin/sh\nprintf ' V..... libx264 fake encoder\\n'\n",
        )?;
        stand_in(
            &bin.join("ps"),
            "#!/bin/sh\nprintf '%s\\n' \"${FAKE_PS:-fake process}\"\n",
        )?;
        let mut processes = Processes::alone(base);
        // The hub's program ends as Node does. On Windows a stand-in would outlive it, so Python
        // itself is Node there. Elsewhere it is not: Node's folder goes before the others on
        // `PATH`, and Python's holds the real `ps` and more.
        let python = tern_server_stand_ins::python()?;
        let node = if cfg!(windows) {
            python
        } else {
            let script = format!("#!/bin/sh\nexec '{}' \"$@\"\n", python.display());
            stand_in(&bin.join("node"), &script)?
        };
        for (key, value) in [
            ("TERN_NODE", node.as_os_str()),
            ("HOME", base.as_os_str()),
            ("ANDROID_HOME", sdk.as_os_str()),
            ("PATH", bin.as_os_str()),
            ("FAKE_HUB_SCRIPT", mock.as_os_str()),
            ("FAKE_LOG", log.as_os_str()),
        ] {
            processes.env.insert(key.into(), value.to_owned());
        }
        let (_, tools) = processes.node_and_tools_path();
        for name in ["npm", "ps", "ffmpeg"] {
            let found = tools.find(OsStr::new(name));
            if found.as_deref().and_then(Path::parent) != Some(&*bin) {
                let what = format!("The test would run a {name} that is no stand-in: {found:?}");
                return Err(std::io::Error::other(what));
            }
        }
        Ok(Self {
            scratch,
            processes,
            sdk,
            bin,
            log,
        })
    }

    fn base(&self) -> &Path {
        self.scratch.path()
    }

    fn host(&self) -> Arc<LocalHost> {
        Arc::new(LocalHost::with_processes(
            self.base(),
            self.processes.clone(),
        ))
    }

    fn record(&self) -> Option<Value> {
        serde_json::from_slice(
            &fs::read(self.base().join("userdata/device/agent-device/hub.json")).ok()?,
        )
        .ok()
    }
}

async fn rpc(service: &Arc<DeviceService>, method: &str, payload: Value) -> Result<Value, Answer> {
    let request = Request::decode(method, Some(payload))?;
    match service.call(request, None).await {
        Answer::Exit(Ok(value)) => Ok(value),
        answer => Err(answer),
    }
}

#[test]
fn sdk_prefers_an_explicit_root_and_needs_only_its_adb() {
    let mut fixture = Fixture::new().unwrap();
    fixture.processes.env.insert(
        "ANDROID_HOME".into(),
        format!(" {} ", fixture.sdk.display()).into(),
    );
    let sdk = AndroidSdk::discover(&fixture.processes);
    assert_eq!(sdk.root.as_deref(), Some(fixture.sdk.as_path()));
    assert!(sdk.adb && sdk.emulator);
    let emulator = format!("emulator/emulator{}", std::env::consts::EXE_SUFFIX);
    fs::remove_file(fixture.sdk.join(emulator)).unwrap();
    let sdk = AndroidSdk::discover(&fixture.processes);
    assert!(sdk.adb);
    assert!(!sdk.emulator);
    assert!(sdk.availability().available);
}

/// On Windows the SDK's tools got its folder as `\\?\C:\…`, which few programs take.
#[test]
fn sdk_is_found_by_its_adb_on_path() {
    let mut fixture = Fixture::new().unwrap();
    fixture.processes.env.remove(OsStr::new("ANDROID_HOME"));
    let tools = fixture.sdk.join("platform-tools");
    fixture.processes.env.insert("PATH".into(), tools.into());
    assert_eq!(
        AndroidSdk::discover(&fixture.processes).root,
        Some(tern_server_paths::canonicalize(&fixture.sdk).unwrap())
    );
}

#[test]
fn sdk_is_found_behind_a_link_to_its_adb_on_path() {
    let mut fixture = Fixture::new().unwrap();
    let missing = fixture.base().join("missing");
    fixture
        .processes
        .env
        .insert("ANDROID_HOME".into(), missing.into_os_string());
    let adb = format!("adb{}", std::env::consts::EXE_SUFFIX);
    let target = fixture.sdk.join("platform-tools").join(&adb);
    tern_server_paths::testing::link(&target, &fixture.bin.join(adb)).unwrap();
    assert_eq!(
        AndroidSdk::discover(&fixture.processes).root,
        Some(tern_server_paths::canonicalize(&fixture.sdk).unwrap())
    );
}

#[tokio::test]
async fn local_device_rpc_installs_and_runs_only_the_fake_android_stack() {
    let fixture = Fixture::new().unwrap();
    let host = fixture.host();
    let settings = Settings::open(fixture.base().join("settings.json"));
    let service = Arc::new(DeviceService::new(
        settings,
        [host.clone() as Arc<dyn DeviceHost>],
    ));
    let inspect = rpc(&service, "device.list", json!({ "inspectOnly": true }))
        .await
        .unwrap();
    assert_eq!(inspect["hosts"][0]["platforms"][1]["available"], true);
    assert!(!fixture.log.exists());

    let state = rpc(&service, "device.configure", json!({ "enabled": true }))
        .await
        .unwrap();
    assert_eq!(state["hostStatus"], "ready");
    assert_eq!(state["devices"][0]["id"], "Pixel_API_36");
    let opened = rpc(
        &service,
        "device.open",
        json!({
            "deviceId": "Pixel_API_36", "threadId": "test-thread", "platform": "android",
        }),
    )
    .await
    .unwrap();
    assert_eq!(opened["deviceId"], "emulator-5554");
    let detail = rpc(
        &service,
        "device.action",
        json!({
            "type": "openUrl", "url": "https://example.test/?a=b&x='c'",
            "deviceId": "emulator-5554",
        }),
    )
    .await
    .unwrap();
    assert_eq!(detail["foregroundApp"]["id"], "test.package");
    assert_eq!(
        detail["settings"],
        json!({
            "appearance": "dark", "textSize": "large", "reduceMotion": true, "networkEnabled": true,
        })
    );
    let device = service
        .state
        .snapshot()
        .devices
        .into_iter()
        .find(|entry| entry.device.id == "emulator-5554")
        .unwrap()
        .device;
    assert_eq!(host.screenshot(&device).await.unwrap(), PNG);
    assert!(fs::read_to_string(&fixture.log).unwrap().contains(
        r#"shell am start -a android.intent.action.VIEW -d 'https://example.test/?a=b&x='\''c'\'''"#
    ));
    rpc(
        &service,
        "device.close",
        json!({ "threadId": "test-thread", "shutdown": true }),
    )
    .await
    .unwrap();

    let record = fixture.record().unwrap();
    let port = record["port"].as_u64().unwrap();
    let client = Client::builder(TokioExecutor::new()).build_http::<Empty<Bytes>>();
    let request = hyper::Request::builder()
        .uri(format!("http://127.0.0.1:{port}/test/stop"))
        .body(Empty::new())
        .unwrap();
    let response = client.request(request).await.unwrap();
    response.into_body().collect().await.unwrap();
    tokio::time::timeout(PATIENCE, async {
        loop {
            if fixture
                .record()
                .is_some_and(|next| next["pid"] != record["pid"])
                && host.hub_ready().await.is_some()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the fake hub restarts");
    let stopped = rpc(&service, "device.configure", json!({ "enabled": false }))
        .await
        .unwrap();
    assert_eq!(stopped["hostStatus"], "disabled");
    assert!(host.hub_ready().await.is_none());
    assert!(fixture.record().is_none());
}

#[tokio::test]
async fn an_update_installs_a_tool_once_and_shows_nothing_the_package_manager_wrote() {
    let fixture = Fixture::new().unwrap();
    let host = fixture.host();
    let (first, second) = tokio::join!(
        host.update_tool(DeviceTool::Agent),
        host.update_tool(DeviceTool::Agent),
    );
    first.unwrap();
    second.unwrap();
    assert_eq!(
        fs::read_to_string(&fixture.log).unwrap(),
        "agent-device@0.21.41\n"
    );

    stand_in(
        &fixture.bin.join("npm"),
        "#!/bin/sh\nprintf fake-registry-secret >&2\nexit 19\n",
    )
    .unwrap();
    let error = host.update_tool(DeviceTool::Hub).await.unwrap_err();
    assert_eq!(error["exitCode"], 19);
    assert!(!error.to_string().contains("fake-registry-secret"));
    assert!(host.summary().agent_device_installed);
    assert!(!host.summary().hub_installed);
    let hub_dir = fixture.base().join("tools/expo-device-hub");
    assert_eq!(hub_dir.read_dir().unwrap().count(), 0);
    assert!(
        fixture
            .processes
            .get("PATH")
            .is_some_and(|path| path == OsStr::new(&fixture.bin))
    );
}

// Not on Windows: it has no `ps` to say which versions are in use, so all of them stay.
#[cfg(unix)]
#[tokio::test]
async fn an_update_keeps_the_versions_in_use_and_the_previous_one() {
    use std::fs::{File, FileTimes};
    use std::time::SystemTime;

    let mut fixture = Fixture::new().unwrap();
    let root = fixture.base().join("tools/agent-device");
    for (version, age) in [("0.20.0", 1), ("0.20.1", 2), ("0.20.2", 3)] {
        let dir = root.join(version);
        let entry = dir.join("node_modules/agent-device/bin/agent-device.mjs");
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&entry, "").unwrap();
        let marker = dir.join(".install-complete");
        fs::write(&marker, version).unwrap();
        File::open(marker)
            .unwrap()
            .set_times(
                FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(age)),
            )
            .unwrap();
    }
    fixture.processes.env.insert(
        "FAKE_PS".into(),
        format!(
            "node {}/0.20.0/node_modules/agent-device/bin/agent-device.mjs",
            root.display()
        )
        .into(),
    );
    let host = fixture.host();
    host.update_tool(DeviceTool::Agent).await.unwrap();
    let versions = host.summary().tools.unwrap().agent;
    assert_eq!(versions.installed_versions, ["0.20.0", "0.20.2", "0.21.41"]);
    assert!(!root.join("0.20.1").exists());
}

/// Every later install waited for the lock and failed.
#[tokio::test]
async fn the_lock_of_a_server_that_is_gone_stops_no_update() {
    let fixture = Fixture::new().unwrap();
    let mut gone = std::process::Command::new(tern_server_stand_ins::python().unwrap())
        .args(["-c", ""])
        .spawn()
        .unwrap();
    gone.wait().unwrap();
    let lock = fixture.base().join("tools/.maintenance-lock");
    fs::create_dir_all(&lock).unwrap();
    fs::write(
        lock.join("left.json"),
        json!({ "pid": gone.id() }).to_string(),
    )
    .unwrap();
    let host = fixture.host();
    host.update_tool(DeviceTool::Agent).await.unwrap();
    assert!(host.summary().agent_device_installed);
    assert!(!lock.exists());
}

#[tokio::test]
async fn process_runner_caps_output_and_wait_time() {
    use crate::hub::{HubCommands, ProcessLimits};

    let fixture = Fixture::new().unwrap();
    stand_in(
        &fixture.bin.join("output"),
        "#!/bin/sh\nprintf too-much-output\n",
    )
    .unwrap();
    stand_in(&fixture.bin.join("slow"), "#!/bin/sh\n/bin/sleep 30\n").unwrap();
    let output = fixture
        .processes
        .run(
            "output",
            &[],
            ProcessLimits {
                timeout: PATIENCE,
                max_output_bytes: 4,
            },
        )
        .await;
    assert!(output.is_err());
    let slow = fixture
        .processes
        .run(
            "slow",
            &[],
            ProcessLimits {
                timeout: Duration::from_millis(100),
                max_output_bytes: 4096,
            },
        )
        .await;
    assert!(matches!(slow, Err(error) if error.kind() == std::io::ErrorKind::TimedOut));
}

#[tokio::test]
async fn closed_hub_pipes_fail_waiters_before_the_startup_timeout_and_allow_retry() {
    let fixture = Fixture::new().unwrap();
    let host = fixture.host();
    let marker = fixture.base().join("fail");
    fs::write(&marker, "").unwrap();
    fs::write(
        fixture.base().join("hub-fixture"),
        format!(
            r#"import os, time
if os.path.isfile(os.path.join(os.environ["HOME"],"fail")):
    os.close(1)
    os.close(2)
    time.sleep(30)
{FAKE_HUB}"#
        ),
    )
    .unwrap();
    // Well under the 30 seconds a hub gets to start.
    let (a, b) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(host.ensure_ready(&|_, _| {}), host.ensure_ready(&|_, _| {}))
    })
    .await
    .unwrap();
    assert!(a.is_err() && b.is_err());
    assert!(host.hub_ready().await.is_none());
    fs::remove_file(marker).unwrap();
    host.ensure_ready(&|_, _| {}).await.unwrap();
    let devices = host.list().await.unwrap().devices;
    assert!(devices.iter().any(|device| device.id == "Pixel_API_36"));
    host.stop().await;
}

#[tokio::test]
async fn failed_device_listing_needs_a_fresh_healthy_registration() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let fixture = Fixture::new().unwrap();
    fs::write(
        fixture.base().join("hub-fixture"),
        r#"import os, pathlib, sys
state = pathlib.Path(os.environ["AGENT_DEVICE_STATE_DIR"])
state.mkdir(parents=True, exist_ok=True)
(state / "daemon.json").write_bytes((pathlib.Path(os.environ["HOME"]) / "reply").read_bytes())
sys.exit(1)
"#,
    )
    .unwrap();
    let reply = fixture.base().join("reply");
    fs::write(&reply, b"{").unwrap();
    let host = fixture.host();
    assert!(host.agent_binding("first").await.is_err());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    fs::write(
        &reply,
        json!({"httpPort":listener.local_addr().unwrap().port(),"token":"fake-token"}).to_string(),
    )
    .unwrap();
    let worker = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        // All of it: Windows drops an answer whose connection closes with some left to read.
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(socket.read_u8().await.unwrap());
        }
        assert!(request.starts_with(b"GET /health "));
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    });
    assert!(
        tokio::time::timeout(PATIENCE, host.agent_binding("second"))
            .await
            .unwrap()
            .unwrap()
            .is_some()
    );
    worker.await.unwrap();
}
