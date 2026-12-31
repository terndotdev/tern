//! iOS shutdown against a hub that answers, refuses or drops the request, with simctl
//! saying where the simulator really is.

use std::collections::VecDeque;
use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::future::BoxFuture;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use super::{
    Arc, DevicePlatform, Discovery, Duration, HubCommands, HubEndpoint, HubOperations,
    IOS_SHUTDOWN_SETTLE, ProcessLimits, ProcessOutput, SIMCTL_POLL,
};
use crate::PATIENCE;

const UDID: &str = "88753C3F-AAB5-42D4-B986-0D135A8D015B";

/// What the hub does with the shutdown request once it has read it.
enum Reply {
    /// serve-sim's answer once `simctl shutdown` returned.
    Ok,
    /// serve-sim's answer when `simctl shutdown` failed.
    Failed(&'static str),
    /// The connection closes without an answer, as when the hub goes away mid-request.
    Drop,
}

/// A hub that serves one shutdown request and reports the request line and body it got.
async fn hub(reply: Reply) -> (u16, tokio::task::JoinHandle<(String, serde_json::Value)>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (line, body) = read_request(&mut stream).await;
        let answer = match reply {
            Reply::Ok => Some((200, json!({ "ok": true }))),
            Reply::Failed(error) => Some((500, json!({ "ok": false, "error": error }))),
            Reply::Drop => None,
        };
        if let Some((status, value)) = answer {
            respond(&mut stream, status, &value).await;
        }
        (line, body)
    });
    (port, served)
}

pub(super) async fn respond(stream: &mut TcpStream, status: u16, value: &serde_json::Value) {
    let content = value.to_string();
    let head = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        content.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(content.as_bytes()).await.unwrap();
}

/// The request line and the JSON body, which is null when there is none.
pub(super) async fn read_request(stream: &mut TcpStream) -> (String, serde_json::Value) {
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    let end = loop {
        let read = stream.read(&mut chunk).await.unwrap();
        assert!(read > 0, "the request ends before its head");
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(at) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8(bytes[..end].to_vec()).unwrap();
    let length: usize = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().unwrap())
        })
        .unwrap_or(0);
    while bytes.len() < end + length {
        let read = stream.read(&mut chunk).await.unwrap();
        assert!(read > 0, "the request ends before its body");
        bytes.extend_from_slice(&chunk[..read]);
    }
    let line = head.lines().next().unwrap().to_owned();
    let body = match length {
        0 => serde_json::Value::Null,
        _ => serde_json::from_slice(&bytes[end..end + length]).unwrap(),
    };
    (line, body)
}

/// `xcrun simctl list devices -j`, answering with each state in turn and then the last.
struct Simctl {
    states: Mutex<VecDeque<&'static str>>,
    calls: AtomicUsize,
}

