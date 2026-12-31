//! The Mac app tab's window, as agents and clients reach it through this
//! server (`tern_protocol::mac_app`).
//!
//! The tern app on this Mac does the work: it follows the request stream,
//! shares the window the user mirrors and answers each request. The bridge
//! keeps what it shared, hands each request to the app that shared it, and
//! waits a bounded time for the answer. It refuses everything while the
//! setting is off, with no window shared, with a window macOS does not let
//! tern capture or drive, and for actions that fall outside the window.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::Value;
use tern_protocol::mac_app::{
    AgentRequestItem, MacAppAction, MacAppStatus, RespondInput, SETTING, SharedWindow,
};
use tokio::sync::{mpsc, oneshot};

/// How long a picture may take: `screencapture` of a large window.
pub const SCREENSHOT_WAIT: Duration = Duration::from_secs(20);
/// How long input may take: posting events is quick, typing a long text less so.
pub const INPUT_WAIT: Duration = Duration::from_secs(10);

pub const OFF: &str = "Agent access to the Mac app tab is turned off. Ask the user to turn on \"Let agents use the Mac app tab\" in tern's Settings > AI on this Mac.";
pub const NOT_CONNECTED: &str = "The tern app on this Mac is not connected to this server, so no Mac app window can be reached. Ask the user to open tern.";
pub const NOT_SHARED: &str = "No Mac app window is shared. Ask the user to open the Mac app tab in tern and pick the window to work with.";
const NO_SCREEN_RECORDING: &str = "tern may not record the screen, so it cannot take a picture of the window. Ask the user to allow tern in System Settings > Privacy & Security > Screen Recording.";
const NO_ACCESSIBILITY: &str = "tern may not send clicks and keys. Ask the user to allow tern in System Settings > Privacy & Security > Accessibility.";
const GONE: &str = "The tern app stopped sharing the window before it answered. Call mac_app_status to see what is shared now.";

/// Whether `settings` let agents and clients use the shared window.
pub fn enabled(settings: &Value) -> bool {
    settings[SETTING].as_bool().unwrap_or(false)
}

type Answer = Result<Value, String>;

#[derive(Default)]
struct Inner {
    /// Each app that follows the request stream, by its socket.
    apps: HashMap<u64, mpsc::UnboundedSender<AgentRequestItem>>,
    /// The window shared, and the socket of the app that shared it.
    shared: Option<(u64, SharedWindow)>,
    /// Requests waiting for an answer, with the socket they went to.
    pending: HashMap<String, (u64, oneshot::Sender<Answer>)>,
}

#[derive(Default)]
pub struct MacAppBridge {
    inner: Mutex<Inner>,
    next: AtomicU64,
}

/// An app's place on the request stream. Dropping it, as the stream ends,
/// forgets the window it shared and fails what it had not answered.
pub struct Listener {
    bridge: Arc<MacAppBridge>,
    client: u64,
    /// Its own end of the stream, so a stream the socket opened after it is
    /// left alone when it drops.
    sender: mpsc::WeakUnboundedSender<AgentRequestItem>,
    pub requests: mpsc::UnboundedReceiver<AgentRequestItem>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let Ok(mut inner) = self.bridge.inner() else {
            return;
        };
        if inner.apps.get(&self.client).is_some_and(|sender| {
            self.sender
                .upgrade()
                .is_some_and(|own| sender.same_channel(&own))
        }) {
            inner.apps.remove(&self.client);
            forget(&mut inner, self.client);
        }
    }
}

// Discard the entire transient stream on unwind, before the mutex is
// poisoned. Dropping the senders wakes every waiter, even if nobody calls again.
struct StreamGuard<'a>(MutexGuard<'a, Inner>);

impl std::ops::Deref for StreamGuard<'_> {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl std::ops::DerefMut for StreamGuard<'_> {
    fn deref_mut(&mut self) -> &mut Inner {
        &mut self.0
    }
}

impl Drop for StreamGuard<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            *self.0 = Inner::default();
        }
    }
}

