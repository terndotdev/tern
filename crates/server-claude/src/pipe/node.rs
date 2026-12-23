//! The SDK in the Node program `bridge/src/claude` (`bin.ts claude-adapter`), on the bridge's
//! framing and process handling (`tern-server-bridge`).
//!
//! One program serves every query. It starts with the first request and again after it exits;
//! the queries it ran then end with [`STOPPED`]. What it reports is routed to each query by id:
//! messages and ends in the order it sent them, and callbacks to the query's
//! [`QueryCallbacks`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_bridge::{Bridge, CallError, Command, Event, Handler, Options, RpcError};
use tokio::sync::mpsc;

use super::{
    CallbackError, ClaudeSdk, Control, HistoryCall, HistoryTarget, PROTOCOL_VERSION, Probe, Query,
    QueryCallbacks, QueryControl, QueryEnd, QueryEvent, QueryFailure, QueryStart, SDK_MISSING,
    SdkAnswer, SdkError, SdkInfo, method,
};

/// What a query ends with when the Node program exits under it.
pub const STOPPED: &str = "Claude's adapter stopped unexpectedly. Send the message again; if it \
                           keeps happening, check the server logs.";

/// Why a [`Link`] request has no answer.
#[derive(Debug, Clone, PartialEq)]
pub enum LinkError {
    /// The program did not start or speaks another protocol.
    Start(String),
    /// It answered with an error.
    Failed(RpcError),
    /// It is not running (any more), or closed before it answered.
    Closed,
}

/// How requests reach the Node program.
pub trait Link: Send + Sync + 'static {
    /// Sends a request and answers with the start of the program that answered. With
    /// `generation`, only that start may answer: a program started since then never ran the
    /// query the request is about, so it is not started for it.
    fn request(
        &self,
        generation: Option<u64>,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<(u64, Value), LinkError>>;
}

/// The program as `tern-server-bridge` runs it.
pub struct BridgeLink(pub Arc<Bridge>);

impl Link for BridgeLink {
    fn request(
        &self,
        generation: Option<u64>,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<(u64, Value), LinkError>> {
        let bridge = self.0.clone();
        Box::pin(async move {
            let client = match generation {
                None => bridge
                    .client()
                    .await
                    .map_err(|error| LinkError::Start(error.to_string()))?,
                Some(generation) => match bridge.running().await {
                    Some(client) if client.generation == generation => client,
                    _ => return Err(LinkError::Closed),
                },
            };
            match client.request(method, params).await {
                Ok(answer) => Ok((client.generation, answer)),
                Err(CallError::Failed(error)) => Err(LinkError::Failed(error)),
                Err(CallError::Closed) => Err(LinkError::Closed),
            }
        })
    }
}

struct Route {
    events: mpsc::UnboundedSender<QueryEvent>,
    callbacks: Arc<dyn QueryCallbacks>,
    /// The program's start that runs it, once `query.start` was answered.
    generation: Option<u64>,
}

/// Routes what the program reports to the queries it is about.
#[derive(Default)]
pub struct Router {
    queries: Mutex<HashMap<String, Route>>,
    /// The latest start that exited. Starts count up, so a query answered by a start no later
    /// than this one has already lost its program.
    last_exited: AtomicU64,
}

const ROUTES_POISONED: &str =
    "Claude query routing state is poisoned. Restart the server before starting another query.";

impl Router {
    #[cfg(test)]
    pub(super) fn poison_for_test(&self) {
        let queries = &self.queries;
        let result = std::panic::catch_unwind(|| {
            let _guard = queries.lock().unwrap();
            panic!("poison the test router");
        });
        assert!(result.is_err());
    }

    fn routes(&self) -> Result<MutexGuard<'_, HashMap<String, Route>>, SdkError> {
        self.queries.lock().map_err(|mut poisoned| {
            // Discard potentially inconsistent routes and end their queries.
            let abandoned = std::mem::take(&mut **poisoned.get_mut());
            drop(poisoned);
            if !abandoned.is_empty() {
                tracing::warn!(ROUTES_POISONED);
            }
            for route in abandoned.into_values() {
                stop(route, ROUTES_POISONED);
            }
            SdkError::Unavailable(ROUTES_POISONED.to_owned())
        })
    }

