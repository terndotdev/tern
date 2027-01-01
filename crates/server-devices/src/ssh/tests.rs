use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_store::settings::Settings;
use tern_server_wire::Answer;

use super::command::{Config, Mode, Ssh, quote};
use super::{SshHost, local_target};
use crate::host::DeviceHost;
use crate::hub::{HubCommands, ProcessLimits};
use crate::process::{Processes, stand_in};
use crate::registry::Registry;
use crate::{DeviceService, PATIENCE, Request};

const SSH: &str = r#"#!/usr/bin/env python3
import http.server
import json
import os
import re
import socketserver
import sys
import threading

name = os.environ['FAKE_LOG']
args = sys.argv[1:]
target = args[args.index('--') + 1]
command = ' '.join(args[args.index('--') + 2:])

def record(**extra):
    append_line(name, json.dumps(dict(args=args, **extra)))

if '-G' in args:
    record()
    if target == 'mapped-loopback':
        print('hostname ::ffff:7f00:1\nport 22')
    elif target == 'proxied':
        print('hostname 127.0.0.1\nport 22\nproxyjump fake-proxy')
    elif target == 'custom-port':
        print('hostname 127.0.0.1\nport 2222')
    else:
        print('hostname 192.0.2.12\nport 22')
    sys.exit(0)

if '-L' in args:
    record()
    listen, port, remote_host, remote_port = args[args.index('-L') + 1].split(':')
    assert listen == remote_host == '127.0.0.1'
    assert remote_port in ('45678', '45679')
    assert 'ControlMaster=no' in args and 'ControlPath=none' in args and 'ControlPersist=no' in args
    assert 'exec cat >/dev/null' in command

    class Hub(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args): pass
        def do_GET(self):
            if self.path == '/readyz' or (self.path == '/health' and remote_port == '45679'):
                self.send_response(200)
                data = b'live'
            elif self.path == '/test/disconnect':
                self.send_response(200)
                data = b'closing'
            elif self.path == '/api/devices' and self.headers.get('Authorization') == 'Bearer fake-hub-token':
                self.send_response(200)
                data = json.dumps(dict(simulators=[], emulators=[dict(
                    id='emulator-5554', name='fake remote AVD', version='Android 16', platform='android',
                    booted=True, physical=False
                )])).encode()
            else:
                self.send_response(401)
                data = b'no'
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            if self.path == '/test/disconnect':
                threading.Thread(target=self.server.shutdown, daemon=True).start()

    class Server(http.server.ThreadingHTTPServer):
        # The usual one looks up the name of this address first, which can take a Mac many seconds.
        server_bind = socketserver.TCPServer.server_bind

    server = Server((listen, int(port)), Hub)
    def watch_stdin():
        sys.stdin.read()
        server.shutdown()
    threading.Thread(target=watch_stdin, daemon=True).start()
    server.serve_forever()
    sys.exit(0)

if 'exec node' in command:
    script = sys.stdin.read()
    mode = json.loads(re.search(r'const mode = (.+);', script).group(1))
    record(mode=mode, bootstrap=script)
    code = int(os.environ.get('FAKE_EXIT', '0'))
    if code:
        print(os.environ.get('FAKE_ERROR', ''), file=sys.stderr)
        sys.exit(code)
    result = dict(nodePath='/fake/node', platforms=[{'platform': 'android', 'available': True}],
        tools={
            'hub': dict(requiredVersion='0.26.1', installedVersions=['0.26.1'], runningVersion=None),
            'agent': dict(requiredVersion='0.21.41', installedVersions=[], runningVersion=None)
        })
    if mode == 'start':
        result.update(hubPort=45678, hubToken='fake-hub-token', helpers=dict(
            serveSimAxSettings='/remote/serve-sim/simax/serve-sim-ax-settings',
            serveSimCli='/remote/serve-sim/serve-sim.js'))
    if mode == 'agent-start':
        if os.path.isfile(name + '.exit'):
            sys.exit(255)
        if os.path.isfile(name + '.malformed'):
            print('{"daemonPort":false,"token":"fake-invalid"}')
            sys.exit(0)
        result.update(daemonPort=45679, token='fake-agent-token')
    if mode not in ('stop', 'stop-agent'):
        print(json.dumps(result))
    sys.exit(0)

