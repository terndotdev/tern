//! A running fake hub behind the Rust device route, with scratch sessions and credentials.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt, stream};
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde_json::{Value, json};
use tern_server::auth::access::{self, Issue, Issued};
use tern_server::own::{self, Body, Own};
use tern_server_devices::DevicePlatform;
use tern_server_devices::hub::{
    Discovery, HubCommands, HubEndpoint, HubOperations, HubQuery, HubReady, HubRoute,
    ProcessLimits, ProcessOutput,
};
use tern_server_devices::{
    Detail, Device, DeviceHost, DeviceService, HostKind, HostSummary, HostTask, Inventory,
    PlatformAvailability,
};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::server::create_response_with_body;
use tokio_tungstenite::tungstenite::protocol::Role;
use url::Url;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\0\0\0\0";
const PART: &[u8] = b"--frame\r\nContent-Length: 3\r\n\r\nabc\r\n";
const ORIGIN: &str = "https://client.example.test";
const HUB_PROTOCOL: &str = "fake.hub.internal-protocol";
const HUB_TOKEN: &str = "fake-hub-token";

type HttpClient = Client<HttpConnector, Body>;

#[derive(Debug)]
struct Seen {
    path: String,
    headers: HeaderMap,
    body: Bytes,
}

fn body(bytes: impl Into<Bytes>) -> Body {
    Full::new(bytes.into())
        .map_err(|never| match never {})
        .boxed()
}

async fn fake_hub() -> (Url, mpsc::UnboundedReceiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let (seen, incoming) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((connection, _)) = listener.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request| answer_hub(request, seen.clone()));
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(connection), service)
                    .with_upgrades()
                    .await;
            });
        }
    });
    (origin, incoming)
}

