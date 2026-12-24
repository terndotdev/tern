//! Follows one device through the server's hub: its video on threads of its
//! own, and its helper socket for screen changes and input.
//!
//! A device that folds is read one stream per screen, and the one the hinge
//! turns on is shown, so a fold switches the picture at once.
//!
//! An Android device streams over one socket instead, which carries its video
//! as Annex B frames and takes its input as JSON.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc as sync_mpsc};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tern_backend::Events;
use tern_core::{Endpoint, transport};
use tern_protocol::device::DevicePlatform;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;

use crate::device::{
    AnnexbFeed, AvccChunk, AvccDemuxer, DecodeGate, Feed, HelperMessage, HubUrls, Screens,
    android_hub_url, android_keyframe_request, hub_urls, is_video_session, read_helper_message,
};
use crate::device_video::{Decoder, Rotator};
use crate::server::DeviceEvent;

const RETRY_DELAY: Duration = Duration::from_secs(1);
/// How long the video waits for the hub to say whether the device folds
/// before it reads the main stream. The hub says so within a moment.
const FEEDS_WAIT: Duration = Duration::from_secs(2);

/// What the helper socket learns and the video threads read.
#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    screens: Screens,
}

/// A device being followed. Dropping it stops every part.
pub struct DeviceStream {
    shared: Arc<Shared>,
    input: mpsc::UnboundedSender<Vec<u8>>,
    helper: tokio::task::JoinHandle<()>,
}

impl Drop for DeviceStream {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.helper.abort();
    }
}

impl DeviceStream {
    /// Starts following `device`. Call from within a Tokio runtime.
    pub fn start(
        endpoint: &Endpoint,
        base_path: &str,
        device: String,
        platform: DevicePlatform,
        events: Events,
    ) -> Self {
        if platform == DevicePlatform::Android {
            return Self::start_android(endpoint, base_path, device, events);
        }
        let urls = hub_urls(&endpoint.origin, base_path, &device);
        let token = endpoint.bearer_token.clone();
        let shared = Arc::new(Shared::default());
        let (planner, plans) = sync_mpsc::channel();
        {
            let (urls, token, shared, events, device) = (
                urls.clone(),
                token.clone(),
                shared.clone(),
                events.clone(),
                device.clone(),
            );
            std::thread::spawn(move || videos(urls, token, shared, plans, events, device));
        }
        let (input, inputs) = mpsc::unbounded_channel();
        let helper = tokio::spawn(helper(
            urls,
            token,
            shared.clone(),
            planner,
            events,
            device,
            inputs,
        ));
        Self {
            shared,
            input,
            helper,
        }
    }

    /// Follows an Android device: its socket on a task, its video decoded
    /// on a thread of its own.
    fn start_android(endpoint: &Endpoint, base_path: &str, device: String, events: Events) -> Self {
        let url = android_hub_url(&endpoint.origin, base_path, &device);
        let token = endpoint.bearer_token.clone();
        let shared = Arc::new(Shared::default());
        let (input, inputs) = mpsc::unbounded_channel();
        let (packets, received) = sync_mpsc::channel();
        {
            let (shared, events, device, input) = (
                shared.clone(),
                events.clone(),
                device.clone(),
                input.clone(),
            );
            std::thread::spawn(move || android_video(received, input, &shared, &events, &device));
        }
        let helper = tokio::spawn(android_socket(url, token, packets, events, device, inputs));
        Self {
            shared,
            input,
            helper,
        }
    }

    /// Sends a helper message, such as a touch.
    pub fn send(&self, message: Vec<u8>) {
        let _ = self.input.send(message);
    }
}

/// Runs a reader for each stream the hub has for the device, and replaces
/// them when that changes, until the device is no longer followed.
fn videos(
    urls: HubUrls,
    token: String,
    shared: Arc<Shared>,
    plans: sync_mpsc::Receiver<Vec<Feed>>,
    events: Events,
    device: String,
) {
    let mut plan = match plans.recv_timeout(FEEDS_WAIT) {
        Ok(plan) => plan,
        Err(sync_mpsc::RecvTimeoutError::Timeout) => vec![Feed::Main],
        Err(sync_mpsc::RecvTimeoutError::Disconnected) => return,
    };
    loop {
        let readers: Vec<Arc<AtomicBool>> = plan
            .iter()
            .map(|&feed| {
                let stop = Arc::new(AtomicBool::new(false));
                let (url, token, shared, events, device, own) = (
                    urls.feed(feed),
                    token.clone(),
                    shared.clone(),
                    events.clone(),
                    device.clone(),
                    stop.clone(),
                );
                std::thread::spawn(move || {
                    video(&url, feed, &token, &own, &shared, &events, &device)
                });
                stop
            })
            .collect();
        // The helper sends a plan only when it changes, and goes away with
        // the stream.
        let next = plans.recv().ok();
        for reader in readers {
            reader.store(true, Ordering::Relaxed);
        }
        match next {
            Some(next) if !shared.stop.load(Ordering::Relaxed) => plan = next,
            _ => return,
        }
    }
}

