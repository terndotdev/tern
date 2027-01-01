//! Accessibility trees are snapshots on both hubs, independent of the
//! simulator's event streams and the emulator's video socket.

use std::time::Duration;

use tern_backend::{Backend, Session};
use tern_protocol::device::DevicePlatform;
use tokio::sync::mpsc;

use super::Watched;
use crate::hub::{self, AxElement};

pub enum AxUpdate {
    Frames(Vec<AxElement>),
    Failed,
}

pub struct AxFeed {
    pub updates: mpsc::Receiver<AxUpdate>,
    /// Ask for a new snapshot after a gesture. One pending request suffices.
    pub refresh: mpsc::Sender<()>,
}

/// Reads the frames for as long as the panel wants them on this connection.
/// A failed read is followed by another, just like an empty tree.
pub fn follow_ax(
    backend: &Backend,
    session: Session,
    device: &str,
    host: &str,
    platform: DevicePlatform,
) -> AxFeed {
    let (feed, updates) = mpsc::channel(1);
    let (refresh, requested) = mpsc::channel(1);
    let path = hub::ax_path(device, host, platform);
    backend.with(move |watched: &mut Watched, endpoint| {
        // The request may have waited for a different connection.
        if feed.is_closed()
            || !session.is_connected()
            || !crate::device::valid_hub_path(&watched.hub_base_path)
        {
            return;
        }
        let url = hub::vendor_url(&endpoint.origin, &watched.hub_base_path, platform, &path);
        tokio::spawn(poll_ax(
            url,
            endpoint.bearer_token.clone(),
            platform,
            session,
            feed,
            requested,
        ));
    });
    AxFeed { updates, refresh }
}

async fn poll_ax(
    url: String,
    token: String,
    platform: DevicePlatform,
    session: Session,
    feed: mpsc::Sender<AxUpdate>,
    mut refresh: mpsc::Receiver<()>,
) {
    let poll = async {
        loop {
            // ureq blocks. Cancellation drops the result of an in-flight
            // read, whose own deadline bounds the time it can still take.
            let url = url.clone();
            let token = token.clone();
            let result = tokio::task::spawn_blocking(move || read_ax(&url, &token, platform)).await;
            let update = match result {
                Ok(Some(elements)) => AxUpdate::Frames(elements),
                _ => AxUpdate::Failed,
            };
            if feed.send(update).await.is_err() {
                return;
            }
            // A slow read can span several gestures. Consume the one queued
            // refresh before the timer, even when both are ready together.
            tokio::select! {
                biased;
                request = refresh.recv() => if request.is_none() { return; },
                () = tokio::time::sleep(Duration::from_secs(hub::AX_POLL_SECONDS)) => {}
            }
        }
    };
    tokio::select! {
        biased;
        () = feed.closed() => {}
        () = session.disconnected() => {}
        () = poll => {}
    }
}