    fn add(&self, query_id: &str, route: Route) -> Result<(), SdkError> {
        self.routes()?.insert(query_id.to_owned(), route);
        Ok(())
    }

    fn started(&self, query_id: &str, generation: u64) -> Result<(), SdkError> {
        let mut queries = self.routes()?;
        if let Some(route) = queries.get_mut(query_id) {
            route.generation = Some(generation);
        }
        // The program may have exited between its answer and this.
        if generation <= self.last_exited.load(Ordering::Acquire)
            && let Some(route) = queries.remove(query_id)
        {
            stop(route, STOPPED);
        }
        Ok(())
    }

    fn remove(&self, query_id: &str) -> Result<Option<Route>, SdkError> {
        Ok(self.routes()?.remove(query_id))
    }

    fn generation(&self, query_id: &str) -> Result<Option<u64>, SdkError> {
        self.routes()?
            .get(query_id)
            .map(|route| route.generation)
            .ok_or(SdkError::NotRunning)
    }

    fn callbacks(&self, query_id: &str) -> Result<Option<Arc<dyn QueryCallbacks>>, SdkError> {
        Ok(self
            .routes()?
            .get(query_id)
            .map(|route| route.callbacks.clone()))
    }

    /// A notification the program sent.
    pub fn notification(&self, method: &str, params: Value) {
        let Some(query_id) = params["queryId"].as_str() else {
            tracing::warn!(
                method,
                "Claude's adapter sent a notification without a query id"
            );
            return;
        };
        match method {
            method::MESSAGE => {
                let Ok(queries) = self.routes() else { return };
                match queries.get(query_id) {
                    Some(route) => {
                        let _ = route
                            .events
                            .send(QueryEvent::Message(params["message"].clone()));
                    }
                    None => tracing::debug!(query_id, "a message for a query that ended"),
                }
            }
            method::ENDED => {
                if let Ok(Some(route)) = self.remove(query_id) {
                    let end = QueryEnd {
                        error: params
                            .get("error")
                            .filter(|error| error.is_object())
                            .map(QueryFailure::from_value),
                        stderr: params["stderr"].as_str().map(str::to_owned),
                    };
                    let _ = route.events.send(QueryEvent::Ended(end));
                }
            }
            _ => tracing::warn!(method, "Claude's adapter sent an unknown notification"),
        }
    }

    /// The program's start `generation` exited: the queries it ran end.
    pub fn exited(&self, generation: u64) {
        let ended: Vec<Route> = {
            let Ok(mut queries) = self.routes() else {
                return;
            };
            self.last_exited.fetch_max(generation, Ordering::AcqRel);
            let ids: Vec<String> = queries
                .iter()
                .filter(|(_, route)| route.generation == Some(generation))
                .map(|(id, _)| id.clone())
                .collect();
            ids.iter().filter_map(|id| queries.remove(id)).collect()
        };
        ended.into_iter().for_each(|route| stop(route, STOPPED));
    }
}

/// Ends a query that lost its route to the program.
fn stop(route: Route, message: &str) {
    let _ = route.events.send(QueryEvent::Ended(QueryEnd {
        error: Some(QueryFailure {
            message: message.to_owned(),
            ..QueryFailure::default()
        }),
        stderr: None,
    }));
}