impl MacAppBridge {
    fn inner(&self) -> Result<StreamGuard<'_>, String> {
        self.inner.lock().map(StreamGuard).map_err(|mut poison| {
            **poison.get_mut() = Inner::default();
            self.inner.clear_poison();
            "The Mac app stream stopped. Reconnect tern and share the window again.".into()
        })
    }

    /// Starts sending requests to the app on socket `client`. The first item
    /// is [`AgentRequestItem::Ready`], after which it shares its window.
    pub fn listen(self: &Arc<Self>, client: u64) -> Listener {
        let (sender, requests) = mpsc::unbounded_channel();
        if let Ok(mut inner) = self.inner() {
            let _ = sender.send(AgentRequestItem::Ready);
            // A socket that opens the stream again starts over.
            if inner.apps.insert(client, sender.clone()).is_some() {
                forget(&mut inner, client);
            }
        }
        Listener {
            bridge: self.clone(),
            client,
            sender: sender.downgrade(),
            requests,
        }
    }

    /// Records the window the app on socket `client` mirrors now, or that it
    /// mirrors none. Only an app that follows the stream may share.
    pub fn share(&self, client: u64, window: Option<SharedWindow>) -> Result<(), String> {
        let mut inner = self.inner()?;
        if !inner.apps.contains_key(&client) {
            return Err(format!(
                "Follow {} before sharing a window.",
                tern_protocol::mac_app::SUBSCRIBE_AGENT_REQUESTS
            ));
        }
        match window {
            Some(window) => {
                let changed = inner.shared.as_ref().is_some_and(|(from, shared)| {
                    *from != client || shared.window_id != window.window_id
                });
                // Requests for another window must not land on this one.
                if changed && let Some((from, _)) = inner.shared.take() {
                    fail_pending(&mut inner, from);
                }
                inner.shared = Some((client, window));
            }
            None => {
                if inner
                    .shared
                    .as_ref()
                    .is_some_and(|(from, _)| *from == client)
                {
                    inner.shared = None;
                    fail_pending(&mut inner, client);
                }
            }
        }
        Ok(())
    }

    /// Hands the app's answer to the request waiting for it. An answer from
    /// another socket, or for a request that gave up, is refused.
    pub fn respond(&self, client: u64, answer: RespondInput) -> Result<(), String> {
        let mut inner = self.inner()?;
        let Some((to, _)) = inner.pending.get(&answer.request_id) else {
            return Err(format!(
                "Request {} is not waiting for an answer.",
                answer.request_id
            ));
        };
        if *to != client {
            return Err(format!(
                "Request {} went to another app.",
                answer.request_id
            ));
        }
        let (_, waiting) = inner
            .pending
            .remove(&answer.request_id)
            .ok_or_else(|| GONE.to_owned())?;
        let outcome = match (answer.result, answer.error) {
            (_, Some(error)) => Err(if error.trim().is_empty() {
                "The tern app could not do it.".to_owned()
            } else {
                error
            }),
            (Some(result), None) => Ok(result),
            (None, None) => Err("The tern app answered without a result.".to_owned()),
        };
        let _ = waiting.send(outcome);
        Ok(())
    }

    /// What agents and clients can reach now.
    pub fn status(&self, settings: &Value) -> MacAppStatus {
        let Ok(inner) = self.inner() else {
            return MacAppStatus {
                enabled: enabled(settings),
                connected: false,
                window: None,
            };
        };
        MacAppStatus {
            enabled: enabled(settings),
            connected: !inner.apps.is_empty(),
            window: inner.shared.as_ref().map(|(_, window)| window.clone()),
        }
    }

    /// Does `action` on the shared window and answers what the app reported,
    /// within [`SCREENSHOT_WAIT`] or [`INPUT_WAIT`].
    pub async fn control(&self, settings: &Value, action: MacAppAction) -> Answer {
        let wait = if action.is_input() {
            INPUT_WAIT
        } else {
            SCREENSHOT_WAIT
        };
        self.control_within(settings, action, wait).await
    }

    async fn control_within(
        &self,
        settings: &Value,
        action: MacAppAction,
        wait: Duration,
    ) -> Answer {
        if !enabled(settings) {
            return Err(OFF.to_owned());
        }
        let request_id = format!("mac-app:{}", self.next.fetch_add(1, Ordering::Relaxed));
        let answer = {
            let mut inner = self.inner()?;
            if inner.apps.is_empty() {
                return Err(NOT_CONNECTED.to_owned());
            }
            let Some((client, window)) = inner.shared.clone() else {
                return Err(NOT_SHARED.to_owned());
            };
            if let Some(why) = action.check(window.width, window.height) {
                return Err(why);
            }
            if action.is_input() && !window.accessibility {
                return Err(NO_ACCESSIBILITY.to_owned());
            }
            if !action.is_input() && !window.screen_recording {
                return Err(NO_SCREEN_RECORDING.to_owned());
            }
            let Some(app) = inner.apps.get(&client) else {
                return Err(NOT_CONNECTED.to_owned());
            };
            let request = AgentRequestItem::Request {
                request_id: request_id.clone(),
                window_id: window.window_id,
                action,
            };
            if app.send(request).is_err() {
                return Err(NOT_CONNECTED.to_owned());
            }
            let (sender, answer) = oneshot::channel();
            inner.pending.insert(request_id.clone(), (client, sender));
            answer
        };
        match tokio::time::timeout(wait, answer).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(GONE.to_owned()),
            Err(_) => {
                self.inner()?.pending.remove(&request_id);
                Err(format!(
                    "The tern app did not answer within {} seconds, so it is not known whether the action happened. Take a screenshot before trying again.",
                    wait.as_secs()
                ))
            }
        }
    }
}