async fn answer_hub(
    mut request: Request<Incoming>,
    seen: mpsc::UnboundedSender<Seen>,
) -> Result<Response<Body>, Infallible> {
    let path = request.uri().path().to_owned();
    let uri = request.uri().to_string();
    let headers = request.headers().clone();
    if path.ends_with("/ws") {
        let mut response = create_response_with_body(&request, || body("")).unwrap();
        if headers.contains_key(header::SEC_WEBSOCKET_PROTOCOL) {
            response.headers_mut().insert(
                header::SEC_WEBSOCKET_PROTOCOL,
                HeaderValue::from_static(HUB_PROTOCOL),
            );
        }
        let _ = seen.send(Seen {
            path: uri,
            headers,
            body: Bytes::new(),
        });
        let upgrade = hyper::upgrade::on(&mut request);
        tokio::spawn(async move {
            let Ok(stream) = upgrade.await else { return };
            let mut socket =
                WebSocketStream::from_raw_socket(TokioIo::new(stream), Role::Server, None).await;
            while let Some(Ok(message)) = socket.next().await {
                if !message.is_close() && socket.send(message).await.is_err() {
                    break;
                }
            }
        });
        return Ok(response);
    }
    let bytes = request.into_body().collect().await.unwrap().to_bytes();
    let payload = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
    let _ = seen.send(Seen {
        path: uri,
        headers,
        body: bytes,
    });
    let response = match path.as_str() {
        "/api/devices" => Response::new(body(
            json!({
                "simulators": [], "emulators": [],
                "errors": [{ "message": "[android-utils] Failed to run `avdmanager list avd`" }],
            })
            .to_string(),
        )),
        "/api/devices/boot" if payload["id"] == "no-space" => Response::new(body(
            json!({
                "ok": false, "error": "No space left on device",
            })
            .to_string(),
        )),
        "/api/devices/boot" if payload["platform"] == "ios" => {
            Response::new(body(json!({ "ok": true, "id": payload["id"] }).to_string()))
        }
        "/api/devices/boot" => Response::new(body(r#"{"ok":true,"serial":"emulator-5554"}"#)),
        "/vendor/serve-sim/grid/api/start" if payload["udid"] == "unavailable-stream" => {
            Response::new(body(
                r#"{"ok":false,"error":"The streaming helper could not attach."}"#,
            ))
        }
        "/vendor/serve-sim/grid/api/start" | "/vendor/serve-sim/grid/api/shutdown" => {
            Response::new(body(r#"{"ok":true}"#))
        }
        "/api/devices/shutdown" => Response::new(body(r#"{"ok":false}"#)),
        "/vendor/serve-emu/api/screenshot" => Response::new(body(PNG)),
        path if path.ends_with("stream.mjpeg") => Response::builder()
            .header(
                header::CONTENT_TYPE,
                "multipart/x-mixed-replace; boundary=frame",
            )
            .body(BodyExt::boxed(StreamBody::new(
                stream::iter([Ok(Frame::data(Bytes::from_static(PART)))]).chain(stream::pending()),
            )))
            .unwrap(),
        _ => Response::builder()
            .header(header::SET_COOKIE, "fake=hub-cookie")
            .header("clear-site-data", "\"cookies\"")
            .header(header::CONTENT_TYPE, "text/html")
            .body(body("hub response"))
            .unwrap(),
    };
    Ok(response)
}

struct Host {
    id: &'static str,
    origin: Url,
    routed: bool,
}

impl DeviceHost for Host {
    fn summary(&self) -> HostSummary {
        HostSummary {
            id: self.id.into(),
            label: "Fake hub".into(),
            kind: if self.routed {
                HostKind::Eas
            } else {
                HostKind::Local
            },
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

    fn hub_ready(&self) -> BoxFuture<'_, Option<HubReady>> {
        Box::pin(async {
            if self.routed {
                Some(HubReady::Routed)
            } else {
                HubEndpoint::new(self.origin.clone(), Some(HUB_TOKEN)).map(HubReady::Direct)
            }
        })
    }

    fn route_hub<'a>(
        &'a self,
        path: &'a str,
        query: &'a HubQuery,
    ) -> HostTask<'a, Option<HubRoute>> {
        Box::pin(async move {
            if query.get("device") != Some("emulator-5554") {
                return Ok(None);
            }
            let upstream_path = match path {
                "/api/devices/ws" => "/api/devices/ws",
                "/vendor/serve-emu/api" => "/routed/api",
                _ => return Ok(None),
            };
            let mut headers = HeaderMap::new();
            headers.insert(
                header::AUTHORIZATION,
                HeaderValue::from_static("Bearer fake-routed-token"),
            );
            let uri = self
                .origin
                .join(upstream_path)
                .unwrap()
                .as_str()
                .parse()
                .unwrap();
            let protocols = if path.ends_with("/ws") {
                vec![HUB_PROTOCOL.into()]
            } else {
                Vec::new()
            };
            Ok(Some(HubRoute {
                uri,
                headers,
                protocols,
            }))
        })
    }

    fn list(&self) -> HostTask<'_, Inventory> {
        Box::pin(async {
            Ok(Inventory {
                devices: vec![android("emulator-5554")],
                ..Inventory::default()
            })
        })
    }

    fn screenshot<'a>(&'a self, _device: &'a Device) -> HostTask<'a, Bytes> {
        Box::pin(async { Ok(Bytes::from([b"warning\n", PNG, b"\ntrailer"].concat())) })
    }

    fn boot<'a>(
        &'a self,
        _device: &'a Device,
        _workspace: Option<&'a str>,
    ) -> HostTask<'a, String> {
        unreachable!("the proxy never boots a device")
    }

    fn shutdown<'a>(&'a self, _device: &'a str, _platform: DevicePlatform) -> HostTask<'a, ()> {
        unreachable!("the proxy never shuts down a device")
    }

    fn detail<'a>(&'a self, _device: &'a Device) -> HostTask<'a, Detail> {
        unreachable!("the proxy asks the host for a screenshot directly")
    }

    fn action<'a>(&'a self, _device: &'a Device, _action: &'a Value) -> HostTask<'a, ()> {
        unreachable!("HTTP actions are forwarded")
    }
}

fn now() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn issue(own: &Own, scopes: &[&str]) -> Issued {
    own.access
        .issue(
            &Issue {
                subject: "hub-test",
                scopes: &scopes
                    .iter()
                    .map(|scope| (*scope).to_owned())
                    .collect::<Vec<_>>(),
                method: "bearer-access-token",
                ttl_ms: 60_000,
                renewal_window_ms: None,
                proof_key: None,
                client: &access::Client::default(),
            },
            now(),
        )
        .unwrap()
}

struct Harness {
    _scratch: tempfile::TempDir,
    own: Arc<Own>,
    origin: Url,
    client: HttpClient,
    seen: mpsc::UnboundedReceiver<Seen>,
}

