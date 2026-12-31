use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::StreamExt;
use tokio::sync::oneshot;

use super::*;

/// A provider whose sign-in shows a code to paste and waits for it.
struct Pasted {
    logouts: AtomicUsize,
    expected: &'static str,
    started: Mutex<Option<oneshot::Sender<()>>>,
}

impl Authenticator for Pasted {
    fn methods(&self) -> BoxFuture<'static, Result<Vec<Value>, SetupError>> {
        Box::pin(async { Ok(vec![json!({ "id": "code", "label": "Paste a code" })]) })
    }

    fn authenticate(
        &self,
        _method: String,
        flow: FlowContext,
    ) -> BoxFuture<'static, Result<(), SetupError>> {
        let expected = self.expected;
        let started = lock(&self.started).take();
        Box::pin(async move {
            let (answer, answered) = oneshot::channel::<Value>();
            let answer = Arc::new(Mutex::new(Some(answer)));
            flow.set_interaction(
                json!({ "id": "paste", "type": "deviceCode", "url": "https://example.test" }),
                Some(Arc::new(move |response: Value| {
                    if let Some(answer) = lock(&answer).take() {
                        let _ = answer.send(response);
                    }
                    Box::pin(async { Ok(()) })
                })),
            );
            if let Some(started) = started {
                let _ = started.send(());
            }
            let response = answered.await.unwrap_or(Value::Null);
            flow.verifying();
            if response["code"] == expected {
                Ok(())
            } else {
                Err(SetupError::new(
                    "codex",
                    "start",
                    "That code did not work. Start again.",
                ))
            }
        })
    }

    fn logout(&self) -> BoxFuture<'static, Result<Option<String>, SetupError>> {
        self.logouts.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(None) })
    }
}

fn flow(timeout: Duration) -> (Arc<AuthFlow>, Arc<Pasted>, oneshot::Receiver<()>) {
    let (started, waiting) = oneshot::channel();
    let pasted = Arc::new(Pasted {
        logouts: AtomicUsize::new(0),
        expected: "1234",
        started: Mutex::new(Some(started)),
    });
    let binding = Binding {
        owner: "provider".into(),
        key: "codex-home".into(),
    };
    let flow = AuthFlow::with_timeout("codex", binding, pasted.clone(), timeout);
    (flow, pasted, waiting)
}

fn no_sessions() -> StopSessions {
    Box::pin(async { Ok(()) })
}

async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn a_sign_in_waits_for_its_owner_and_hides_the_page_from_other_clients() {
    let (flow, _, waiting) = flow(DEFAULT_TIMEOUT);
    let started = flow.start("alice", no_sessions(), None).await.unwrap();
    assert_eq!(started["phase"], "starting");
    waiting.await.unwrap();

    let mine = flow.subscribe("alice").next().await.unwrap();
    assert_eq!(mine["phase"], "waiting");
    assert_eq!(mine["authorizationUrl"], "https://example.test");
    let theirs = flow.subscribe("bob").next().await.unwrap();
    assert_eq!(theirs["phase"], "waiting");
    assert_eq!(theirs["interaction"], Value::Null);
    assert_eq!(theirs["flowId"], Value::Null);
    assert_eq!(
        theirs["message"],
        "Sign-in is in progress in another client."
    );

    // A second start from the owner answers the running flow; anyone else is refused.
    let again = flow.start("alice", no_sessions(), None).await.unwrap();
    assert_eq!(again["flowId"], started["flowId"]);
    let refused = flow.start("bob", no_sessions(), None).await.unwrap_err();
    assert_eq!(refused.detail, "Provider setup is already in progress.");

    let answer = json!({
        "flowId": started["flowId"], "interactionId": "paste",
        "response": { "type": "deviceCode", "code": "1234" },
    });
    let refused = flow.respond("bob", &answer).await.unwrap_err();
    assert_eq!(
        refused.detail,
        "This sign-in is no longer active in this client."
    );
    flow.respond("alice", &answer).await.unwrap();
    settle().await;
    assert_eq!(flow.current()["phase"], "succeeded");
    assert_eq!(flow.current()["message"], "Sign-in complete.");
    assert!(!flow.is_changing());
}

