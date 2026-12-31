//! The browser tabs of the panel, as agents reach them through this server
//! (`tern_protocol::preview_automation`), tern's version of upstream's
//! `PreviewAutomationBroker`.
//!
//! Each tern app that follows the request stream reports its tabs. The bridge
//! hands a thread's request to the app that has the tab, or the thread on
//! screen, keeps the thread with that app while it stays connected, so a page's
//! state does not jump between machines, and waits a bounded time for the
//! answer. An app that goes away fails what it had not answered.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::Value;
use tern_protocol::ids::ThreadId;
use tern_protocol::preview_automation::{
    Operation, ReportInput, Request, RequestItem, RespondInput, SUBSCRIBE_REQUESTS,
};
use tokio::sync::{mpsc, oneshot};

pub const NOT_CONNECTED: &str = "No tern app is connected to this server, so there is no window to use. Ask the user to open tern.";
/// What to do about a request whose end is not known.
fn check(operation: &Operation) -> &'static str {
    match operation {
        Operation::OpenPanel { .. } => {
            "Ask the user whether the tab shows before you open it again."
        }
        _ => "Call preview_status to see its tabs now.",
    }
}

/// What an app has past a request's own time to say that it ran out.
const GRACE: Duration = Duration::from_secs(1);

type Answer = Result<Value, String>;

struct App {
    sender: mpsc::UnboundedSender<RequestItem>,
    report: ReportInput,
    /// When it last became the one the user works in, or connected.
    order: u64,
}

struct Pending {
    client: u64,
    waiting: oneshot::Sender<Answer>,
}

#[derive(Default)]
struct Inner {
    /// Each app that follows the stream, by its socket.
    apps: HashMap<u64, App>,
    /// The app each thread's requests went to last.
    assigned: HashMap<String, u64>,
    pending: HashMap<String, Pending>,
    /// Numbers requests and the order apps were used in.
    next: u64,
}

impl Inner {
    fn next(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// The app a request for `thread`, and for `tab` when it names one, goes to.
    fn app_for(&self, thread: &str, tab: Option<&str>) -> Option<u64> {
        let has = |app: &App| {
            app.report.tabs.iter().any(|open| {
                open.thread_id.as_str() == thread && tab.is_none_or(|tab| open.tab_id == tab)
            })
        };
        let assigned = self.assigned.get(thread);
        self.apps
            .iter()
            .max_by_key(|(client, app)| {
                let on_screen = app
                    .report
                    .thread_id
                    .as_ref()
                    .is_some_and(|shown| shown.as_str() == thread);
                (
                    tab.is_some() && has(app),
                    assigned == Some(*client),
                    on_screen,
                    has(app),
                    app.report.active,
                    app.order,
                )
            })
            .map(|(client, _)| *client)
    }

    /// Forgets the app on socket `client`. Dropping a waiting sender wakes its
    /// request, which says the app is gone.
    fn forget(&mut self, client: u64) {
        self.apps.remove(&client);
        self.assigned.retain(|_, assigned| *assigned != client);
        self.pending.retain(|_, pending| pending.client != client);
    }
}

#[derive(Default)]
pub struct PreviewBridge {
    inner: Mutex<Inner>,
}

/// An app's place on the request stream, until it drops as the stream ends.
pub struct Listener {
    bridge: Arc<PreviewBridge>,
    client: u64,
    /// Its own end of the stream, so a stream the socket opened after it is
    /// left alone when it drops.
    sender: mpsc::UnboundedSender<RequestItem>,
    pub requests: mpsc::UnboundedReceiver<RequestItem>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let mut inner = self.bridge.inner();
        if inner
            .apps
            .get(&self.client)
            .is_some_and(|app| app.sender.same_channel(&self.sender))
        {
            inner.forget(self.client);
        }
    }
}

/// Takes a request off the list however its call ends, as when the agent's
/// connection closes while it waits.
struct Waiting<'a> {
    bridge: &'a PreviewBridge,
    request_id: String,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.bridge.inner().pending.remove(&self.request_id);
    }
}

impl PreviewBridge {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts sending requests to the app on socket `client`. The first item
    /// is [`RequestItem::Ready`], after which it reports its tabs.
    pub fn listen(self: &Arc<Self>, client: u64) -> Listener {
        let (sender, requests) = mpsc::unbounded_channel();
        let _ = sender.send(RequestItem::Ready);
        let mut inner = self.inner();
        // A socket that opens the stream again starts over.
        inner.forget(client);
        let order = inner.next();
        inner.apps.insert(
            client,
            App {
                sender: sender.clone(),
                report: ReportInput::default(),
                order,
            },
        );
        Listener {
            bridge: self.clone(),
            client,
            sender,
            requests,
        }
    }