impl Harness {
    async fn start() -> Self {
        let (origin, seen) = fake_hub().await;
        let scratch = tempfile::tempdir().unwrap();
        let hosts = [
            Arc::new(Host {
                id: "local",
                origin: origin.clone(),
                routed: false,
            }) as Arc<dyn DeviceHost>,
            Arc::new(Host {
                id: "pool",
                origin,
                routed: true,
            }),
        ];
        let own = Own::open_with_device_service(
            scratch.path(),
            scratch.path(),
            tern_server::orchestration::identity::Tools::system(),
            false,
            |settings, _, _| DeviceService::new(settings, hosts),
        )
        .unwrap();
        own.settings
            .update(&json!({ "patch": { "enableDeviceSupport": true } }))
            .await
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(own::serve(listener, own.clone()));
        Self {
            _scratch: scratch,
            own,
            origin,
            seen,
            client: Client::builder(TokioExecutor::new()).build_http(),
        }
    }

    async fn http(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        payload: &'static str,
    ) -> Response<Incoming> {
        let mut request = Request::builder()
            .uri(format!("{}api/device-hub{path}", self.origin))
            .method(method)
            .header(header::ORIGIN, ORIGIN)
            .header("x-forwarded-proto", "https")
            .header(header::REFERER, "https://client.example.test/private")
            .header(header::COOKIE, "fake=environment-cookie");
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = request
            .header(header::CONTENT_TYPE, "application/json")
            .body(body(payload))
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), self.client.request(request))
            .await
            .unwrap()
            .unwrap()
    }

    async fn observed(&mut self) -> Seen {
        tokio::time::timeout(Duration::from_secs(5), self.seen.recv())
            .await
            .unwrap()
            .unwrap()
    }

    fn websocket(&self, path: &str, token: &str) -> Request<()> {
        let mut url = self.origin.join(&format!("api/device-hub{path}")).unwrap();
        url.set_scheme("ws").unwrap();
        let mut request = url.as_str().into_client_request().unwrap();
        request.headers_mut().insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
        );
        request
    }
}

