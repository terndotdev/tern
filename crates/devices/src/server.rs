//! What the devices feature asks of the server and hears from it, on the
//! backend's call and subscribe: the device calls, the device state, and
//! the device a thread shows, followed through the hub.

use tern_backend::{Backend, Sink};
use tern_core::{Endpoint, RpcError, Unique};
use tern_protocol::device::{
    DEVICE_ACTION, DEVICE_CLOSE, DEVICE_CONFIGURE, DEVICE_DETAIL, DEVICE_LIST, DEVICE_OPEN,
    DEVICE_SHUTDOWN, DeviceActionInput, DeviceCloseInput, DeviceConfigureInput, DeviceDetail,
    DeviceDetailInput, DeviceError, DeviceListInput, DeviceOpenInput, DevicePlatform,
    DeviceServiceState, DeviceSession, DeviceShutdownInput, SUBSCRIBE_DEVICE_STATE,
};

use crate::DeviceKey;
use crate::device::ScreenConfig;

/// What the devices feature hears from the server and its hub, sent to the
/// [`Sink`] that [`follow_state`] is given.
#[derive(Debug)]
pub enum DeviceEvent {
    /// The server's devices and which thread has which open.
    State(DeviceServiceState),
    /// How a followed simulator's screen is set up now, by its UDID. Only
    /// the macOS device stream sends it.
    Screen(String, ScreenConfig),
    /// Why a followed simulator's video is not coming.
    Status(String, String),
    /// The text sent to a followed simulator could not be pasted there.
    PasteFailed(String),
    /// A picture of a followed simulator, upright.
    #[cfg(target_os = "macos")]
    Frame(String, crate::device_video::Frame),
}

/// A device call. The state after it arrives as [`DeviceEvent::State`].
/// [`open`] opens a device.
#[derive(Debug)]
pub enum DeviceCall {
    Configure(DeviceConfigureInput),
    List(DeviceListInput),
    Close(DeviceCloseInput),
    Shutdown(DeviceShutdownInput),
}

/// Why a device call failed: one of the server's device errors, or another
/// failure in its words.
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceCallError {
    Device(DeviceError),
    Other(String),
}

impl From<RpcError> for DeviceCallError {
    fn from(error: RpcError) -> Self {
        match &error {
            RpcError::Failed(value) => serde_json::from_value(value.clone())
                .map(DeviceCallError::Device)
                .unwrap_or_else(|_| DeviceCallError::Other(error.to_string())),
            _ => DeviceCallError::Other(error.to_string()),
        }
    }
}

/// Follows the server's devices on every connection. Each state arrives as
/// [`DeviceEvent::State`]. A server without devices refuses the stream;
/// nothing else depends on it. Every [`DeviceEvent`] goes to `events`, those
/// of [`follow_simulator`] too, so the app calls this as it starts a backend,
/// before anything else here.
pub fn follow_state(backend: &Backend, events: Sink<DeviceEvent>) {
    #[cfg(target_os = "macos")]
    {
        let events = events.clone();
        backend.with(move |watched: &mut Watched, _| watched.events = Some(events));
    }
    backend.subscribe(
        SUBSCRIBE_DEVICE_STATE,
        serde_json::json!({}),
        move |state: DeviceServiceState, watched: &mut Watched| {
            if let Some(base) = &state.hub_base_path {
                watched.hub_base_path = base.clone();
            }
            let _ = events.send(DeviceEvent::State(state));
        },
    );
}

/// Asks the server to set up, list, close or turn off devices. The call is
/// sent at once; the answer says whether the server did it.
pub fn call(
    backend: &Backend,
    call: DeviceCall,
) -> impl Future<Output = Result<(), DeviceCallError>> + use<> {
    let answer = match call {
        DeviceCall::Configure(input) => {
            backend.call::<_, serde_json::Value>(DEVICE_CONFIGURE, input)
        }
        DeviceCall::List(input) => backend.call(DEVICE_LIST, input),
        DeviceCall::Close(input) => backend.call(DEVICE_CLOSE, input),
        DeviceCall::Shutdown(input) => backend.call(DEVICE_SHUTDOWN, input),
    };
    async move {
        match answer.await {
            Ok(result) => result.map(drop).map_err(DeviceCallError::from),
            Err(_) => Err(DeviceCallError::Other("the connection closed".into())),
        }
    }
}