record(stdin=sys.stdin.read())
if 'simctl' in command and "'ui'" in command:
    print('dark' if 'appearance' in command else 'accessibility-medium')
if '-list-avds' in command:
    print('fake remote AVD')
if 'OS%' in command:
    print(os.environ.get('FAKE_OS', 'Linux'))
sys.exit(0)
"#;

struct Fixture {
    scratch: tempfile::TempDir,
    processes: Processes,
    log: PathBuf,
}

impl Fixture {
    fn new() -> std::io::Result<Self> {
        let scratch = tempfile::tempdir()?;
        let base = scratch.path();
        let log = base.join("ssh.log");
        stand_in(&base.join("bin/ssh"), SSH)?;
        fs::write(base.join("known_hosts"), "")?;
        let mut processes = Processes::alone(base);
        for (name, path) in [
            ("HOME", base.to_owned()),
            ("PATH", base.join("bin")),
            ("SSH_AUTH_SOCK", base.join("fake-unbound-agent")),
            ("FAKE_LOG", log.clone()),
        ] {
            processes.env.insert(name.into(), path.into_os_string());
        }
        Ok(Self {
            scratch,
            processes,
            log,
        })
    }

    fn base(&self) -> &Path {
        self.scratch.path()
    }

    fn config(target: &str) -> Config {
        Config {
            id: "remote".into(),
            target: target.into(),
            label: "Fake remote".into(),
            port: None,
            identity_file: None,
        }
    }

    fn connection(&self, target: &str) -> Ssh {
        Ssh::new(
            Self::config(target),
            self.processes.clone(),
            "aabbccddeeff001122334455".into(),
        )
    }

    fn records(&self) -> serde_json::Result<Vec<Value>> {
        fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(serde_json::from_str)
            .collect()
    }
}

#[tokio::test]
async fn ssh_preflight_filters_only_real_local_destinations() {
    let fixture = Fixture::new().unwrap();
    assert!(local_target::is_local(&fixture.connection("mapped-loopback")).await);
    assert!(!local_target::is_local(&fixture.connection("proxied")).await);
    assert!(!local_target::is_local(&fixture.connection("custom-port")).await);
    assert!(!local_target::is_local(&fixture.connection("remote")).await);
    assert!(
        fixture
            .records()
            .unwrap()
            .iter()
            .all(|record| record["args"].as_array().unwrap().contains(&json!("-G")))
    );
    assert!(Fixture::config("-oProxyCommand=fake").validate().is_none());
    assert!(Fixture::config("example.test bad").validate().is_none());
    assert_eq!(quote("a'b"), "'a'\"'\"'b'");
}

async fn failed_probe(fixture: &Fixture) -> Option<String> {
    fixture
        .connection("remote")
        .bootstrap(Mode::Probe)
        .await
        .err()
}

#[tokio::test]
async fn ssh_exit_255_is_classified_and_remote_failure_remains_a_bootstrap_error() {
    let mut fixture = Fixture::new().unwrap();
    fixture
        .processes
        .env
        .insert("FAKE_EXIT".into(), "255".into());
    for (diagnostic, expected) in [
        ("Host key verification failed.", "untrusted host key"),
        (
            "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\nHost key verification failed.",
            "changed host key",
        ),
        (
            "test@fake: Permission denied (publickey).",
            "SSH login failed",
        ),
        (
            "ssh: Could not resolve hostname fake: Name or service not known",
            "Could not resolve",
        ),
        (
            "ssh: connect to host fake port 2222: Connection refused",
            "Could not reach",
        ),
        (
            "/Users/fake/.ssh/config: line 4: Bad configuration option: usekeychain\n/Users/fake/.ssh/config: terminating, 1 bad configuration options",
            "IgnoreUnknown UseKeychain",
        ),
        (
            "/Users/fake/.ssh/config: line 9: Bad configuration option: madeupoption",
            "does not know (madeupoption)",
        ),
    ] {
        fixture
            .processes
            .env
            .insert("FAKE_ERROR".into(), diagnostic.into());
        let error = failed_probe(&fixture)
            .await
            .expect("the fake SSH probe should fail");
        assert!(error.contains(expected), "{error}");
    }
    assert_eq!(
        fixture.records().unwrap().len(),
        7,
        "exit 255 never launches Windows detection"
    );
    fixture
        .processes
        .env
        .insert("FAKE_EXIT".into(), "17".into());
    fixture.processes.env.insert(
        "FAKE_ERROR".into(),
        "Host key verification failed.\nfake-secret".into(),
    );
    let error = failed_probe(&fixture)
        .await
        .expect("the fake SSH probe should fail");
    assert!(error.contains("probing tools (exit code 17)"));
    assert!(!error.contains("fake-secret"));
    fixture
        .processes
        .env
        .insert("FAKE_OS".into(), "Windows_NT".into());
    let error = failed_probe(&fixture)
        .await
        .expect("the fake SSH probe should fail");
    assert!(error.contains("this host runs Windows"));
}