fn read_ax(url: &str, token: &str, platform: DevicePlatform) -> Option<Vec<AxElement>> {
    let agent: ureq::Agent = tern_core::transport::agent(url)
        .ok()?
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let response = agent
        .get(url)
        .header("authorization", &format!("Bearer {token}"))
        .call()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = response.into_body().read_to_vec().ok()?;
    let tree = serde_json::from_slice(&body).ok()?;
    hub::ax_elements(platform, &tree)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
    use tokio::net::TcpListener;
    use tokio::time::timeout;

    async fn answer(hub: &TcpListener, path: &str, status: &str, body: &str) {
        let (mut stream, _) = hub.accept().await.unwrap();
        let mut lines = BufReader::new(&mut stream).lines();
        assert_eq!(
            lines.next_line().await.unwrap().unwrap(),
            format!("GET {path} HTTP/1.1")
        );
        let mut authorized = false;
        while let Some(line) = lines.next_line().await.unwrap() {
            if line.is_empty() {
                break;
            }
            authorized |= line.eq_ignore_ascii_case("authorization: Bearer fixture-only");
        }
        assert!(authorized);
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    }

    async fn check_feed(platform: DevicePlatform, path: &str, tree: &str) {
        let hub = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let origin = format!("ws://{}", hub.local_addr().unwrap());
        let url = hub::vendor_url(
            &origin,
            "/hub",
            platform,
            &hub::ax_path("A B", "local", platform),
        );
        let (backend, live) = Backend::record_live();
        live.connect();
        let (send, mut feed) = mpsc::channel(1);
        let (_refresh, requested) = mpsc::channel(1);
        let poll = tokio::spawn(poll_ax(
            url,
            "fixture-only".into(),
            platform,
            backend.session().unwrap(),
            send,
            requested,
        ));
        answer(&hub, path, "200 OK", tree).await;
        let Some(AxUpdate::Frames(frames)) = feed.recv().await else {
            panic!("missing frames");
        };
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].label, "OK");
        assert_eq!(frames[0].width, 0.4);
        answer(&hub, path, "503 Unavailable", tree).await;
        assert!(matches!(feed.recv().await, Some(AxUpdate::Failed)));
        drop(feed);
        tokio::select! {
            result = poll => result.unwrap(),
            _ = hub.accept() => panic!("another read after the switch turned off"),
        }
    }

    #[tokio::test]
    async fn both_hubs_report_frames_and_failed_reads_until_the_switch_turns_off() {
        let android = check_feed(
            DevicePlatform::Android,
            "/hub/vendor/serve-emu/api/accessibility?device=A%20B&hostId=local",
            r#"{"nodes":[{"bounds":{"right":100,"bottom":200}},
                {"text":"OK","bounds":{"right":40,"bottom":20}}]}"#,
        );
        let ios = check_feed(
            DevicePlatform::Ios,
            "/hub/vendor/serve-sim/helper/A%20B/ax",
            r#"[{"frame":{"width":100,"height":200},
                "children":[{"AXLabel":"OK","frame":{"width":40,"height":20}}]}]"#,
        );
        timeout(crate::PATIENCE, async { tokio::join!(android, ios) })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn gestures_wake_an_idle_poll_and_share_one_follow_up_during_a_read() {
        // A swipe used to wait another two seconds even after a slow read.
        // Drive the poll directly so the test never has to race the timer.
        timeout(crate::PATIENCE, async {
            let hub = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = format!("http://{}/tree", hub.local_addr().unwrap());
            let (backend, live) = Backend::record_live();
            live.connect();
            let (send, mut feed) = mpsc::channel(1);
            let (refresh, requested) = mpsc::channel(1);
            let poll = poll_ax(
                url,
                "fixture-only".into(),
                DevicePlatform::Android,
                backend.session().unwrap(),
                send,
                requested,
            );
            tokio::pin!(poll);
            assert!(futures_util::poll!(&mut poll).is_pending());
            refresh.try_send(()).unwrap();
            assert!(futures_util::poll!(&mut poll).is_pending());
            assert!(matches!(
                refresh.try_send(()),
                Err(mpsc::error::TrySendError::Full(()))
            ));

            // Finishing the first read must take the pending refresh in
            // the same poll, without waiting for the next timer tick.
            answer(&hub, "/tree", "503 Unavailable", "").await;
            tokio::select! {
                () = &mut poll => panic!("poll stopped"),
                update = feed.recv() => assert!(matches!(update, Some(AxUpdate::Failed))),
            }
            assert_eq!(refresh.capacity(), 1);
            answer(&hub, "/tree", "200 OK", r#"{"nodes":[]}"#).await;
            tokio::select! {
                () = &mut poll => panic!("poll stopped"),
                update = feed.recv() => assert!(matches!(update, Some(AxUpdate::Frames(_)))),
            }

            // The next gesture reaches the idle reader immediately.
            refresh.try_send(()).unwrap();
            assert!(futures_util::poll!(&mut poll).is_pending());
            assert_eq!(refresh.capacity(), 1);
            answer(&hub, "/tree", "200 OK", r#"{"nodes":[]}"#).await;
            drop(feed);
            poll.await;
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn the_panel_can_follow_android_through_the_connected_backend() {
        // The switch used to start no reader on Linux and Windows. Exercise
        // its entry point as well as the loop it starts on the backend.
        use futures_util::{SinkExt as _, StreamExt as _};
        use serde_json::{Value, json};
        use tern_backend::{Event, Route, Sink};
        use tern_core::{Endpoint, activity::Presence};
        use tern_protocol::server::SUBSCRIBE_SERVER_CONFIG;
        use tokio_tungstenite::tungstenite::Message;

        timeout(crate::PATIENCE, async {
            let hub = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let endpoint = Endpoint {
                origin: format!("ws://{}", hub.local_addr().unwrap()),
                bearer_token: "fixture-only".into(),
            };
            let (send, mut events) = mpsc::unbounded_channel();
            let presence = Presence::new(true, true, std::time::Instant::now());
            let backend = Backend::start(
                endpoint,
                Route::direct,
                tokio::sync::watch::channel(presence).1,
                Sink::new(&send, |event| event),
            )
            .unwrap();
            let (stream, _) = hub.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            loop {
                let message = socket.next().await.unwrap().unwrap().into_text().unwrap();
                let request: Value = serde_json::from_str(&message).unwrap();
                if request["tag"] == SUBSCRIBE_SERVER_CONFIG {
                    let config = json!({
                        "_tag":"Chunk", "requestId":request["id"],
                        "values":[{"type":"snapshot","version":1,"config":{"providers":[]}}]
                    });
                    socket
                        .send(Message::text(config.to_string()))
                        .await
                        .unwrap();
                    break;
                }
            }
            while !matches!(events.recv().await.unwrap(), Event::Config(_)) {}
            let mut feed = follow_ax(
                &backend,
                backend.session().unwrap(),
                "phone",
                "local",
                DevicePlatform::Android,
            );
            let path =
                "/api/device-hub/vendor/serve-emu/api/accessibility?device=phone&hostId=local";
            answer(&hub, path, "200 OK", r#"{"ok":false,"nodes":[]}"#).await;
            assert!(matches!(feed.updates.recv().await, Some(AxUpdate::Failed)));
            answer(&hub, path, "200 OK", r#"{"nodes":[]}"#).await;
            assert!(
                matches!(feed.updates.recv().await, Some(AxUpdate::Frames(elements)) if elements.is_empty())
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn reconnecting_discards_a_read_that_is_still_waiting_on_the_hub() {
        timeout(crate::PATIENCE, async {
            let hub = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = format!("http://{}/tree", hub.local_addr().unwrap());
            let (backend, live) = Backend::record_live();
            live.connect();
            let (send, mut feed) = mpsc::channel(1);
            let (_refresh, requested) = mpsc::channel(1);
            let poll = tokio::spawn(poll_ax(
                url,
                "fixture-only".into(),
                DevicePlatform::Android,
                backend.session().unwrap(),
                send,
                requested,
            ));
            let (stream, _) = hub.accept().await.unwrap();
            live.connect();
            poll.await.unwrap();
            assert!(feed.recv().await.is_none());
            drop(stream);
        })
        .await
        .unwrap();
    }
}