impl Handler for Router {
    fn request(
        &self,
        method: String,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, RpcError>> {
        let callbacks = params["queryId"]
            .as_str()
            .map(|query_id| self.callbacks(query_id))
            .transpose()
            .map(Option::flatten);
        Box::pin(async move {
            let Some(callbacks) =
                callbacks.map_err(|_| RpcError::new(RpcError::INTERNAL, ROUTES_POISONED))?
            else {
                return Err(RpcError::new(
                    RpcError::FAILED,
                    "the query this is about is not running",
                ));
            };
            let failed = |CallbackError(message)| RpcError::new(RpcError::FAILED, message);
            match method.as_str() {
                method::SPAWNED => {
                    let pid = params["pid"]
                        .as_u64()
                        .and_then(|pid| u32::try_from(pid).ok())
                        .ok_or_else(|| RpcError::new(RpcError::INVALID_PARAMS, "pid is missing"))?;
                    // Claude Code runs without this; only what it leaves running may then stay.
                    if let Err(error) = tern_server_process::follow(pid) {
                        tracing::warn!(pid, %error, "could not take hold of what Claude Code starts");
                    }
                    callbacks.spawned(pid).await.map_err(failed)?;
                    Ok(Value::Null)
                }
                method::CAN_USE_TOOL => callbacks.can_use_tool(params).await.map_err(failed),
                method::ELICITATION => callbacks.elicitation(params).await.map_err(failed),
                method::USER_DIALOG => callbacks.user_dialog(params).await.map_err(failed),
                method::HOOK => callbacks.hook(params).await.map_err(failed),
                _ => Err(RpcError::method_not_found(&method)),
            }
        })
    }
}

/// The SDK in the Node program.
pub struct NodePipe {
    link: Arc<dyn Link>,
    router: Arc<Router>,
    next_query: AtomicU64,
    bridge: Option<Arc<Bridge>>,
}

/// How long the program gets to answer `initialize`. Run from source, it loads TypeScript.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);

impl NodePipe {
    /// The SDK behind `link`, whose reports reach `router`.
    pub fn new(link: Arc<dyn Link>, router: Arc<Router>) -> Self {
        Self {
            link,
            router,
            next_query: AtomicU64::new(1),
            bridge: None,
        }
    }

    /// The SDK in the program `command` runs, started on the first request. Needs a Tokio
    /// runtime, which forwards what the program reports.
    pub fn spawn(command: Command) -> Self {
        let router = Arc::new(Router::default());
        let mut options = Options::new(command, router.clone(), PROTOCOL_VERSION);
        options.startup_timeout = STARTUP_TIMEOUT;
        let (bridge, mut events) = Bridge::new(options);
        let forwarding = Arc::downgrade(&router);
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(router) = forwarding.upgrade() else {
                    break;
                };
                match event {
                    Event::Notification { method, params, .. } => {
                        router.notification(&method, params);
                    }
                    Event::Exited { generation, status } => {
                        tracing::info!(generation, ?status, "Claude's adapter exited");
                        router.exited(generation);
                    }
                }
            }
        });
        Self {
            link: Arc::new(BridgeLink(bridge.clone())),
            router,
            next_query: AtomicU64::new(1),
            bridge: Some(bridge),
        }
    }

    /// Stops the program, which ends every query and their CLIs.
    pub async fn shutdown(&self) {
        if let Some(bridge) = &self.bridge {
            bridge.shutdown().await;
        }
    }

    fn call(&self, method: &'static str, params: Value) -> SdkAnswer {
        let request = self.link.request(None, method, params);
        Box::pin(async move {
            request
                .await
                .map(|(_, answer)| answer)
                .map_err(sdk_error(method))
        })
    }
}

fn sdk_error(method: &'static str) -> impl Fn(LinkError) -> SdkError {
    move |error| match error {
        LinkError::Start(reason) => SdkError::Unavailable(reason),
        LinkError::Failed(error) if error.code == SDK_MISSING => SdkError::Missing,
        LinkError::Failed(error) => SdkError::Failed {
            method,
            message: error.message,
        },
        LinkError::Closed => SdkError::Closed,
    }
}

impl ClaudeSdk for NodePipe {
    fn sdk(&self) -> SdkAnswer<SdkInfo> {
        let bridge = self.bridge.clone();
        Box::pin(async move {
            let bridge = bridge.ok_or_else(|| SdkError::Unavailable("no Node program".into()))?;
            let client = bridge
                .client()
                .await
                .map_err(|error| SdkError::Unavailable(error.to_string()))?;
            Ok(SdkInfo::from_initialize(&client.info))
        })
    }