    /// Records the tabs the app on socket `client` has now.
    pub fn report(&self, client: u64, report: ReportInput) -> Result<(), String> {
        let mut inner = self.inner();
        let order = inner.next();
        let Some(app) = inner.apps.get_mut(&client) else {
            return Err(format!(
                "Follow {SUBSCRIBE_REQUESTS} before reporting tabs."
            ));
        };
        if report.active {
            app.order = order;
        }
        app.report = report;
        Ok(())
    }

    /// Hands the app's answer to the request waiting for it. An answer from
    /// another socket, or for a request that gave up, is refused.
    pub fn respond(&self, client: u64, answer: RespondInput) -> Result<(), String> {
        let mut inner = self.inner();
        let id = answer.request_id;
        match inner.pending.get(&id) {
            None => return Err(format!("Request {id} is not waiting for an answer.")),
            Some(pending) if pending.client != client => {
                return Err(format!("Request {id} went to another app."));
            }
            Some(_) => {}
        }
        let Some(pending) = inner.pending.remove(&id) else {
            return Ok(());
        };
        let outcome = match (answer.result, answer.error) {
            (_, Some(error)) if error.trim().is_empty() => {
                Err("The tern app could not do it.".to_owned())
            }
            (_, Some(error)) => Err(error),
            (Some(result), None) => Ok(result),
            (None, None) => Err("The tern app answered without a result.".to_owned()),
        };
        let _ = pending.waiting.send(outcome);
        Ok(())
    }