/// Forgets what the app on socket `client` shared and fails its requests.
fn forget(inner: &mut Inner, client: u64) {
    if inner
        .shared
        .as_ref()
        .is_some_and(|(from, _)| *from == client)
    {
        inner.shared = None;
    }
    fail_pending(inner, client);
}

/// Fails every request still waiting on the app on socket `client`. Dropping
/// a waiting sender wakes its request with [`GONE`].
fn fail_pending(inner: &mut Inner, client: u64) {
    inner.pending.retain(|_, (to, _)| *to != client);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tern_protocol::mac_app::MouseButton;

    fn window(id: u32) -> SharedWindow {
        SharedWindow {
            window_id: id,
            pid: 7,
            app: "Notes".into(),
            title: "Untitled".into(),
            width: 800.,
            height: 600.,
            screen_recording: true,
            accessibility: true,
        }
    }

    fn click(x: f64, y: f64) -> MacAppAction {
        MacAppAction::Click {
            x,
            y,
            button: MouseButton::Left,
            clicks: 1,
            modifiers: Vec::new(),
        }
    }

    fn on() -> Value {
        json!({ SETTING: true })
    }

    async fn next_request(listener: &mut Listener) -> (String, u32, MacAppAction) {
        match listener.requests.recv().await {
            Some(AgentRequestItem::Request {
                request_id,
                window_id,
                action,
            }) => (request_id, window_id, action),
            other => panic!("expected a request, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn nothing_reaches_the_app_while_the_setting_is_off() {
        let bridge = Arc::new(MacAppBridge::default());
        let mut listener = bridge.listen(1);
        assert_eq!(
            listener.requests.recv().await,
            Some(AgentRequestItem::Ready)
        );
        bridge.share(1, Some(window(9))).expect("shared");
        for settings in [json!({}), json!({ SETTING: false })] {
            let answer = bridge.control(&settings, click(1., 1.)).await;
            assert_eq!(answer, Err(OFF.to_owned()));
        }
        assert!(listener.requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_request_waits_for_a_window_and_an_app() {
        let bridge = Arc::new(MacAppBridge::default());
        assert_eq!(
            bridge.control(&on(), click(1., 1.)).await,
            Err(NOT_CONNECTED.to_owned())
        );
        let _listener = bridge.listen(1);
        assert_eq!(
            bridge.control(&on(), click(1., 1.)).await,
            Err(NOT_SHARED.to_owned())
        );
        // Only an app on the stream shares.
        assert!(bridge.share(2, Some(window(9))).is_err());
        assert_eq!(bridge.status(&on()).window, None);
    }

    #[tokio::test]
    async fn actions_outside_the_window_or_its_permissions_are_refused() {
        let bridge = Arc::new(MacAppBridge::default());
        let mut listener = bridge.listen(1);
        let _ready = listener.requests.recv().await;
        bridge
            .share(
                1,
                Some(SharedWindow {
                    accessibility: false,
                    screen_recording: false,
                    ..window(9)
                }),
            )
            .expect("shared");
        let outside = bridge.control(&on(), click(900., 1.)).await;
        assert!(outside.is_err_and(|why| why.contains("outside the window")));
        assert_eq!(
            bridge.control(&on(), click(1., 1.)).await,
            Err(NO_ACCESSIBILITY.to_owned())
        );
        assert_eq!(
            bridge.control(&on(), MacAppAction::Screenshot).await,
            Err(NO_SCREEN_RECORDING.to_owned())
        );
        assert!(listener.requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn the_app_that_shared_the_window_answers_its_request() {
        let bridge = Arc::new(MacAppBridge::default());
        let mut listener = bridge.listen(1);
        let _ready = listener.requests.recv().await;
        let _other = bridge.listen(2);
        bridge.share(1, Some(window(9))).expect("shared");
        let control = {
            let bridge = bridge.clone();
            tokio::spawn(async move { bridge.control(&on(), click(10., 20.)).await })
        };
        let (id, window_id, action) = next_request(&mut listener).await;
        assert_eq!((window_id, action), (9, click(10., 20.)));
        let answer = |error: Option<&str>| RespondInput {
            request_id: id.clone(),
            result: Some(json!({ "done": true })),
            error: error.map(str::to_owned),
        };
        // Another app may not answer for it.
        assert!(bridge.respond(2, answer(None)).is_err());
        bridge.respond(1, answer(None)).expect("answered");
        assert_eq!(control.await.expect("joined"), Ok(json!({ "done": true })));
        // An answer comes once.
        assert!(bridge.respond(1, answer(None)).is_err());
    }

    #[tokio::test]
    async fn a_failure_the_app_reports_is_never_a_success() {
        let bridge = Arc::new(MacAppBridge::default());
        let mut listener = bridge.listen(1);
        let _ready = listener.requests.recv().await;
        bridge.share(1, Some(window(9))).expect("shared");
        let control = {
            let bridge = bridge.clone();
            tokio::spawn(async move { bridge.control(&on(), MacAppAction::Screenshot).await })
        };
        let (id, _, _) = next_request(&mut listener).await;
        bridge
            .respond(
                1,
                RespondInput {
                    request_id: id,
                    result: Some(json!({})),
                    error: Some("The window closed.".into()),
                },
            )
            .expect("answered");
        assert_eq!(
            control.await.expect("joined"),
            Err("The window closed.".to_owned())
        );
    }

    #[tokio::test]
    async fn a_request_the_app_leaves_unanswered_fails() {
        let bridge = Arc::new(MacAppBridge::default());
        let mut listener = bridge.listen(1);
        let _ready = listener.requests.recv().await;
        bridge.share(1, Some(window(9))).expect("shared");
        let late = bridge
            .control_within(&on(), click(1., 1.), Duration::from_millis(20))
            .await;
        assert!(late.is_err_and(|why| why.contains("did not answer")));
        let (id, _, _) = next_request(&mut listener).await;
        // The answer after the wait finds nothing waiting.
        assert!(
            bridge
                .respond(
                    1,
                    RespondInput {
                        request_id: id,
                        result: Some(json!({})),
                        error: None,
                    },
                )
                .is_err()
        );
    }

    #[tokio::test]
    async fn closing_the_stream_or_changing_the_window_fails_what_waits() {
        let bridge = Arc::new(MacAppBridge::default());
        let mut listener = bridge.listen(1);
        let _ready = listener.requests.recv().await;
        bridge.share(1, Some(window(9))).expect("shared");
        let control = {
            let bridge = bridge.clone();
            tokio::spawn(async move { bridge.control(&on(), click(1., 1.)).await })
        };
        let _request = next_request(&mut listener).await;
        bridge.share(1, Some(window(10))).expect("shared another");
        assert_eq!(control.await.expect("joined"), Err(GONE.to_owned()));
        assert_eq!(
            bridge.status(&on()).window.map(|window| window.window_id),
            Some(10)
        );

        let control = {
            let bridge = bridge.clone();
            tokio::spawn(async move { bridge.control(&on(), click(1., 1.)).await })
        };
        let _request = next_request(&mut listener).await;
        drop(listener);
        assert_eq!(control.await.expect("joined"), Err(GONE.to_owned()));
        let status = bridge.status(&on());
        assert!(!status.connected);
        assert_eq!(status.window, None);
    }

    #[tokio::test]
    async fn interrupted_bridge_fails_every_waiter_and_requires_a_fresh_share() {
        let bridge = Arc::new(MacAppBridge::default());
        let mut listener = bridge.listen(1);
        listener.requests.recv().await.unwrap();
        bridge.share(1, Some(window(9))).unwrap();
        let mut pending = Vec::new();
        for _ in 0..2 {
            let worker = bridge.clone();
            pending.push(tokio::spawn(async move {
                worker.control(&on(), click(1., 1.)).await
            }));
            next_request(&mut listener).await;
        }
        let worker = bridge.clone();
        assert!(
            tokio::spawn(async move {
                let _guard = worker.inner().unwrap();
                panic!("interrupted window update");
            })
            .await
            .unwrap_err()
            .is_panic()
        );
        for task in pending {
            let ended = tokio::time::timeout(crate::PATIENCE, task).await;
            // Not only once the wait for the app's answer is over.
            assert!(
                ended
                    .unwrap()
                    .unwrap()
                    .is_err_and(|why| !why.contains("did not answer"))
            );
        }
        assert!(bridge.share(1, Some(window(10))).is_err());
        assert!(!bridge.status(&on()).connected);
        let mut fresh = bridge.listen(2);
        fresh.requests.recv().await.unwrap();
        bridge.share(2, Some(window(11))).unwrap();
        let worker = bridge.clone();
        let control = tokio::spawn(async move { worker.control(&on(), click(1., 1.)).await });
        let (id, window_id, _) = next_request(&mut fresh).await;
        assert_eq!(window_id, 11);
        bridge
            .respond(
                2,
                RespondInput {
                    request_id: id,
                    result: None,
                    error: None,
                },
            )
            .unwrap();
        assert!(control.await.unwrap().is_err());
        let worker = bridge.clone();
        let control = tokio::spawn(async move { worker.control(&on(), click(1., 1.)).await });
        let (id, _, _) = next_request(&mut fresh).await;
        bridge
            .respond(
                2,
                RespondInput {
                    request_id: id,
                    result: Some(json!({"fresh":true})),
                    error: None,
                },
            )
            .unwrap();
        assert_eq!(control.await.unwrap(), Ok(json!({"fresh":true})));
    }
}