/// Opens a device for a thread, starting it first when it is off. The answer
/// names the device that is open: an emulator that was off is listed by its
/// name, and has another id once it runs.
pub fn open(
    backend: &Backend,
    input: DeviceOpenInput,
) -> impl Future<Output = Result<DeviceKey, DeviceCallError>> + use<> {
    let answer = backend.call::<_, DeviceSession>(DEVICE_OPEN, input);
    async move {
        match answer.await {
            Ok(result) => result
                .map(|session| DeviceKey::of_session(&session))
                .map_err(DeviceCallError::from),
            Err(_) => Err(DeviceCallError::Other("the connection closed".into())),
        }
    }
}

/// Reads the settings of a device on the machine it runs on.
pub fn detail(
    backend: &Backend,
    input: DeviceDetailInput,
) -> impl Future<Output = Result<DeviceDetail, DeviceCallError>> + use<> {
    detail_call(backend.call(DEVICE_DETAIL, input))
}

/// Changes a setting of a device, and answers its settings after.
pub fn act(
    backend: &Backend,
    input: DeviceActionInput,
) -> impl Future<Output = Result<DeviceDetail, DeviceCallError>> + use<> {
    detail_call(backend.call(DEVICE_ACTION, input))
}

async fn detail_call<E>(
    answer: impl Future<Output = Result<Result<DeviceDetail, RpcError>, E>>,
) -> Result<DeviceDetail, DeviceCallError> {
    match answer.await {
        Ok(result) => result.map_err(DeviceCallError::from),
        Err(_) => Err(DeviceCallError::Other("the connection closed".into())),
    }
}

/// Why a screenshot did not come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenshotError {
    /// The hub answered with this HTTP status.
    Status(u16),
    /// The answer held no whole PNG.
    Incomplete,
    /// The hub could not be reached.
    Failed,
}

/// An Android feed belongs to one view and one authenticated connection.
/// Closing the view drops the receiver, even during a dial, decode or retry.
pub fn android(
    backend: &Backend,
    session: tern_backend::Session,
    device: String,
    host: String,
) -> tokio::sync::mpsc::Receiver<crate::android::Update> {
    let (send, read) = tokio::sync::mpsc::channel(1);
    backend.with(move |watched: &mut Watched, endpoint| {
        if !session.is_connected() || send.is_closed() {
            return;
        }
        let Some(url) = crate::device::android_hub_url(
            &endpoint.origin,
            &watched.hub_base_path,
            &device,
            &host,
        ) else {
            return;
        };
        let token = endpoint.bearer_token.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                () = send.closed() => {}
                () = session.disconnected() => {}
                () = crate::android::follow(url, token, &send) => {}
            }
        });
    });
    read
}

/// Whether an iOS simulator's live view is available on this computer.
pub const IOS_LIVE_VIEW_AVAILABLE: bool = cfg!(target_os = "macos");

/// Takes a picture of `device`'s screen through the hub, as a PNG.
/// The hub captures the still directly, independent of the video stream.
pub fn screenshot(
    backend: &Backend,
    host: String,
    device: String,
    platform: DevicePlatform,
) -> impl Future<Output = Result<Vec<u8>, ScreenshotError>> + use<> {
    let session = backend.session();
    let (reply, answer) = tokio::sync::oneshot::channel();
    if let Some(connection) = session.clone() {
        backend.with(move |watched: &mut Watched, endpoint| {
            // A queued request may reach the backend after a reconnect.
            if reply.is_closed() || !connection.is_connected() {
                return;
            }
            let Some(url) = crate::device::screenshot_url(
                &endpoint.origin,
                &watched.hub_base_path,
                &device,
                &host,
                platform,
            ) else {
                let _ = reply.send(Err(ScreenshotError::Failed));
                return;
            };
            let token = endpoint.bearer_token.clone();
            // ureq blocks; the backend's thread must not wait on it. If the
            // worker cannot start, dropping its closure closes the reply.
            let _ = std::thread::Builder::new()
                .name("tern-device-screenshot".into())
                .spawn(move || {
                    let _ = reply.send(post_screenshot(&url, &token));
                });
        });
    }
    async move {
        let session = session.ok_or(ScreenshotError::Failed)?;
        tokio::select! {
            result = answer => result.unwrap_or(Err(ScreenshotError::Failed)),
            () = session.disconnected() => Err(ScreenshotError::Failed),
        }
    }
}