    /// Does `operation` on `thread`'s tab `tab`, or the one its agent works in,
    /// and answers what the app reported.
    pub async fn request(
        &self,
        thread: &str,
        tab: Option<String>,
        operation: Operation,
        timeout: Duration,
    ) -> Answer {
        let (read, check) = (operation.is_read(), check(&operation));
        let (waiting, answer) = {
            let mut inner = self.inner();
            let client = inner
                .app_for(thread, tab.as_deref())
                .ok_or_else(|| NOT_CONNECTED.to_owned())?;
            let request_id = format!("preview:{}", inner.next());
            let request = RequestItem::Request(Request {
                request_id: request_id.clone(),
                thread_id: ThreadId(thread.to_owned()),
                tab_id: tab,
                operation,
                timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            });
            let sent = inner
                .apps
                .get(&client)
                .is_some_and(|app| app.sender.send(request).is_ok());
            if !sent {
                return Err(NOT_CONNECTED.to_owned());
            }
            inner.assigned.insert(thread.to_owned(), client);
            let (waiting, answer) = oneshot::channel();
            inner
                .pending
                .insert(request_id.clone(), Pending { client, waiting });
            let waiting = Waiting {
                bridge: self,
                request_id,
            };
            (waiting, answer)
        };
        let answered = tokio::time::timeout(timeout + GRACE, answer).await;
        drop(waiting);
        match answered {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(format!(
                "The tern app disconnected before it answered, so it is not known whether this happened. {check}"
            )),
            Err(_) if read => Err(format!(
                "The tern app did not answer within {} ms.",
                timeout.as_millis()
            )),
            Err(_) => Err(format!(
                "The tern app did not answer within {} ms, so it is not known whether this happened. {check}",
                timeout.as_millis()
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tern_protocol::preview_automation::ReportedTab;

    /// How long an answer may take, which only stops a test that hangs.
    const WAIT: Duration = Duration::from_secs(60);

    fn report(thread: Option<&str>, tabs: &[(&str, &str)]) -> ReportInput {
        ReportInput {
            active: false,
            thread_id: thread.map(|thread| ThreadId(thread.to_owned())),
            tabs: tabs
                .iter()
                .map(|(thread, tab)| ReportedTab {
                    thread_id: ThreadId((*thread).to_owned()),
                    tab_id: (*tab).to_owned(),
                })
                .collect(),
        }
    }

    async fn app(bridge: &Arc<PreviewBridge>, client: u64, report: ReportInput) -> Listener {
        let mut listener = bridge.listen(client);
        assert_eq!(listener.requests.recv().await, Some(RequestItem::Ready));
        bridge.report(client, report).expect("reported");
        listener
    }

    async fn next(listener: &mut Listener) -> Request {
        match listener.requests.recv().await {
            Some(RequestItem::Request(request)) => request,
            other => panic!("expected a request, got {other:?}"),
        }
    }

    fn ask(
        bridge: &Arc<PreviewBridge>,
        thread: &'static str,
        tab: Option<&str>,
    ) -> tokio::task::JoinHandle<Answer> {
        let (bridge, tab) = (bridge.clone(), tab.map(str::to_owned));
        tokio::spawn(async move { bridge.request(thread, tab, Operation::Status, WAIT).await })
    }

    fn done(bridge: &PreviewBridge, client: u64, request: &Request) -> Result<(), String> {
        bridge.respond(
            client,
            RespondInput {
                request_id: request.request_id.clone(),
                result: Some(json!({ "by": client })),
                error: None,
            },
        )
    }

    #[tokio::test]
    async fn a_request_with_no_app_says_so() {
        let bridge = Arc::new(PreviewBridge::default());
        let answer = bridge.request("t", None, Operation::Status, WAIT).await;
        assert_eq!(answer, Err(NOT_CONNECTED.to_owned()));
        assert!(bridge.report(1, ReportInput::default()).is_err());
    }

    #[tokio::test]
    async fn a_request_goes_to_the_window_with_the_thread_and_stays_there() {
        let bridge = Arc::new(PreviewBridge::default());
        let mut shows = app(&bridge, 1, report(Some("t"), &[])).await;
        let mut other = app(&bridge, 2, report(Some("u"), &[("u", "u-1")])).await;

        let first = ask(&bridge, "t", None);
        let request = next(&mut shows).await;
        assert_eq!(request.thread_id.as_str(), "t");
        // Another app may not answer for it, and an answer comes once.
        assert!(done(&bridge, 2, &request).is_err());
        done(&bridge, 1, &request).expect("answered");
        assert!(done(&bridge, 1, &request).is_err());
        assert_eq!(first.await.expect("joined"), Ok(json!({ "by": 1 })));

        // The user moves both windows; the thread keeps its app.
        bridge.report(1, report(None, &[])).expect("reported");
        bridge.report(2, report(Some("t"), &[])).expect("reported");
        let second = ask(&bridge, "t", None);
        done(&bridge, 1, &next(&mut shows).await).expect("answered");
        assert_eq!(second.await.expect("joined"), Ok(json!({ "by": 1 })));

        // A tab it names is where that tab is.
        bridge
            .report(2, report(None, &[("t", "t-9")]))
            .expect("reported");
        let named = ask(&bridge, "t", Some("t-9"));
        let request = next(&mut other).await;
        assert_eq!(request.tab_id.as_deref(), Some("t-9"));
        done(&bridge, 2, &request).expect("answered");
        assert_eq!(named.await.expect("joined"), Ok(json!({ "by": 2 })));
    }

    #[tokio::test]
    async fn an_app_that_leaves_fails_its_requests_and_gives_the_thread_up() {
        let bridge = Arc::new(PreviewBridge::default());
        let mut first = app(&bridge, 1, report(Some("t"), &[])).await;
        let mut second = app(&bridge, 2, report(None, &[])).await;
        let asked = ask(&bridge, "t", None);
        next(&mut first).await;
        drop(first);
        let gone = asked.await.expect("joined");
        assert!(gone.is_err_and(|why| why.contains("disconnected")));
        let again = ask(&bridge, "t", None);
        done(&bridge, 2, &next(&mut second).await).expect("answered");
        assert_eq!(again.await.expect("joined"), Ok(json!({ "by": 2 })));
    }

    #[tokio::test]
    async fn a_failure_the_app_reports_is_never_a_success() {
        let bridge = Arc::new(PreviewBridge::default());
        let mut listener = app(&bridge, 1, report(None, &[])).await;
        let asked = ask(&bridge, "t", None);
        let request = next(&mut listener).await;
        bridge
            .respond(
                1,
                RespondInput {
                    request_id: request.request_id,
                    result: Some(json!({})),
                    error: Some("The tab closed.".to_owned()),
                },
            )
            .expect("answered");
        assert_eq!(
            asked.await.expect("joined"),
            Err("The tab closed.".to_owned())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_change_left_unanswered_is_not_known_to_have_happened() {
        let bridge = Arc::new(PreviewBridge::default());
        let mut listener = app(&bridge, 1, report(None, &[])).await;
        let answer = bridge
            .request("t", Some("t-1".to_owned()), Operation::Close, WAIT)
            .await;
        assert!(answer.is_err_and(|why| why.contains("not known whether this happened")));
        // Its late answer reaches no one.
        let request = next(&mut listener).await;
        assert!(done(&bridge, 1, &request).is_err());
    }
}