/// Reads one stream until stopped, reconnecting when it ends.
fn video(
    url: &str,
    feed: Feed,
    token: &str,
    own: &AtomicBool,
    shared: &Shared,
    events: &Events,
    device: &str,
) {
    let stopped = || own.load(Ordering::Relaxed) || shared.stop.load(Ordering::Relaxed);
    let agent: ureq::Agent = match transport::agent(url) {
        Ok(agent) => agent.build().into(),
        Err(error) => {
            events.send(DeviceEvent::Status(device.to_owned(), error.to_string()));
            return;
        }
    };
    let mut rotator = Rotator::new();
    while !stopped() {
        let response = agent
            .get(url)
            .header("authorization", &format!("Bearer {token}"))
            .call();
        let mut response = match response {
            Ok(response) if response.status().is_success() => response,
            Ok(response) => {
                events.send(DeviceEvent::Status(
                    device.to_owned(),
                    format!("The device stream answered {}.", response.status()),
                ));
                std::thread::sleep(RETRY_DELAY);
                continue;
            }
            Err(error) => {
                events.send(DeviceEvent::Status(device.to_owned(), error.to_string()));
                std::thread::sleep(RETRY_DELAY);
                continue;
            }
        };
        let mut body = response.body_mut().as_reader();
        let mut demuxer = AvccDemuxer::default();
        let mut gate = DecodeGate::default();
        let mut decoder: Option<Decoder> = None;
        let mut buffer = vec![0; 64 * 1024];
        while !stopped() {
            let read = match body.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            for chunk in demuxer.push(&buffer[..read]) {
                let (frame, keyframe) = match chunk {
                    AvccChunk::Description(avcc) => {
                        if gate.describe(&avcc) {
                            decoder = Decoder::new(&avcc);
                            if decoder.is_none() {
                                gate.failed();
                            }
                        }
                        continue;
                    }
                    AvccChunk::Keyframe(frame) => (frame, true),
                    AvccChunk::Delta(frame) => (frame, false),
                    AvccChunk::End(_) => return,
                    AvccChunk::Seed(_) => continue,
                };
                if !gate.admits(keyframe) {
                    continue;
                }
                // A hidden screen's frames still decode, so its picture is
                // ready the moment a fold shows it.
                let Some(decoded) = decoder.as_mut().and_then(|d| d.decode(&frame, feed)) else {
                    continue;
                };
                shared.screens.show_frame(
                    feed,
                    decoded.size(),
                    |degrees| match rotator.as_mut() {
                        Some(rotator) => rotator.rotate(&decoded, degrees),
                        None => Some(decoded),
                    },
                    stopped,
                    |shown| events.send(DeviceEvent::Frame(device.to_owned(), shown)),
                );
            }
        }
        std::thread::sleep(RETRY_DELAY);
    }
}