fn post_screenshot(url: &str, token: &str) -> Result<Vec<u8>, ScreenshotError> {
    use std::io::Read as _;
    use std::time::Duration;

    let agent: ureq::Agent = tern_core::transport::agent(url)
        .map_err(|_| ScreenshotError::Failed)?
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into();
    let response = agent
        .post(url)
        .header("authorization", &format!("Bearer {token}"))
        .send_empty()
        .map_err(|_| ScreenshotError::Failed)?;
    if !response.status().is_success() {
        return Err(ScreenshotError::Status(response.status().as_u16()));
    }
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|_| ScreenshotError::Failed)?;
    crate::device::extract_png(&bytes)
        .map(<[u8]>::to_vec)
        .ok_or(ScreenshotError::Incomplete)
}

/// What the tools read from the hub while they show. Dropping it stops
/// the reading.
pub type HubFeed<T> = tokio::sync::mpsc::UnboundedReceiver<T>;

/// Follows the app in front of a simulator, as the hub tells it: `None`
/// when none is. An emulator's comes with its settings instead, so its
/// feed is empty.
pub fn follow_foreground(
    backend: &Backend,
    device: &str,
    platform: DevicePlatform,
) -> HubFeed<Option<String>> {
    follow_events(
        backend,
        platform,
        (platform == DevicePlatform::Ios).then(|| crate::hub::foreground_path(device)),
        crate::hub::foreground_message,
    )
}

/// Follows a simulator's event log: entries, and whether they replace the
/// log. Only a simulator's hub keeps one.
pub fn follow_event_log(
    backend: &Backend,
    device: &str,
    platform: DevicePlatform,
) -> HubFeed<(Vec<crate::hub::EventLogEntry>, bool)> {
    follow_events(
        backend,
        platform,
        (platform == DevicePlatform::Ios).then(|| crate::hub::event_log_path(device)),
        crate::hub::event_log_message,
    )
}