    fn start(&self, start: QueryStart, callbacks: Arc<dyn QueryCallbacks>) -> SdkAnswer<Query> {
        let id = format!("q{}", self.next_query.fetch_add(1, Ordering::Relaxed));
        let (events, receiver) = mpsc::unbounded_channel();
        // Routed before the start is sent: the CLI may ask for its process to be recorded
        // before the start is answered.
        if let Err(error) = self.router.add(
            &id,
            Route {
                events,
                callbacks,
                generation: None,
            },
        ) {
            return Box::pin(async move { Err(error) });
        }
        let mut hooks = start.hooks;
        hooks.retain(|_, matchers| matchers.as_array().is_some_and(|list| !list.is_empty()));
        let params = json!({
            "queryId": id,
            "options": start.options,
            "callbacks": {
                "canUseTool": start.callbacks.can_use_tool,
                "onElicitation": start.callbacks.on_elicitation,
                "onUserDialog": start.callbacks.on_user_dialog,
            },
            "hooks": hooks,
        });
        let request = self.link.request(None, method::QUERY_START, params);
        let router = self.router.clone();
        let link = self.link.clone();
        Box::pin(async move {
            match request.await {
                Ok((generation, _)) => {
                    router.started(&id, generation)?;
                    Ok(Query {
                        control: Arc::new(NodeQuery {
                            id: id.clone(),
                            link,
                            router,
                        }),
                        id,
                        events: receiver,
                    })
                }
                Err(error) => {
                    let _ = router.remove(&id);
                    Err(sdk_error(method::QUERY_START)(error))
                }
            }
        })
    }

    fn probe(&self, probe: Probe) -> SdkAnswer {
        self.call(
            method::PROBE,
            json!({
                "options": probe.options,
                "usage": probe.usage,
                "settings": probe.settings,
                "finish": probe.finish,
            }),
        )
    }

    fn settings(&self, cwd: Option<String>, sources: Vec<String>) -> SdkAnswer {
        self.call(
            method::SETTINGS,
            json!({ "cwd": cwd, "settingSources": sources }),
        )
    }

    fn history(&self, call: HistoryCall, target: HistoryTarget) -> SdkAnswer {
        let (method, params) = call.encode(&target);
        self.call(method, params)
    }
}

/// One query in the program.
struct NodeQuery {
    id: String,
    link: Arc<dyn Link>,
    router: Arc<Router>,
}

impl NodeQuery {
    fn send(&self, method: &'static str, params: Value) -> SdkAnswer {
        let generation = self.router.generation(&self.id);
        let link = self.link.clone();
        Box::pin(async move {
            let generation = generation?;
            link.request(generation, method, params)
                .await
                .map(|(_, answer)| answer)
                .map_err(sdk_error(method))
        })
    }
}

impl QueryControl for NodeQuery {
    fn input(&self, message: Value) -> SdkAnswer<()> {
        let sent = self.send(
            method::QUERY_INPUT,
            json!({ "queryId": self.id, "message": message }),
        );
        Box::pin(async move { sent.await.map(drop) })
    }

    fn control(&self, control: Control) -> SdkAnswer {
        let (operation, input) = control.encode();
        self.send(
            method::QUERY_CONTROL,
            json!({ "queryId": self.id, "operation": operation, "input": input }),
        )
    }

    fn close(&self, kill: bool) -> SdkAnswer<()> {
        let sent = self.send(
            method::QUERY_CLOSE,
            json!({ "queryId": self.id, "kill": kill }),
        );
        Box::pin(async move {
            match sent.await {
                // A query that already ended is closed.
                Ok(_) | Err(SdkError::NotRunning | SdkError::Closed) => Ok(()),
                Err(error) => Err(error),
            }
        })
    }
}