impl Simctl {
    fn new(states: &[&'static str]) -> Arc<Self> {
        Arc::new(Self {
            states: Mutex::new(states.iter().copied().collect()),
            calls: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl HubCommands for Simctl {
    fn run<'a>(
        &'a self,
        program: &'a str,
        args: &'a [&'a str],
        _limits: ProcessLimits,
    ) -> BoxFuture<'a, io::Result<ProcessOutput>> {
        assert_eq!(
            (program, args),
            ("xcrun", &["simctl", "list", "devices", "-j"][..])
        );
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut states = self.states.lock().unwrap();
        let state = if states.len() > 1 {
            states.pop_front().unwrap()
        } else {
            states[0]
        };
        // The shape simctl prints, trimmed to what the check reads and a neighbour.
        let stdout = json!({ "devices": {
            "com.apple.CoreSimulator.SimRuntime.iOS-26-5": [{
                "udid": "35499176-3833-48EF-A989-616C6CFA8E5A", "state": "Shutdown",
                "name": "iPhone 17 Pro", "isAvailable": true,
            }],
            "com.apple.CoreSimulator.SimRuntime.iOS-18-6": [{
                "udid": UDID, "state": state, "name": "iPhone 16e", "isAvailable": true,
                "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-16e",
            }],
        }})
        .to_string();
        Box::pin(async move {
            Ok(ProcessOutput {
                stdout,
                stderr: String::new(),
                code: 0,
            })
        })
    }
}

fn hub_operations(port: u16, simctl: Arc<Simctl>, settle: Duration) -> HubOperations {
    let endpoint = HubEndpoint::new(
        Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap(),
        Some("hub-token"),
    )
    .unwrap();
    let mut operations = HubOperations::new(
        "local".into(),
        endpoint,
        simctl,
        Discovery {
            ios: true,
            android: false,
            avds: false,
        },
    );
    operations.ios_shutdown_settle = settle;
    operations
}

#[tokio::test]
async fn a_dropped_shutdown_succeeds_once_simctl_shows_the_simulator_going_off() {
    let (port, served) = hub(Reply::Drop).await;
    // serve-sim retires the device's session before it runs `simctl shutdown`.
    let simctl = Simctl::new(&["Booted", "Shutting Down"]);
    let operations = hub_operations(port, simctl.clone(), PATIENCE);

    let result = operations.shutdown(UDID, DevicePlatform::Ios).await;

    assert_eq!(result, Ok(()));
    let (line, body) = served.await.unwrap();
    assert_eq!(line, "POST /vendor/serve-sim/grid/api/shutdown HTTP/1.1");
    assert_eq!(body, json!({ "udid": UDID }));
    assert_eq!(simctl.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn simctl_is_asked_until_the_simulator_had_its_time_to_go_off() {
    let simctl = Simctl::new(&["Booted"]);
    let operations = hub_operations(1, simctl.clone(), IOS_SHUTDOWN_SETTLE);
    let asked = tokio::time::Instant::now();

    assert!(!operations.simulator_off(UDID, IOS_SHUTDOWN_SETTLE).await);

    assert_eq!(asked.elapsed(), IOS_SHUTDOWN_SETTLE);
    let polls = IOS_SHUTDOWN_SETTLE.as_millis() / SIMCTL_POLL.as_millis();
    assert_eq!(simctl.calls() as u128, polls + 1);
}

#[tokio::test]
async fn a_dropped_shutdown_fails_when_the_simulator_stays_booted() {
    let (port, _served) = hub(Reply::Drop).await;
    let simctl = Simctl::new(&["Booted"]);
    let operations = hub_operations(port, simctl.clone(), Duration::ZERO);

    let error = operations
        .shutdown(UDID, DevicePlatform::Ios)
        .await
        .unwrap_err();

    assert_eq!(error["_tag"], "DeviceOperationError");
    assert_eq!(error["operation"], "shutdown");
    assert_eq!(error["reason"], "request_failed");
    assert_eq!(error["cause"], "The device hub did not answer.");
    assert_eq!(simctl.calls(), 1);
}

#[tokio::test]
async fn an_answered_shutdown_needs_no_simctl() {
    let (port, _served) = hub(Reply::Ok).await;
    let simctl = Simctl::new(&["Booted"]);
    let operations = hub_operations(port, simctl.clone(), PATIENCE);

    assert_eq!(operations.shutdown(UDID, DevicePlatform::Ios).await, Ok(()));
    assert_eq!(simctl.calls(), 0);
}

#[tokio::test]
async fn a_refused_shutdown_asks_simctl_once() {
    // A second shutdown while the first still runs: simctl refuses, and the device is off.
    let (port, _served) = hub(Reply::Failed(
        "Unable to shutdown device in current state: Shutting Down",
    ))
    .await;
    let simctl = Simctl::new(&["Shutting Down"]);
    let operations = hub_operations(port, simctl.clone(), PATIENCE);
    assert_eq!(operations.shutdown(UDID, DevicePlatform::Ios).await, Ok(()));
    assert_eq!(simctl.calls(), 1);

    // serve-sim finished and the simulator is still on: a real failure, reported at once rather
    // than after simctl was asked again.
    let (port, _served) = hub(Reply::Failed("simctl shutdown failed")).await;
    let simctl = Simctl::new(&["Booted"]);
    let operations = hub_operations(port, simctl.clone(), PATIENCE);
    let error = operations
        .shutdown(UDID, DevicePlatform::Ios)
        .await
        .unwrap_err();
    assert_eq!(error["reason"], "request_failed");
    assert_eq!(error["cause"], "Hub returned HTTP 500.");
    assert_eq!(simctl.calls(), 1);
}