#[tokio::test]
async fn nothing_new_runs_on_a_sign_in_while_it_changes_and_what_ran_stops() {
    let (flow, _, waiting) = flow(DEFAULT_TIMEOUT);
    let stopped = Arc::new(AtomicUsize::new(0));
    let counted = stopped.clone();
    let access = flow
        .access(Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {})
        }))
        .unwrap();
    let sessions = Arc::new(AtomicUsize::new(0));
    let released = sessions.clone();
    flow.start(
        "alice",
        Box::pin(async move {
            released.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
        None,
    )
    .await
    .unwrap();
    waiting.await.unwrap();
    assert_eq!(stopped.load(Ordering::SeqCst), 1);
    assert_eq!(sessions.load(Ordering::SeqCst), 1);
    let refused = flow.access(Arc::new(|| Box::pin(async {}))).err().unwrap();
    assert_eq!(
        refused.detail,
        "Provider sign-in is changing. Try again after it finishes."
    );
    drop(access);
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_or_expired_sign_in_frees_the_provider() {
    let (flow, _, waiting) = flow(DEFAULT_TIMEOUT);
    let started = flow.start("alice", no_sessions(), None).await.unwrap();
    waiting.await.unwrap();
    let flow_id = started["flowId"].as_str().unwrap();
    assert!(flow.cancel("bob", flow_id).await.is_err());
    let cancelled = flow.cancel("alice", flow_id).await.unwrap();
    assert_eq!(cancelled["phase"], "cancelled");
    assert!(!flow.is_changing());

    let (flow, _, waiting) = self::flow(DEFAULT_TIMEOUT);
    flow.start("alice", no_sessions(), None).await.unwrap();
    waiting.await.unwrap();
    let moment = Duration::from_millis(10);
    tokio::time::sleep(DEFAULT_TIMEOUT - moment).await;
    assert_eq!(flow.current()["phase"], "waiting");
    tokio::time::sleep(moment * 2).await;
    assert_eq!(flow.current()["phase"], "failed");
    assert_eq!(flow.current()["message"], "Sign-in expired. Start again.");
    assert!(!flow.is_changing());
}

#[tokio::test]
async fn signing_out_stops_the_sign_in_running_and_says_so() {
    let (flow, pasted, waiting) = flow(DEFAULT_TIMEOUT);
    flow.start("alice", no_sessions(), None).await.unwrap();
    waiting.await.unwrap();
    let out = flow.logout(no_sessions()).await.unwrap();
    assert_eq!(out["phase"], "idle");
    assert_eq!(out["message"], "Signed out.");
    assert_eq!(pasted.logouts.load(Ordering::SeqCst), 1);

    let failed = flow
        .logout(Box::pin(async {
            Err(SetupError::new(
                "codex",
                "stopSessions",
                "Could not stop all sessions for this provider. Try again.",
            ))
        }))
        .await
        .unwrap_err();
    assert_eq!(failed.operation, "stopSessions");
    assert_eq!(flow.current()["message"], "Could not sign out. Try again.");
    assert_eq!(pasted.logouts.load(Ordering::SeqCst), 1);
    assert!(!flow.is_changing());
}

/// A provider whose browser sign-in lands on a callback, or takes the redirect pasted instead.
struct Redirected;

impl Authenticator for Redirected {
    fn methods(&self) -> BoxFuture<'static, Result<Vec<Value>, SetupError>> {
        Box::pin(async { Ok(vec![json!({ "id": "browser", "label": "Browser" })]) })
    }

    fn authenticate(
        &self,
        _method: String,
        flow: FlowContext,
    ) -> BoxFuture<'static, Result<(), SetupError>> {
        Box::pin(async move {
            let (pasted, redirected) = oneshot::channel::<String>();
            let pasted = Mutex::new(Some(pasted));
            flow.set_browser_interaction(
                json!({ "id": "browser", "type": "browser", "url": "https://example.test",
                        "requiresConsent": false, "acceptsCallback": true }),
                Arc::new(move |url: String| {
                    let taken = if url.starts_with("http://127.0.0.1/") {
                        let _ = lock(&pasted).take().map(|pasted| pasted.send(url));
                        Ok(())
                    } else {
                        Err(SetupError::new("codex", "complete", "Not this sign-in."))
                    };
                    Box::pin(async move { taken })
                }),
            );
            redirected.await.map(|_| ()).map_err(|_| {
                SetupError::new("codex", "callback", "The sign-in could not be completed.")
            })
        })
    }

    fn logout(&self) -> BoxFuture<'static, Result<Option<String>, SetupError>> {
        Box::pin(async { Ok(None) })
    }
}