#[tokio::test]
async fn native_proxy_admits_by_scope_and_keeps_credentials_on_their_own_hop() {
    let mut test = Harness::start().await;
    let viewer = issue(&test.own, &["orchestration:read"]);
    let operator = issue(&test.own, &["orchestration:read", "orchestration:operate"]);
    let fold = "/vendor/serve-emu/api/fold?device=emulator-5554";
    let viewer_token = Some(viewer.token.as_str());
    let operator_token = Some(operator.token.as_str());
    assert_eq!(
        test.http(Method::POST, fold, viewer_token, "{}")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        test.http(Method::GET, "/api/devices", None, "")
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        test.http(Method::POST, "/api/devices", operator_token, "{}")
            .await
            .status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        test.http(Method::POST, "/vendor/serve-sim/exec", operator_token, "{}")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        test.http(
            Method::GET,
            "/vendor/serve-sim/helper/%2f/health",
            operator_token,
            ""
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert!(test.seen.try_recv().is_err());

    let response = test
        .http(
            Method::POST,
            fold,
            operator_token,
            r#"{"posture":"opened"}"#,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    assert!(!response.headers().contains_key("clear-site-data"));
    assert_eq!(
        response.headers()[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'; sandbox"
    );
    assert_eq!(
        response.headers()[header::X_CONTENT_TYPE_OPTIONS],
        "nosniff"
    );
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        "hub response"
    );
    let seen = test.observed().await;
    assert_eq!(seen.path, fold);
    assert_ne!(seen.headers[header::ORIGIN], ORIGIN);
    assert!(
        seen.headers[header::ORIGIN]
            .to_str()
            .unwrap()
            .starts_with("http://127.0.0.1:")
    );
    assert_eq!(seen.headers[header::AUTHORIZATION], "Bearer fake-hub-token");
    assert_eq!(seen.headers[header::CONTENT_TYPE], "application/json");
    assert!(!seen.headers.contains_key(header::COOKIE));
    assert!(!seen.headers.contains_key("x-forwarded-proto"));
    assert!(!seen.headers.contains_key(header::REFERER));
    assert_eq!(seen.body, r#"{"posture":"opened"}"#);

    let (ticket, _) = test
        .own
        .access
        .issue_ticket(&viewer.session_id, Some("media"), None, now())
        .unwrap();
    let ticket_url =
        format!("/api/devices?wsTicket={ticket}&hostId=local&dpop=query-proof&arg=a%2Bb");
    let response = test.http(Method::GET, &ticket_url, None, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(test.observed().await.path, "/api/devices?arg=a%2Bb");

    let routed_path = "/vendor/serve-emu/api?hostId=pool&device=emulator-5554";
    let routed = test.http(Method::GET, routed_path, viewer_token, "").await;
    assert_eq!(routed.status(), StatusCode::OK);
    let seen = test.observed().await;
    assert_eq!(seen.path, "/routed/api");
    assert_eq!(
        seen.headers[header::AUTHORIZATION],
        "Bearer fake-routed-token"
    );

    for vendor in ["serve-emu", "serve-sim"] {
        let path = format!("/vendor/{vendor}/api/screenshot?hostId=pool&device=emulator-5554");
        let response = test.http(Method::POST, &path, viewer_token, "").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            PNG
        );
    }
    assert_eq!(
        test.http(Method::GET, "/api/devices?hostId=pool", viewer_token, "")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(test.seen.try_recv().is_err());
}

#[tokio::test]
async fn native_proxy_repeats_a_still_and_ends_streams_and_sockets_on_revocation() {
    let mut test = Harness::start().await;
    let viewer = issue(&test.own, &["orchestration:read"]);
    let path = "/vendor/serve-sim/helper/emulator-5554/stream.mjpeg";
    let response = test.http(Method::GET, path, Some(&viewer.token), "").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(test.observed().await.path, path);
    let mut video = response.into_body();
    let mut rendered = Vec::new();
    while rendered.len() < PART.len() * 2 {
        let frame = tokio::time::timeout(Duration::from_secs(3), video.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        rendered.extend_from_slice(&frame.into_data().unwrap());
    }
    assert_eq!(rendered, [PART, PART].concat());

    let denied =
        tokio_tungstenite::connect_async(test.websocket("/vendor/serve-emu/ws", &viewer.token))
            .await
            .unwrap_err();
    assert!(
        matches!(denied, tokio_tungstenite::tungstenite::Error::Http(ref response)
        if response.status() == StatusCode::FORBIDDEN)
    );
    let socket = test.websocket(
        "/api/devices/ws?hostId=pool&device=emulator-5554",
        &viewer.token,
    );
    let (mut socket, upgrade) = tokio_tungstenite::connect_async(socket).await.unwrap();
    assert!(
        !upgrade
            .headers()
            .contains_key(header::SEC_WEBSOCKET_PROTOCOL)
    );
    let seen = test.observed().await;
    assert_eq!(seen.path, "/api/devices/ws");
    assert_eq!(
        seen.headers[header::AUTHORIZATION],
        "Bearer fake-routed-token"
    );
    assert_eq!(seen.headers[header::SEC_WEBSOCKET_PROTOCOL], HUB_PROTOCOL);
    for message in [Message::text("data"), Message::binary(b"bytes".as_slice())] {
        socket.send(message.clone()).await.unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            message
        );
    }

    assert!(test.own.access.revoke(&viewer.session_id, now()).unwrap());
    assert!(
        tokio::time::timeout(Duration::from_secs(3), video.frame())
            .await
            .unwrap()
            .is_none()
    );
    let closed = tokio::time::timeout(Duration::from_secs(3), socket.next())
        .await
        .unwrap();
    assert!(!matches!(
        closed,
        Some(Ok(Message::Text(_) | Message::Binary(_)))
    ));
}

struct FakeCommands;

impl HubCommands for FakeCommands {
    fn run<'a>(
        &'a self,
        command: &'a str,
        args: &'a [&'a str],
        limits: ProcessLimits,
    ) -> BoxFuture<'a, std::io::Result<ProcessOutput>> {
        Box::pin(async move {
            assert!(limits.timeout <= Duration::from_secs(20));
            assert!(limits.max_output_bytes > 0);
            let stdout = match (command, args) {
                ("adb", ["devices", "-l"]) => {
                    "List of devices attached\nreal device product:test\noffline offline\n"
                }
                ("adb", ["-s", "real", "shell", "getprop"]) => {
                    "[ro.product.manufacturer]: [Maker]\n[ro.product.model]: [Model]\n[ro.build.version.release]: [16]\n"
                }
                ("adb", ["devices"]) => "List of devices attached\n",
                ("emulator", ["-list-avds"]) => "Pixel_API_36\n",
                _ => panic!("unexpected fake process {command} {args:?}"),
            };
            Ok(ProcessOutput {
                stdout: stdout.into(),
                stderr: String::new(),
                code: 0,
            })
        })
    }
}

fn android(id: &str) -> Device {
    Device {
        id: id.into(),
        name: "Fake Android".into(),
        platform: DevicePlatform::Android,
        version: "Android 16.0".into(),
        booted: true,
        physical: false,
    }
}

#[tokio::test]
async fn hub_operations_use_the_authoritative_boot_id_and_recover_missing_android_inventory() {
    let (origin, mut seen) = fake_hub().await;
    let endpoint = HubEndpoint::new(origin, Some(HUB_TOKEN)).unwrap();
    let operations = HubOperations::new(
        "local".into(),
        endpoint,
        Arc::new(FakeCommands),
        Discovery {
            ios: false,
            android: true,
            avds: true,
        },
    );
    let inventory = operations.list().await.unwrap();
    assert_eq!(inventory.devices.len(), 2);
    assert_eq!(inventory.devices[0].name, "Maker Model");
    assert_eq!(inventory.devices[0].version, "Android 16.0");
    assert_eq!(inventory.devices[1].id, "Pixel_API_36");
    assert!(!inventory.devices[1].booted);

    assert_eq!(
        operations.boot(&android("Pixel_API_36")).await.unwrap(),
        "emulator-5554"
    );
    let error = operations.boot(&android("no-space")).await.unwrap_err();
    assert_eq!(error["_tag"], "DeviceBootError");
    assert_eq!(error["reason"], "disk_space");
    assert_eq!(error["diagnostics"], "No space left on device");
    operations
        .shutdown("emulator-5554", DevicePlatform::Android)
        .await
        .unwrap();
    assert_eq!(
        operations
            .screenshot(&android("emulator-5554"))
            .await
            .unwrap(),
        PNG
    );
    let ios = Device {
        platform: DevicePlatform::Ios,
        ..android("ios-test-id")
    };
    assert_eq!(operations.boot(&ios).await.unwrap(), ios.id);
    operations.attach(&ios).await.unwrap();
    operations
        .shutdown(&ios.id, DevicePlatform::Ios)
        .await
        .unwrap();

    let mut paths = Vec::new();
    while let Ok(request) = seen.try_recv() {
        assert_eq!(
            request.headers[header::AUTHORIZATION],
            "Bearer fake-hub-token"
        );
        paths.push(request.path);
    }
    assert_eq!(
        paths,
        [
            "/api/devices",
            "/api/devices/boot",
            "/api/devices/boot",
            "/api/devices/shutdown",
            "/vendor/serve-emu/api/screenshot?device=emulator-5554",
            "/api/devices/boot",
            "/vendor/serve-sim/grid/api/start",
            "/vendor/serve-sim/grid/api/start",
            "/vendor/serve-sim/grid/api/shutdown",
        ]
    );
}

#[tokio::test]
async fn ios_attach_and_boot_report_a_rejected_stream() {
    let (origin, _seen) = fake_hub().await;
    let operations = HubOperations::new(
        "local".into(),
        HubEndpoint::new(origin, Some(HUB_TOKEN)).unwrap(),
        Arc::new(FakeCommands),
        Discovery {
            ios: true,
            android: false,
            avds: false,
        },
    );
    let device = Device {
        platform: DevicePlatform::Ios,
        ..android("unavailable-stream")
    };

    for error in [
        operations.attach(&device).await.unwrap_err(),
        operations.boot(&device).await.unwrap_err(),
    ] {
        assert_eq!(error["_tag"], "DeviceOperationError");
        assert_eq!(error["operation"], "attach stream");
        assert_eq!(error["reason"], "hub_rejected");
        assert_eq!(
            error["cause"]["error"],
            "The streaming helper could not attach."
        );
    }
}

#[tokio::test]
async fn native_agent_screenshots_require_the_threads_live_device_claim() {
    use tern_server_devices::Request;
    use tern_server_wire::{Answer, encoding::base64url};

    let test = Harness::start().await;
    test.own
        .settings
        .update(&json!({ "patch": { "enableAgentDeviceAccess": true } }))
        .await
        .unwrap();
    let devices = &test.own.devices;
    let open = Request::decode(
        "device.open",
        Some(json!({
            "threadId": "owner", "hostId": "local", "deviceId": "emulator-5554",
            "platform": "android", "boot": false,
        })),
    )
    .unwrap();
    assert!(matches!(
        devices.call_agent(open, None).await,
        Answer::Exit(Ok(_))
    ));
    assert!(
        devices
            .agent_screenshot("another-thread", "local", "emulator-5554")
            .await
            .is_err()
    );
    let captured = devices
        .agent_screenshot("owner", "local", "emulator-5554")
        .await
        .unwrap();
    assert_eq!(captured["device"]["id"], "emulator-5554");
    assert_eq!(base64url(captured["png"].as_str().unwrap()).unwrap(), PNG);
    devices.close_thread("owner").await.unwrap();
    assert!(
        devices
            .agent_screenshot("owner", "local", "emulator-5554")
            .await
            .is_err()
    );
}