#[tokio::test]
async fn forwards_use_a_dedicated_connection_and_reconnect_after_exit() {
    let fixture = Fixture::new().unwrap();
    let mut ssh = fixture.connection("remote");
    ssh.config.port = Some(2222);
    ssh.config.identity_file = Some("/fake/key material".into());
    let host = SshHost::new(ssh.clone(), Arc::new(|_, _| {}));
    host.ensure_ready(&|_, _| {}).await.unwrap();
    let listed = host.list().await.unwrap();
    assert_eq!(listed.devices[0].id, "emulator-5554");

    let records = fixture.records().unwrap();
    let probe = records
        .iter()
        .find(|entry| entry["mode"] == "probe")
        .unwrap();
    let script = probe["bootstrap"].as_str().unwrap();
    assert!(script.contains("const owner = \"aabbccddeeff001122334455\""));
    assert!(script.contains("const hubVersion = \"0.26.1\""));
    assert!(script.contains("acquireLock"));
    assert!(script.contains("--require-token"));
    let probe_args = probe["args"].as_array().unwrap();
    assert!(
        probe_args
            .windows(2)
            .any(|args| args == [json!("-i"), json!("/fake/key material")])
    );
    assert!(
        probe_args
            .windows(2)
            .any(|args| args == [json!("-p"), json!("2222")])
    );
    assert!(probe_args.contains(&json!("BatchMode=yes")));
    assert!(probe_args.contains(&json!("--")));

    let forward = records
        .iter()
        .find(|entry| entry["args"].as_array().unwrap().contains(&json!("-L")))
        .unwrap();
    let args = forward["args"].as_array().unwrap();
    for option in [
        "ControlMaster=no",
        "ControlPath=none",
        "ControlPersist=no",
        "ExitOnForwardFailure=yes",
        "ServerAliveInterval=10",
        "ServerAliveCountMax=3",
        "BatchMode=yes",
    ] {
        assert!(args.contains(&json!(option)));
    }
    // The only connection closed here is the fake forward bound by this fixture.
    let address = host
        .inner
        .connection
        .lock()
        .await
        .forward
        .as_ref()
        .unwrap()
        .origin
        .clone();
    let client = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build_http();
    let request = hyper::Request::builder()
        .uri(address.join("test/disconnect").unwrap().as_str())
        .body(http_body_util::Empty::<bytes::Bytes>::new())
        .unwrap();
    assert_eq!(client.request(request).await.unwrap().status(), 200);
    tokio::time::timeout(PATIENCE, async {
        loop {
            let forward = host
                .inner
                .connection
                .lock()
                .await
                .forward
                .as_ref()
                .map(|forward| forward.origin.clone());
            if forward.is_some_and(|endpoint| endpoint != address) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the disconnected fake SSH device host reconnects");
    host.stop().await;
    assert!(host.hub_ready().await.is_none());
    assert!(
        fixture
            .records()
            .unwrap()
            .iter()
            .any(|entry| entry["mode"] == "stop")
    );
}

#[tokio::test]
async fn saved_ssh_hosts_feed_device_calls_and_survive_unrelated_edits() {
    let fixture = Fixture::new().unwrap();
    let path = fixture.base().join("settings.json");
    let settings = Settings::open(&path);
    let mut service = DeviceService::new(settings.clone(), []);
    service.registry = Some(Registry::new(fixture.base(), fixture.processes.clone()));
    let service = Arc::new(service);
    let watcher = tokio::spawn(service.clone().watch_device_settings());
    let (_, mut stream) = service.subscribe();
    fs::write(
        &path,
        json!({
            "enableDeviceSupport": true,
            "deviceHosts": [
                { "id": "remote", "target": "remote", "label": "Remote" },
                { "id": "self-alias", "target": "mapped-loopback", "label": "Local alias" },
            ],
        })
        .to_string(),
    )
    .unwrap();
    settings.reload();
    tokio::time::timeout(PATIENCE, async {
        loop {
            let state = stream.next().await.unwrap();
            if state["hosts"][0]["id"] == "remote" {
                assert_eq!(state["hosts"].as_array().unwrap().len(), 1);
                break;
            }
        }
    })
    .await
    .expect("the settings change is visible to stream clients");

    let request = Request::decode(
        "device.open",
        Some(json!({
            "deviceId": "emulator-5554", "hostId": "remote", "platform": "android",
            "threadId": "fake-thread", "boot": false,
        })),
    )
    .unwrap();
    assert!(
        matches!(service.call(request, None).await, Answer::Exit(Ok(session))
        if session["hostId"] == "remote" && session["deviceId"] == "emulator-5554")
    );
    let (_, initial) = service.host("remote").unwrap();
    let mut unrelated = settings.current();
    unrelated["deviceOnboardingCompleted"] = json!(true);
    fs::write(&path, unrelated.to_string()).unwrap();
    settings.reload();
    let request = Request::decode("device.list", Some(json!({}))).unwrap();
    assert!(matches!(
        service.call(request, None).await,
        Answer::Exit(Ok(_))
    ));
    assert!(Arc::ptr_eq(&initial, &service.host("remote").unwrap().1));

    fs::write(
        &path,
        json!({ "enableDeviceSupport": true, "deviceHosts": [] }).to_string(),
    )
    .unwrap();
    settings.reload();
    let request = Request::decode("device.list", Some(json!({}))).unwrap();
    assert!(
        matches!(service.call(request, None).await, Answer::Exit(Ok(state))
        if state["hosts"] == json!([]) && state["sessions"] == json!([]))
    );
    assert!(service.host("remote").is_err());
    assert!(
        fixture
            .records()
            .unwrap()
            .iter()
            .any(|entry| entry["mode"] == "stop")
    );
    watcher.abort();
}

#[tokio::test]
async fn remote_command_quotes_each_argument() {
    let fixture = Fixture::new().unwrap();
    let ssh = fixture.connection("remote");
    let output = ssh
        .run(
            "adb",
            &["shell", "one'two", "space and ;"],
            ProcessLimits {
                timeout: PATIENCE,
                max_output_bytes: 8192,
            },
        )
        .await
        .unwrap();
    assert_eq!(output.code, 0);
    let records = fixture.records().unwrap();
    let args = records[0]["args"].as_array().unwrap();
    let expected = quote(&format!(
        "{}cd \"$HOME/.tern/device/hosts/aabbccddeeff001122334455\" && exec 'adb' 'shell' {} {}",
        include_str!("environment.sh"),
        quote("one'two"),
        quote("space and ;")
    ));
    assert_eq!(args.last(), Some(&json!(expected)));
}

#[tokio::test]
async fn remote_simulators_use_the_hub_helpers_on_the_remote_mac() {
    let fixture = Fixture::new().unwrap();
    let host = SshHost::new(fixture.connection("remote"), Arc::new(|_, _| {}));
    host.ensure_ready(&|_, _| {}).await.unwrap();
    let device = crate::Device {
        id: "SIM-1".into(),
        platform: crate::DevicePlatform::Ios,
        name: "iPhone".into(),
        version: "iOS 26.0".into(),
        booted: true,
        physical: false,
    };
    let detail = host.detail(&device).await.unwrap();
    assert_eq!(detail.settings["appearance"], "dark");
    assert_eq!(detail.settings["textSize"], "extra-large");
    let push =
        json!({ "type": "sendPush", "deviceId": "SIM-1", "appId": "app.fake", "payload": "Hi" });
    host.action(&device, &push).await.unwrap();
    let notify = json!({ "type": "setPermission", "deviceId": "SIM-1", "appId": "app.fake", "permission": "notifications", "decision": "grant" });
    host.action(&device, &notify).await.unwrap();
    let keyboard = json!({ "type": "setKeyboard", "deviceId": "SIM-1", "value": "software" });
    host.action(&device, &keyboard).await.unwrap();
    // The stand-in of the Mac there lists no keyboards, so none is set.
    let mut known = crate::local::ios::Keyboards::default();
    host.set_keyboard_language(&device, "ko", &mut known)
        .await
        .unwrap();
    host.stop().await;

    let commands: Vec<_> = fixture
        .records()
        .unwrap()
        .into_iter()
        .filter(|entry| entry["mode"].is_null())
        .filter_map(|entry| {
            let command = entry["args"].as_array()?.last()?.as_str()?.to_owned();
            Some((
                command,
                entry["stdin"].as_str().unwrap_or_default().to_owned(),
            ))
        })
        .collect();
    let ran = |words: &str| commands.iter().find(|(command, _)| command.contains(words));
    assert!(
        ran(&quote_words(&[
            "xcrun",
            "simctl",
            "spawn",
            "SIM-1",
            "/remote/serve-sim/simax/serve-sim-ax-settings",
            "status"
        ]))
        .is_some()
    );
    let (_, stdin) = ran(&quote_words(&[
        "xcrun", "simctl", "push", "SIM-1", "app.fake", "-",
    ]))
    .expect("the push runs on the remote Mac");
    assert_eq!(stdin, r#"{"aps":{"alert":"Hi"}}"#);
    assert!(
        ran(&quote_words(&[
            "/fake/node",
            "/remote/serve-sim/serve-sim.js",
            "ui",
            "hardware-keyboard",
            "off",
            "-d",
            "SIM-1"
        ]))
        .is_some()
    );
    assert!(
        ran(&quote_words(&[
            "xcrun",
            "simctl",
            "spawn",
            "SIM-1",
            "defaults",
            "read",
            "-g",
            "AppleKeyboards"
        ]))
        .is_some()
    );
    assert!(
        ran(&quote_words(&[
            "/fake/node",
            "/remote/serve-sim/serve-sim.js",
            "permissions",
            "grant",
            "notifications",
            "app.fake",
            "-d",
            "SIM-1"
        ]))
        .is_some()
    );
}

/// The remote command line `HubCommands::run` sends, as it appears inside the outer quote.
fn quote_words(words: &[&str]) -> String {
    let inner = words
        .iter()
        .map(|word| quote(word))
        .collect::<Vec<_>>()
        .join(" ");
    // The whole script is quoted once more for `sh -c`.
    quote(&inner).trim_matches('\'').to_owned()
}

#[tokio::test]
async fn agent_daemon_gets_a_separate_forward_and_can_stop_independently() {
    let fixture = Fixture::new().unwrap();
    let host = SshHost::new(fixture.connection("remote"), Arc::new(|_, _| {}));
    host.ensure_ready(&|_, _| {}).await.unwrap();
    assert!(host.agent_binding("emulator-5554").await.unwrap().is_some());
    assert!(host.agent_binding("emulator-5554").await.unwrap().is_some());
    let records = fixture.records().unwrap();
    assert_eq!(
        records
            .iter()
            .filter(|entry| entry["mode"] == "agent-start")
            .count(),
        1
    );
    assert!(
        records
            .iter()
            .any(|entry| entry["args"].as_array().unwrap().iter().any(|arg| {
                arg.as_str()
                    .is_some_and(|arg| arg.ends_with(":127.0.0.1:45679"))
            }))
    );
    host.stop_agent().await;
    assert!(host.hub_ready().await.is_some());
    assert!(
        fixture
            .records()
            .unwrap()
            .iter()
            .any(|entry| entry["mode"] == "stop-agent")
    );
    host.stop().await;
}

#[tokio::test]
async fn failed_agent_starts_leave_no_forward_and_a_retry_discovers_a_new_endpoint() {
    let fixture = Fixture::new().unwrap();
    let host = SshHost::new(fixture.connection("remote"), Arc::new(|_, _| {}));
    for failure in ["exit", "malformed"] {
        let marker = fixture.log.with_extension(format!("log.{failure}"));
        fs::write(&marker, "").unwrap();
        let (a, b) = tokio::time::timeout(PATIENCE, async {
            tokio::join!(host.agent_binding("one"), host.agent_binding("two"))
        })
        .await
        .unwrap();
        assert!(a.is_err() && b.is_err());
        assert!(host.inner.agent.lock().await.is_none());
        fs::remove_file(marker).unwrap();
    }
    assert!(host.agent_binding("fresh").await.unwrap().is_some());
    host.stop_agent().await;
}

mod summary;