/// Keeps the helper socket open: screen changes in, input out.
async fn helper(
    urls: HubUrls,
    token: String,
    shared: Arc<Shared>,
    planner: sync_mpsc::Sender<Vec<Feed>>,
    events: Events,
    device: String,
    mut inputs: mpsc::UnboundedReceiver<Vec<u8>>,
) {
    let mut plan: Option<Vec<Feed>> = None;
    loop {
        let Ok(mut request) = urls.helper.as_str().into_client_request() else {
            return;
        };
        if let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) {
            request.headers_mut().insert(AUTHORIZATION, value);
        }
        let socket = match transport::websocket(request, None).await {
            Ok(socket) => socket,
            Err(_) => {
                tokio::time::sleep(RETRY_DELAY).await;
                continue;
            }
        };
        let (mut sink, mut stream) = socket.split();
        loop {
            tokio::select! {
                message = stream.next() => match message {
                    Some(Ok(Message::Binary(bytes))) => match read_helper_message(&bytes) {
                        HelperMessage::Screen(screen) => {
                            shared.screens.record(&screen);
                            if let Some(feeds) = screen.feeds()
                                && plan.as_ref() != Some(&feeds)
                            {
                                plan = Some(feeds.clone());
                                let _ = planner.send(feeds);
                            }
                            events.send(DeviceEvent::Screen(device.clone(), screen));
                        }
                        HelperMessage::InputAdmitted | HelperMessage::Other => {}
                    },
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break,
                },
                Some(input) = inputs.recv() => {
                    if sink.send(Message::Binary(input.into())).await.is_err() {
                        break;
                    }
                }
            }
        }
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

/// What the Android socket hands the video thread.
enum Packet {
    Video(Vec<u8>),
    /// The encoder restarted or the socket reconnected: the stream is
    /// described anew.
    Restart,
}

/// Keeps an Android device's socket open: video in, input out.
async fn android_socket(
    url: String,
    token: String,
    packets: sync_mpsc::Sender<Packet>,
    events: Events,
    device: String,
    mut inputs: mpsc::UnboundedReceiver<Vec<u8>>,
) {
    let text = |bytes: Vec<u8>| Message::Text(String::from_utf8_lossy(&bytes).into_owned().into());
    loop {
        let Ok(mut request) = url.as_str().into_client_request() else {
            return;
        };
        if let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) {
            request.headers_mut().insert(AUTHORIZATION, value);
        }
        let socket = match transport::websocket(request, None).await {
            Ok(socket) => socket,
            Err(error) => {
                events.send(DeviceEvent::Status(device.clone(), error.to_string()));
                tokio::time::sleep(RETRY_DELAY).await;
                continue;
            }
        };
        let (mut sink, mut stream) = socket.split();
        if packets.send(Packet::Restart).is_err() {
            return;
        }
        // A decoder can only start at a keyframe.
        let _ = sink.send(text(android_keyframe_request())).await;
        loop {
            tokio::select! {
                message = stream.next() => match message {
                    Some(Ok(Message::Binary(bytes))) => {
                        if packets.send(Packet::Video(bytes.to_vec())).is_err() {
                            return;
                        }
                    }
                    Some(Ok(Message::Text(message))) if is_video_session(&message) => {
                        if packets.send(Packet::Restart).is_err() {
                            return;
                        }
                        let _ = sink.send(text(android_keyframe_request())).await;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break,
                },
                Some(input) = inputs.recv() => {
                    if sink.send(text(input)).await.is_err() {
                        break;
                    }
                }
            }
        }
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

/// Decodes an Android device's video until the device is no longer
/// followed. Its frames come upright, so none is turned.
fn android_video(
    packets: sync_mpsc::Receiver<Packet>,
    input: mpsc::UnboundedSender<Vec<u8>>,
    shared: &Shared,
    events: &Events,
    device: &str,
) {
    let mut feed = AnnexbFeed::default();
    let mut gate = DecodeGate::default();
    let mut decoder: Option<Decoder> = None;
    let mut asked = None::<std::time::Instant>;
    while let Ok(packet) = packets.recv() {
        if shared.stop.load(Ordering::Relaxed) {
            return;
        }
        let bytes = match packet {
            Packet::Video(bytes) => bytes,
            Packet::Restart => {
                feed.restart();
                gate.failed();
                decoder = None;
                continue;
            }
        };
        for chunk in feed.push(&bytes) {
            let (frame, keyframe) = match chunk {
                AvccChunk::Description(avcc) => {
                    if gate.describe(&avcc) {
                        decoder = Decoder::new(&avcc);
                        if decoder.is_none() {
                            gate.failed();
                        }
                    }
                    continue;
                }
                AvccChunk::Keyframe(frame) => (frame, true),
                AvccChunk::Delta(frame) => (frame, false),
                AvccChunk::Seed(_) | AvccChunk::End(_) => continue,
            };
            if !gate.admits(keyframe) {
                // Waiting for a keyframe: ask again now and then.
                if asked.is_none_or(|at| at.elapsed() >= RETRY_DELAY) {
                    asked = Some(std::time::Instant::now());
                    let _ = input.send(android_keyframe_request());
                }
                continue;
            }
            if let Some(decoded) = decoder.as_mut().and_then(|d| d.decode(&frame, Feed::Main)) {
                events.send(DeviceEvent::Frame(device.to_owned(), decoded));
            }
        }
    }
}