/// Reads the frames of `device`'s accessibility elements every two
/// seconds. A failed read sends nothing, so the last frames stay.
pub fn follow_ax(
    backend: &Backend,
    device: &str,
    platform: DevicePlatform,
) -> HubFeed<Vec<crate::hub::AxElement>> {
    let (feed, read) = tokio::sync::mpsc::unbounded_channel();
    #[cfg(target_os = "macos")]
    {
        let path = crate::hub::ax_path(device, platform);
        backend.with(move |watched: &mut Watched, endpoint| {
            let url =
                crate::hub::vendor_url(&endpoint.origin, &watched.hub_base_path, platform, &path);
            let token = endpoint.bearer_token.clone();
            // ureq blocks; the backend's thread must not wait on it.
            std::thread::spawn(move || hub::poll_ax(&url, &token, platform, &feed));
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (backend, device, platform, feed);
    read
}

/// Follows the hub's server-sent events at `path`, each message read by
/// `read`. No path follows nothing.
fn follow_events<T: Send + 'static>(
    backend: &Backend,
    platform: DevicePlatform,
    path: Option<String>,
    read: fn(&str) -> Option<T>,
) -> HubFeed<T> {
    let (feed, received) = tokio::sync::mpsc::unbounded_channel();
    #[cfg(target_os = "macos")]
    if let Some(path) = path {
        backend.with(move |watched: &mut Watched, endpoint| {
            let url =
                crate::hub::vendor_url(&endpoint.origin, &watched.hub_base_path, platform, &path);
            let token = endpoint.bearer_token.clone();
            std::thread::spawn(move || hub::follow_events(&url, &token, &feed, read));
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (backend, platform, path, read, feed);
    received
}

/// The hub's streams on threads of their own. Each stops once its feed is
/// dropped.
#[cfg(target_os = "macos")]
mod hub {
    use std::io::{BufRead as _, BufReader, Read as _};
    use std::time::Duration;

    use tern_protocol::device::DevicePlatform;
    use tokio::sync::mpsc::UnboundedSender;

    const RETRY_DELAY: Duration = Duration::from_secs(1);
    /// A stream is read again this often, so one whose feed was dropped
    /// while the hub was quiet ends in time.
    const STREAM_SPAN: Duration = Duration::from_secs(60);
    const READ_TIMEOUT: Duration = Duration::from_secs(10);

    /// An agent for `url` on the connected server, or `None` when tern cannot
    /// reach it, which the connection's own status says.
    fn agent(url: &str, body: Duration) -> Option<ureq::Agent> {
        let agent = tern_core::transport::agent(url)
            .ok()?
            .timeout_connect(Some(READ_TIMEOUT))
            .timeout_recv_response(Some(READ_TIMEOUT))
            .timeout_recv_body(Some(body));
        Some(agent.build().into())
    }

    pub(super) fn follow_events<T>(
        url: &str,
        token: &str,
        feed: &UnboundedSender<T>,
        read: fn(&str) -> Option<T>,
    ) {
        let Some(agent) = agent(url, STREAM_SPAN) else {
            return;
        };
        while !feed.is_closed() {
            let response = agent
                .get(url)
                .header("authorization", &format!("Bearer {token}"))
                .header("accept", "text/event-stream")
                .call();
            if let Ok(response) = response
                && response.status().is_success()
            {
                let mut events = crate::hub::EventStream::default();
                for line in BufReader::new(response.into_body().into_reader()).lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    if feed.is_closed() {
                        return;
                    }
                    let Some(message) = events.line(&line).as_deref().and_then(read) else {
                        continue;
                    };
                    if feed.send(message).is_err() {
                        return;
                    }
                }
            }
            // The stream ran its span, ended or failed: read it again soon,
            // as an `EventSource` reconnects.
            std::thread::sleep(RETRY_DELAY);
        }
    }

    pub(super) fn poll_ax(
        url: &str,
        token: &str,
        platform: DevicePlatform,
        feed: &UnboundedSender<Vec<crate::hub::AxElement>>,
    ) {
        let Some(agent) = agent(url, READ_TIMEOUT) else {
            return;
        };
        let every = Duration::from_secs(crate::hub::AX_POLL_SECONDS);
        while !feed.is_closed() {
            let tree = agent
                .get(url)
                .header("authorization", &format!("Bearer {token}"))
                .call()
                .ok()
                .filter(|response| response.status().is_success())
                .and_then(|response| {
                    let mut text = String::new();
                    response
                        .into_body()
                        .into_reader()
                        .read_to_string(&mut text)
                        .ok()?;
                    serde_json::from_str::<serde_json::Value>(&text).ok()
                });
            if let Some(tree) = tree
                && feed.send(crate::hub::ax_elements(platform, &tree)).is_err()
            {
                return;
            }
            std::thread::sleep(every);
        }
    }
}

/// An iOS simulator followed through the hub, until this is dropped.
pub struct Following {
    backend: Backend,
    id: Unique,
}

impl Drop for Following {
    fn drop(&mut self) {
        let id = self.id;
        self.backend.with(move |watched: &mut Watched, _| {
            watched.streams.retain(|stream| stream.id != id);
        });
    }
}

/// Follows the simulator `device` through the hub, beside the others that are
/// followed. Its pictures arrive as [`DeviceEvent::Frame`] and its screen
/// changes as [`DeviceEvent::Screen`]. Away from macOS nothing comes.
pub fn follow_simulator(backend: &Backend, device: String) -> Following {
    let id = Unique::fresh();
    backend.with(move |watched: &mut Watched, endpoint| {
        watched.follow(id, endpoint, device);
    });
    Following {
        backend: backend.clone(),
        id,
    }
}

/// Sends input, such as a touch, to the followed simulator `device`.
pub fn send_input(backend: &Backend, device: String, message: Vec<u8>) {
    backend.with(move |watched: &mut Watched, _| watched.send(&device, message));
}

/// A followed simulator, on the backend's thread.
struct Stream {
    id: Unique,
    #[cfg(target_os = "macos")]
    device: String,
    #[cfg(target_os = "macos")]
    video: crate::device_stream::DeviceStream,
}

/// The simulators being followed, kept on the backend's thread across
/// connections like the open thread.
struct Watched {
    /// Where the UI hears of the simulators, once [`follow_state`] said.
    #[cfg(target_os = "macos")]
    events: Option<Sink<DeviceEvent>>,
    hub_base_path: String,
    streams: Vec<Stream>,
}

impl Default for Watched {
    fn default() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            events: None,
            hub_base_path: "/api/device-hub".into(),
            streams: Vec::new(),
        }
    }
}

impl Watched {
    #[cfg(target_os = "macos")]
    fn follow(&mut self, id: Unique, endpoint: &Endpoint, device: String) {
        let Some(events) = self.events.clone() else {
            return;
        };
        let video = crate::device_stream::DeviceStream::start(
            endpoint,
            &self.hub_base_path,
            device.clone(),
            events,
        );
        self.streams.push(Stream { id, device, video });
    }

    #[cfg(not(target_os = "macos"))]
    fn follow(&mut self, id: Unique, _: &Endpoint, _: String) {
        self.streams.push(Stream { id });
    }

    #[cfg(target_os = "macos")]
    fn send(&self, device: &str, message: Vec<u8>) {
        if let Some(stream) = self.streams.iter().find(|stream| stream.device == device) {
            stream.video.send(message);
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn send(&self, _: &str, _: Vec<u8>) {}
}

/// What the Mac app tab hears from this Mac's server
/// (`tern_protocol::mac_app`), sent to the [`Sink`] that
/// [`follow_mac_app_requests`] is given.
#[derive(Debug, Clone, PartialEq)]
pub enum MacAppEvent {
    /// The request stream opened, and the server knows no window: share it.
    Ready,
    /// Do `action` on window `window_id`, then answer `request_id` with
    /// [`respond_mac_app`].
    Request {
        request_id: String,
        window_id: u32,
        action: tern_protocol::mac_app::MacAppAction,
    },
}

/// The request stream's state on the backend's thread, which needs none.
#[derive(Default)]
struct MacAppRequests;

/// Follows the requests agents and clients send the Mac app tab, on every
/// connection. Only this Mac's server should get the tab's window, so the
/// app follows only its stream. A server without the stream refuses it, and
/// nothing else depends on it.
pub fn follow_mac_app_requests(backend: &Backend, events: Sink<MacAppEvent>) {
    use tern_protocol::mac_app::{AgentRequestItem, SUBSCRIBE_AGENT_REQUESTS};
    backend.subscribe(
        SUBSCRIBE_AGENT_REQUESTS,
        serde_json::json!({}),
        move |item: AgentRequestItem, _: &mut MacAppRequests| {
            let _ = events.send(match item {
                AgentRequestItem::Ready => MacAppEvent::Ready,
                AgentRequestItem::Request {
                    request_id,
                    window_id,
                    action,
                } => MacAppEvent::Request {
                    request_id,
                    window_id,
                    action,
                },
            });
        },
    );
}

/// Tells this Mac's server the window the Mac app tab mirrors, or that it
/// mirrors none. The answer says whether the server took it.
pub fn share_mac_app(
    backend: &Backend,
    window: Option<tern_protocol::mac_app::SharedWindow>,
) -> impl Future<Output = Result<(), String>> + use<> {
    let answer = backend.call::<_, serde_json::Value>(
        tern_protocol::mac_app::SHARE,
        tern_protocol::mac_app::ShareInput { window },
    );
    async move {
        match answer.await {
            Ok(result) => result.map(drop).map_err(|error| error.to_string()),
            Err(_) => Err("the connection closed".into()),
        }
    }
}

/// Answers request `request_id` with what the tab did, or why it did not.
pub fn respond_mac_app(
    backend: &Backend,
    request_id: String,
    outcome: Result<serde_json::Value, String>,
) -> impl Future<Output = Result<(), String>> + use<> {
    let (result, error) = match outcome {
        Ok(result) => (Some(result), None),
        Err(error) => (None, Some(error)),
    };
    let answer = backend.call::<_, serde_json::Value>(
        tern_protocol::mac_app::RESPOND,
        tern_protocol::mac_app::RespondInput {
            request_id,
            result,
            error,
        },
    );
    async move {
        match answer.await {
            Ok(result) => result.map(drop).map_err(|error| error.to_string()),
            Err(_) => Err("the connection closed".into()),
        }
    }
}

#[cfg(test)]
mod screenshot_tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;

    fn serve_once(response: Vec<u8>) -> (String, thread::JoinHandle<Vec<String>>) {
        let socket = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let endpoint = format!("ws://{}", socket.local_addr().unwrap());
        socket.set_nonblocking(true).unwrap();
        let served = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut connection = loop {
                match socket.accept() {
                    Ok((connection, _)) => break connection,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("fixture failed to accept: {error}"),
                }
            };
            // On Windows the accepted socket inherits the nonblocking listener mode.
            connection.set_nonblocking(false).unwrap();
            connection
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            connection
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let headers: Vec<_> = BufReader::new(&mut connection)
                .lines()
                .map(Result::unwrap)
                .take_while(|line| !line.is_empty())
                .collect();
            connection.write_all(&response).unwrap();
            headers
        });
        (endpoint, served)
    }

    #[tokio::test]
    async fn a_screenshot_completes_when_the_backend_is_offline() {
        let result = screenshot(
            &Backend::unconnected(),
            "local".into(),
            "fixture".into(),
            DevicePlatform::Ios,
        )
        .await;
        assert_eq!(result, Err(ScreenshotError::Failed));
    }

    #[test]
    fn a_screenshot_posts_to_the_hub_and_returns_its_png() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\0\0\0\0";
        let mut reply = format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            png.len()
        )
        .into_bytes();
        reply.extend_from_slice(png);
        let (origin, served) = serve_once(reply);
        let url = crate::device::screenshot_url(
            &origin,
            "/test-hub",
            "fixture",
            "remote a",
            DevicePlatform::Android,
        )
        .unwrap();
        assert_eq!(post_screenshot(&url, "fixture-only").unwrap(), png);
        let headers = served.join().unwrap();
        assert_eq!(
            headers.first().map(String::as_str),
            Some(
                "POST /test-hub/vendor/serve-emu/api/screenshot?device=fixture&hostId=remote%20a HTTP/1.1"
            )
        );
        assert!(
            headers
                .iter()
                .any(|line| line.eq_ignore_ascii_case("authorization: Bearer fixture-only"))
        );
    }

    #[test]
    fn a_screenshot_does_not_follow_a_hub_redirect() {
        let other = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        other.set_nonblocking(true).unwrap();
        let address = other.local_addr().unwrap();
        let reply = format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{address}/other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (origin, served) = serve_once(reply.into_bytes());
        let url = crate::device::screenshot_url(
            &origin,
            "/test-hub",
            "fixture",
            "remote a",
            DevicePlatform::Ios,
        )
        .unwrap();
        assert_eq!(
            post_screenshot(&url, "fixture-only"),
            Err(ScreenshotError::Status(307))
        );
        served.join().unwrap();
        assert_eq!(
            other.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
