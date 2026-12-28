//! An Android screen uses a single authenticated hub socket for Annex B
//! video and JSON input. Each connection and each encoder restart has its
//! own input channel. A gesture cannot outlive the picture it targeted.
#[cfg(not(target_os = "macos"))]
mod ffmpeg;
pub mod input;

use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use tern_core::transport;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::{
    Message, client::IntoClientRequest, http::header::AUTHORIZATION, protocol::WebSocketConfig,
};

use crate::device::{
    AnnexbFeed, AvccChunk, DecodeGate, android_keyframe_request, is_video_session,
};
#[cfg(target_os = "macos")]
pub use crate::device_video::Frame;
#[cfg(not(target_os = "macos"))]
use ffmpeg::Decoder;
#[cfg(not(target_os = "macos"))]
pub use ffmpeg::Frame;

const RETRY: Duration = Duration::from_secs(1);
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_PACKET: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Missing,
    Decoder,
    Disconnected,
}

pub enum Update {
    Frame(Frame, mpsc::Sender<Vec<u8>>),
    Offline(Problem),
}

pub(crate) async fn follow(url: String, token: String, updates: &mpsc::Sender<Update>) {
    loop {
        let error = match connected(&url, &token, updates).await {
            Ok(()) => return,
            Err(error) => error,
        };
        if updates.send(Update::Offline(error)).await.is_err() {
            return;
        }
        tokio::time::sleep(if error == Problem::Missing {
            Duration::from_secs(30)
        } else {
            RETRY
        })
        .await;
    }
}

fn text(bytes: Vec<u8>) -> Message {
    Message::Text(String::from_utf8_lossy(&bytes).into_owned().into())
}

async fn connected(url: &str, token: &str, updates: &mpsc::Sender<Update>) -> Result<(), Problem> {
    let failed = Problem::Disconnected;
    let mut request = url.into_client_request().map_err(|_| failed)?;
    let mut bearer =
        tokio_tungstenite::tungstenite::http::HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| failed)?;
    bearer.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, bearer);
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_PACKET))
        .max_frame_size(Some(MAX_PACKET));
    let mut socket = timeout(TIMEOUT, transport::websocket(request, Some(config)))
        .await
        .map_err(|_| failed)?
        .map_err(|_| failed)?;
    let mut video = Video::default();
    let (mut input, mut inputs) = mpsc::channel(256);
    let mut first = tokio::time::Instant::now() + TIMEOUT;
    let mut streaming = false;
    let mut asked = tokio::time::Instant::now();
    timeout(TIMEOUT, socket.send(text(android_keyframe_request())))
        .await
        .map_err(|_| failed)?
        .map_err(|_| failed)?;
    loop {
        let send = tokio::select! {
            message = socket.next() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    let picture = timeout(TIMEOUT, video.push(&bytes)).await.map_err(|_| Problem::Decoder)??;
                    if let Some(frame) = picture {
                        if updates.send(Update::Frame(frame, input.clone())).await.is_err() {
                            return Ok(());
                        }
                        streaming = true;
                        None
                    } else if asked.elapsed() >= RETRY {
                        asked = tokio::time::Instant::now();
                        Some(android_keyframe_request())
                    } else {
                        None
                    }
                }
                Some(Ok(Message::Text(message))) if is_video_session(&message) => {
                    (input, inputs) = mpsc::channel(256);
                    video = Video::default();
                    if streaming {
                        streaming = false;
                        first = tokio::time::Instant::now() + TIMEOUT;
                        if updates.send(Update::Offline(failed)).await.is_err() {
                            return Ok(());
                        }
                    }
                    Some(android_keyframe_request())
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return Err(failed),
                Some(Ok(_)) => None,
            },
            Some(bytes) = inputs.recv() => Some(bytes),
            () = tokio::time::sleep_until(first), if !streaming => return Err(failed),
        };
        if let Some(bytes) = send {
            timeout(TIMEOUT, socket.send(text(bytes)))
                .await
                .map_err(|_| failed)?
                .map_err(|_| failed)?;
        }
    }
}

#[derive(Default)]
struct Video {
    feed: AnnexbFeed,
    gate: DecodeGate,
    decoder: Option<Decoder>,
}

impl Video {
    async fn push(&mut self, bytes: &[u8]) -> Result<Option<Frame>, Problem> {
        for chunk in self.feed.push(bytes) {
            let (frame, keyframe) = match chunk {
                AvccChunk::Description(description) => {
                    if self.gate.describe(&description) {
                        self.decoder = Some(Decoder::new(&description).await?);
                    }
                    continue;
                }
                AvccChunk::Keyframe(frame) => (frame, true),
                AvccChunk::Delta(frame) => (frame, false),
                AvccChunk::Seed(_) | AvccChunk::End(_) => continue,
            };
            if self.gate.admits(keyframe) {
                let decoder = self.decoder.as_mut().ok_or(Problem::Decoder)?;
                return decoder.decode(&frame).await;
            }
        }
        Ok(None)
    }
}

#[cfg(target_os = "macos")]
struct Decoder(Option<crate::device_video::Decoder>);

#[cfg(target_os = "macos")]
impl Decoder {
    async fn new(description: &[u8]) -> Result<Self, Problem> {
        let description = description.to_owned();
        let decoder =
            tokio::task::spawn_blocking(move || crate::device_video::Decoder::new(&description))
                .await
                .ok()
                .flatten()
                .ok_or(Problem::Decoder)?;
        Ok(Self(Some(decoder)))
    }

    async fn decode(&mut self, bytes: &[u8]) -> Result<Option<Frame>, Problem> {
        let mut decoder = self.0.take().ok_or(Problem::Decoder)?;
        let bytes = bytes.to_owned();
        let (decoder, frame) = tokio::task::spawn_blocking(move || {
            let frame = decoder.decode(&bytes, crate::device::Feed::Main);
            (decoder, frame)
        })
        .await
        .map_err(|_| Problem::Decoder)?;
        self.0 = Some(decoder);
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    #[tokio::test]
    async fn a_restarted_encoder_waits_for_a_new_keyframe_and_a_close_reports_offline() {
        timeout(Duration::from_secs(5), async {
            let hub = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = format!("ws://{}/fixture", hub.local_addr().unwrap());
            let (send, mut updates) = mpsc::channel(1);
            let client = tokio::spawn(async move {
                follow(url, "fixture-only".into(), &send).await;
            });
            let (socket, _) = hub.accept().await.unwrap();
            let mut socket = accept_async(socket).await.unwrap();
            let request = text(android_keyframe_request());
            assert_eq!(socket.next().await.unwrap().unwrap(), request);
            socket
                .send(Message::Binary(vec![0, 0, 1, 0x41, 1].into()))
                .await
                .unwrap();
            socket
                .send(Message::Text(
                    r#"{"type":"video-session","size":{"width":720,"height":360}}"#.into(),
                ))
                .await
                .unwrap();
            assert_eq!(socket.next().await.unwrap().unwrap(), request);
            assert!(updates.try_recv().is_err());
            socket.close(None).await.unwrap();
            assert!(matches!(
                updates.recv().await,
                Some(Update::Offline(Problem::Disconnected))
            ));
            client.abort();
            assert!(client.await.unwrap_err().is_cancelled());
        })
        .await
        .unwrap();
    }
}