#[tokio::test]
async fn a_pasted_redirect_finishes_only_a_browser_sign_in_that_takes_one() {
    let binding = Binding {
        owner: "tern".into(),
        key: "codex".into(),
    };
    let flow = AuthFlow::with_timeout("codex", binding, Arc::new(Redirected), DEFAULT_TIMEOUT);
    let started = flow.start("alice", no_sessions(), None).await.unwrap();
    settle().await;
    let paste = |url: &str| json!({ "flowId": started["flowId"], "callbackUrl": url });
    let refused = flow
        .complete("bob", &paste("http://127.0.0.1/auth/callback?code=1"))
        .await
        .unwrap_err();
    assert_eq!(
        refused.detail,
        "This sign-in is no longer active in this client."
    );
    let wrong = flow
        .complete("alice", &paste("https://elsewhere.test/"))
        .await
        .unwrap_err();
    assert_eq!(wrong.detail, "Not this sign-in.");
    flow.complete("alice", &paste("  http://127.0.0.1/auth/callback?code=1  "))
        .await
        .unwrap();
    settle().await;
    assert_eq!(flow.current()["phase"], "succeeded");

    // A sign-in that shows a code to paste takes no redirect.
    let (flow, _, waiting) = self::flow(DEFAULT_TIMEOUT);
    let started = flow.start("alice", no_sessions(), None).await.unwrap();
    waiting.await.unwrap();
    let refused = flow
        .complete(
            "alice",
            &json!({ "flowId": started["flowId"], "callbackUrl": "http://127.0.0.1/" }),
        )
        .await
        .unwrap_err();
    assert_eq!(
        refused.detail,
        "This sign-in does not accept a redirect URL."
    );
}

/// Notes, each time a state is published, whether the flow could show something meanwhile.
struct Published {
    flow: Arc<AuthFlow>,
    open: Mutex<Vec<bool>>,
}

impl std::task::Wake for Published {
    fn wake(self: Arc<Self>) {
        let open = self.flow.inner.try_lock().is_ok();
        lock(&self.open).push(open);
    }
}

/// A page the flow showed as it was cancelled could replace the cancellation, and the sign-in
/// looked as if it still waited. The receivers are woken inside the publishing.
#[tokio::test]
async fn a_flow_shows_nothing_while_its_end_is_published() {
    let (flow, _, waiting) = flow(DEFAULT_TIMEOUT);
    let started = flow.start("alice", no_sessions(), None).await.unwrap();
    waiting.await.unwrap();
    let published = Arc::new(Published {
        flow: flow.clone(),
        open: Mutex::default(),
    });
    let waker = std::task::Waker::from(published.clone());
    let mut receiver = flow.state.subscribe();
    let mut woken = Box::pin(receiver.changed());
    let polled = woken
        .as_mut()
        .poll(&mut std::task::Context::from_waker(&waker));
    assert!(polled.is_pending());
    let flow_id = started["flowId"].as_str().unwrap();
    flow.cancel("alice", flow_id).await.unwrap();
    assert_eq!(*lock(&published.open), [false]);
}
