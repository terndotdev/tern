//! One instance's sign-in (`provider-core/src/server/providerAuthFlow.ts`): a flow that starts,
//! waits for what the person does, checks it and ends, while every client follows its state.
//!
//! - **One at a time.** A sign-in, a sign-out or removing a method runs alone; a second start from
//!   the same client answers the running one's state.
//! - **Owner.** The client that started a flow (its auth session) sees the flow's page and
//!   questions; any other client sees only that a sign-in is in progress elsewhere.
//! - **Sessions.** A sign-in or sign-out first stops the sessions that ran on the old sign-in:
//!   the registry's own (`stop_sessions`) and the ones the driver admitted under
//!   [`AuthFlow::access`]. While it runs, no new one is admitted.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::{BoxStream, StreamExt};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::SetupError;

/// How long a flow may wait before it expires.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// What answers a question the flow asked the person, with their answer.
pub type Respond = Arc<dyn Fn(Value) -> BoxFuture<'static, Result<(), SetupError>> + Send + Sync>;
/// Takes the redirect URL the person pasted into a browser interaction that accepts one.
pub type Complete = Arc<dyn Fn(String) -> BoxFuture<'static, Result<(), SetupError>> + Send + Sync>;
/// Stops something a sign-in change must not leave running.
pub type Stop = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;
/// Stops the registry's sessions of the instance (and of instances sharing its sign-in).
pub type StopSessions = BoxFuture<'static, Result<(), SetupError>>;

/// Who keeps the credentials, and which ones: instances with the same binding share a sign-in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    /// `provider` (the provider's own files) or `t3` (tern's secret store).
    pub owner: String,
    pub key: String,
}

/// A driver's side of the sign-in.
pub trait Authenticator: Send + Sync + 'static {
    /// The sign-in methods the provider offers now (`ProviderAuthMethod[]`).
    fn methods(&self) -> BoxFuture<'static, Result<Vec<Value>, SetupError>>;
    /// The method a start without one uses, before the first listed.
    fn default_method(&self) -> Option<String> {
        None
    }
    /// Whether the methods are read again after a sign-in or sign-out.
    fn refresh_methods_after_auth(&self) -> bool {
        false
    }
    /// Runs the sign-in. It fails with text for the person, never a token.
    fn authenticate(
        &self,
        method: String,
        flow: FlowContext,
    ) -> BoxFuture<'static, Result<(), SetupError>>;
    /// Signs out; the answer, when there is one, is what the person reads after.
    fn logout(&self) -> BoxFuture<'static, Result<Option<String>, SetupError>>;
    /// Whether saved methods can be removed.
    fn removes_methods(&self) -> bool {
        false
    }
    fn remove_method(&self, _method: String) -> BoxFuture<'static, Result<(), SetupError>> {
        Box::pin(async { Ok(()) })
    }
    /// Whether a message typed in a thread is this provider's sign-out command.
    fn is_logout_prompt(&self, _text: &str, _has_attachments: bool) -> bool {
        false
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Idle,
    Auth,
    Stopping,
    Closed,
}

struct Flow {
    id: String,
    owner: String,
    expires_at: i64,
    respond: Option<Respond>,
    complete: Option<Complete>,
    task: Option<tokio::task::AbortHandle>,
    response: Option<tokio::task::AbortHandle>,
}

struct Inner {
    operation: Operation,
    active: Option<Flow>,
    /// What the driver admitted under [`AuthFlow::access`], by id.
    owned: HashMap<u64, Stop>,
    next_owned: u64,
}

/// The state every client follows: whose flow it is, and the `ProviderAuthState`.
type Shown = (Option<String>, Value);

pub struct AuthFlow {
    instance_id: String,
    binding: Binding,
    authenticator: Arc<dyn Authenticator>,
    timeout: Duration,
    me: Weak<AuthFlow>,
    inner: Mutex<Inner>,
    /// Serializes the steps that read and change the operation with what they publish.
    lock: tokio::sync::Mutex<()>,
    state: watch::Sender<Shown>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn now_millis() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// What the flow lends `authenticate`: its id and expiry, and how to show what the person must do.
#[derive(Clone)]
pub struct FlowContext {
    pub flow_id: String,
    pub expires_at: i64,
    flow: Weak<AuthFlow>,
}

impl FlowContext {
    /// Shows `interaction` (`ProviderAuthInteraction`) to the flow's owner; `respond` takes the
    /// answer to it.
    pub fn set_interaction(&self, interaction: Value, respond: Option<Respond>) {
        self.show(interaction, respond, None);
    }

    /// Shows a browser `interaction` that accepts a pasted redirect, which `complete` takes.
    pub fn set_browser_interaction(&self, interaction: Value, complete: Complete) {
        self.show(interaction, None, Some(complete));
    }

    fn show(&self, interaction: Value, respond: Option<Respond>, complete: Option<Complete>) {
        let Some(flow) = self.flow.upgrade() else {
            return;
        };
        let mut inner = lock(&flow.inner);
        let Some(active) = inner
            .active
            .as_mut()
            .filter(|active| active.id == self.flow_id)
        else {
            return;
        };
        active.respond = respond;
        active.complete = complete;
        let url = match interaction["type"].as_str() {
            Some("browser" | "deviceCode") => interaction["url"].clone(),
            _ => Value::Null,
        };
        drop(inner);
        flow.publish_flow(
            &self.flow_id,
            json!({
                "phase": "waiting",
                "interaction": interaction,
                "authorizationUrl": url,
                "message": "Complete sign-in to continue.",
            }),
        );
    }

    /// Says the sign-in is being checked; the person has nothing more to do.
    pub fn verifying(&self) {
        let Some(flow) = self.flow.upgrade() else {
            return;
        };
        if let Some(active) = lock(&flow.inner)
            .active
            .as_mut()
            .filter(|active| active.id == self.flow_id)
        {
            active.respond = None;
            active.complete = None;
        }
        flow.publish_flow(
            &self.flow_id,
            json!({
                "phase": "verifying",
                "interaction": null,
                "authorizationUrl": null,
                "message": "Checking provider sign-in.",
            }),
        );
    }
}

/// Something admitted while no sign-in changes; dropped when it ends.
pub struct Access {
    flow: Weak<AuthFlow>,
    id: u64,
}

impl Drop for Access {
    fn drop(&mut self) {
        if let Some(flow) = self.flow.upgrade() {
            lock(&flow.inner).owned.remove(&self.id);
        }
    }
}

impl AuthFlow {
    pub fn new(
        instance_id: &str,
        binding: Binding,
        authenticator: Arc<dyn Authenticator>,
    ) -> Arc<Self> {
        Self::with_timeout(instance_id, binding, authenticator, DEFAULT_TIMEOUT)
    }

    pub fn with_timeout(
        instance_id: &str,
        binding: Binding,
        authenticator: Arc<dyn Authenticator>,
        timeout: Duration,
    ) -> Arc<Self> {
        let empty = empty_state(instance_id, &binding);
        let flow = Arc::new_cyclic(|me| Self {
            instance_id: instance_id.to_owned(),
            binding,
            authenticator,
            timeout,
            me: me.clone(),
            inner: Mutex::new(Inner {
                operation: Operation::Idle,
                active: None,
                owned: HashMap::new(),
                next_owned: 0,
            }),
            lock: tokio::sync::Mutex::new(()),
            state: watch::channel((None, empty)).0,
        });
        let weak = Arc::downgrade(&flow);
        tokio::spawn(async move {
            if let Some(flow) = weak.upgrade() {
                flow.refresh_methods().await;
            }
        });
        flow
    }

    pub fn binding(&self) -> &Binding {
        &self.binding
    }

    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    fn error(&self, operation: &str, detail: &str) -> SetupError {
        SetupError::new(&self.instance_id, operation, detail)
    }

    fn empty(&self) -> Value {
        let mut empty = empty_state(&self.instance_id, &self.binding);
        if let Some(methods) = self.state.borrow().1.get("methods") {
            empty["methods"] = methods.clone();
        } else {
            empty["methods"] = json!([]);
        }
        empty
    }

    /// Whether a sign-in, sign-out or removal runs (`isChangingCredentials`).
    pub fn is_changing(&self) -> bool {
        lock(&self.inner).operation != Operation::Idle
    }

    pub fn is_logout_prompt(&self, text: &str, has_attachments: bool) -> bool {
        self.authenticator.is_logout_prompt(text, has_attachments)
    }

    /// Admits something that runs on the current sign-in (`withAccess`): refused while the
    /// sign-in changes, and stopped with `stop` when it next changes.
    pub fn access(&self, stop: Stop) -> Result<Access, SetupError> {
        let mut inner = lock(&self.inner);
        if inner.operation != Operation::Idle {
            return Err(self.error(
                "session",
                "Provider sign-in is changing. Try again after it finishes.",
            ));
        }
        inner.next_owned += 1;
        let id = inner.next_owned;
        inner.owned.insert(id, stop);
        Ok(Access {
            flow: self.me.clone(),
            id,
        })
    }

    async fn stop_owned(&self) {
        let owned: Vec<Stop> = lock(&self.inner)
            .owned
            .drain()
            .map(|(_, stop)| stop)
            .collect();
        futures_util::future::join_all(owned.iter().map(|stop| stop())).await;
    }

    /// Reads the methods again; a failure keeps the ones known and says why.
    pub async fn refresh_methods(&self) {
        match self.authenticator.methods().await {
            Ok(methods) => self
                .state
                .send_modify(|(_, state)| state["methods"] = json!(methods)),
            Err(error) => self.state.send_modify(|(_, state)| {
                if state.get("methods").is_none() {
                    state["methods"] = json!([]);
                }
                state["message"] = json!(error.detail);
            }),
        }
    }

    /// Merges `patch` into the state, while flow `id` is the active one.
    fn publish_flow(&self, id: &str, patch: Value) {
        let owner = {
            let inner = lock(&self.inner);
            match inner.active.as_ref().filter(|active| active.id == id) {
                Some(active) => active.owner.clone(),
                None => return,
            }
        };
        self.state.send_modify(|(shown_owner, state)| {
            *shown_owner = Some(owner);
            for (key, value) in patch.as_object().into_iter().flatten() {
                state[key] = value.clone();
            }
        });
    }

    fn set_state(&self, owner: Option<String>, state: Value) {
        self.state.send_replace((owner, state));
    }

    /// The state now.
    pub fn current(&self) -> Value {
        self.state.borrow().1.clone()
    }

    /// Starts a sign-in for `owner` with `method`, or the default one; answers the state it starts
    /// with. The sessions on the old sign-in stop first.
    pub fn start(
        &self,
        owner: &str,
        stop_sessions: StopSessions,
        method: Option<String>,
    ) -> BoxFuture<'_, Result<Value, SetupError>> {
        let owner = owner.to_owned();
        Box::pin(async move {
            let _locked = self.lock.lock().await;
            {
                let inner = lock(&self.inner);
                if inner.operation == Operation::Auth
                    && inner
                        .active
                        .as_ref()
                        .is_some_and(|active| active.owner == owner)
                {
                    return Ok(self.current());
                }
                if inner.operation != Operation::Idle {
                    return Err(self.error("start", "Provider setup is already in progress."));
                }
            }
            let id = uuid_v4();
            let expires_at = now_millis() + self.timeout.as_millis() as i64;
            let mut state = self.empty();
            state["phase"] = json!("starting");
            state["flowId"] = json!(id);
            state["expiresAt"] = json!(iso(expires_at));
            state["message"] = json!("Starting sign-in.");
            {
                let mut inner = lock(&self.inner);
                inner.operation = Operation::Auth;
                inner.active = Some(Flow {
                    id: id.clone(),
                    owner: owner.clone(),
                    expires_at,
                    respond: None,
                    complete: None,
                    task: None,
                    response: None,
                });
            }
            self.set_state(Some(owner), state.clone());
            let task = tokio::spawn(run_flow(
                self.me.clone(),
                id.clone(),
                expires_at,
                method,
                stop_sessions,
            ));
            if let Some(active) = lock(&self.inner)
                .active
                .as_mut()
                .filter(|active| active.id == id)
            {
                active.task = Some(task.abort_handle());
            }
            Ok(state)
        })
    }

    /// The active flow of `owner` with `id`, unexpired.
    fn require_flow(&self, owner: &str, id: &str, operation: &str) -> Result<(), SetupError> {
        let inner = lock(&self.inner);
        let live = inner.operation == Operation::Auth
            && inner.active.as_ref().is_some_and(|active| {
                active.owner == owner && active.id == id && now_millis() < active.expires_at
            });
        if live {
            Ok(())
        } else {
            Err(self.error(
                operation,
                "This sign-in is no longer active in this client.",
            ))
        }
    }

    /// Finishes `owner`'s flow with the redirect URL they pasted (`{flowId, callbackUrl}`), for a
    /// browser that could not reach the server's callback.
    pub fn complete<'a>(
        &'a self,
        owner: &'a str,
        input: &'a Value,
    ) -> BoxFuture<'a, Result<Value, SetupError>> {
        Box::pin(async move {
            let complete = {
                let _locked = self.lock.lock().await;
                let flow_id = input["flowId"].as_str().unwrap_or_default();
                self.require_flow(owner, flow_id, "complete")?;
                let state = self.current();
                let interaction = &state["interaction"];
                lock(&self.inner)
                    .active
                    .as_ref()
                    .and_then(|active| active.complete.clone())
                    .filter(|_| {
                        state["phase"] == "waiting"
                            && interaction["type"] == "browser"
                            && interaction["acceptsCallback"] == true
                    })
            };
            let Some(complete) = complete else {
                return Err(self.error("complete", "This sign-in does not accept a redirect URL."));
            };
            // Without the lock: delivering the redirect may wait, and a cancel must not.
            let url = input["callbackUrl"].as_str().unwrap_or_default().trim();
            complete(url.to_owned()).await?;
            Ok(self.current())
        })
    }

    /// Answers the question the flow asked (`{flowId, interactionId, response}`).
    pub fn respond<'a>(
        &'a self,
        owner: &'a str,
        input: &'a Value,
    ) -> BoxFuture<'a, Result<Value, SetupError>> {
        Box::pin(async move {
            let flow_id = input["flowId"].as_str().unwrap_or_default();
            let (callback, done) = {
                let _locked = self.lock.lock().await;
                self.require_flow(owner, flow_id, "respond")?;
                let interaction = self.current()["interaction"].clone();
                let mut inner = lock(&self.inner);
                let Some(active) = inner.active.as_mut() else {
                    return Err(self.error(
                        "respond",
                        "This sign-in is no longer active in this client.",
                    ));
                };
                let matches = interaction.is_object()
                    && interaction["id"] == input["interactionId"]
                    && interaction["type"] == input["response"]["type"];
                let Some(callback) = active.respond.clone().filter(|_| matches) else {
                    return Err(self.error(
                        "respond",
                        "This sign-in interaction is no longer available.",
                    ));
                };
                if active.response.is_some() {
                    return Err(self.error("respond", "A sign-in response is already in progress."));
                }
                let response = input["response"].clone();
                let task = tokio::spawn(async move { callback(response).await });
                active.response = Some(task.abort_handle());
                (task, flow_id.to_owned())
            };
            let result = callback.await;
            if let Some(active) = lock(&self.inner)
                .active
                .as_mut()
                .filter(|active| active.id == done)
            {
                active.response = None;
            }
            match result {
                Ok(Ok(())) => Ok(self.current()),
                Ok(Err(error)) => Err(error),
                // Cancelled with its flow.
                Err(_) => Ok(self.current()),
            }
        })
    }

    /// Cancels `owner`'s flow `flow_id`.
    pub fn cancel<'a>(
        &'a self,
        owner: &'a str,
        flow_id: &'a str,
    ) -> BoxFuture<'a, Result<Value, SetupError>> {
        Box::pin(async move {
            let flow = {
                let _locked = self.lock.lock().await;
                self.require_flow(owner, flow_id, "respond")?;
                self.publish_flow(
                    flow_id,
                    json!({
                        "phase": "cancelled",
                        "interaction": null,
                        "authorizationUrl": null,
                        "expiresAt": null,
                        "message": "Sign-in cancelled.",
                    }),
                );
                let mut inner = lock(&self.inner);
                inner.operation = Operation::Stopping;
                inner.active.take()
            };
            if let Some(flow) = flow {
                stop_flow(&flow);
            }
            lock(&self.inner).operation = Operation::Idle;
            Ok(self.current())
        })
    }

    /// Signs out, after stopping the sessions on the sign-in.
    pub fn logout(&self, stop_sessions: StopSessions) -> BoxFuture<'_, Result<Value, SetupError>> {
        Box::pin(async move {
            let flow = {
                let _locked = self.lock.lock().await;
                let mut inner = lock(&self.inner);
                if !matches!(inner.operation, Operation::Idle | Operation::Auth) {
                    return Err(self.error("logout", "Provider setup is already stopping."));
                }
                inner.operation = Operation::Stopping;
                inner.active.take()
            };
            if let Some(flow) = &flow {
                stop_flow(flow);
            }
            let result = async {
                let stopped = stop_sessions.await;
                self.stop_owned().await;
                stopped?;
                let message = self.authenticator.logout().await?;
                if self.authenticator.refresh_methods_after_auth() {
                    self.refresh_methods().await;
                }
                Ok::<_, SetupError>(message)
            }
            .await;
            let mut state = self.empty();
            match &result {
                Ok(message) => {
                    state["phase"] = json!("idle");
                    state["message"] = json!(message.as_deref().unwrap_or("Signed out."));
                }
                Err(_) => {
                    state["phase"] = json!("failed");
                    state["message"] = json!("Could not sign out. Try again.");
                }
            }
            let _locked = self.lock.lock().await;
            self.set_state(None, state.clone());
            lock(&self.inner).operation = Operation::Idle;
            result.map(|_| state)
        })
    }

    /// Removes a saved sign-in method; refused while a sign-in runs.
    pub fn remove_method(
        &self,
        method: String,
    ) -> Option<BoxFuture<'_, Result<Value, SetupError>>> {
        if !self.authenticator.removes_methods() {
            return None;
        }
        Some(Box::pin(async move {
            let _locked = self.lock.lock().await;
            if lock(&self.inner).operation != Operation::Idle {
                return Err(self.error(
                    "removeMethod",
                    "Finish or cancel the existing sign-in first.",
                ));
            }
            self.authenticator.remove_method(method).await?;
            let methods = self.authenticator.methods().await?;
            let mut state = empty_state(&self.instance_id, &self.binding);
            state["methods"] = json!(methods);
            self.set_state(None, state.clone());
            Ok(state)
        }))
    }

    /// Another instance with the same binding changed the sign-in: what ran on it stops.
    pub fn invalidate(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _locked = self.lock.lock().await;
            if lock(&self.inner).operation != Operation::Idle {
                return;
            }
            self.stop_owned().await;
            let mut state = self.empty();
            state["message"] = json!("This provider's shared sign-in changed.");
            self.set_state(None, state);
        })
    }

    /// The state as `owner` sees it, now and on each change: another client's flow shows only
    /// that it is in progress.
    pub fn subscribe(&self, owner: &str) -> BoxStream<'static, Value> {
        let owner = owner.to_owned();
        let flow = self.me.clone();
        let changes = self.state.subscribe();
        futures_util::stream::unfold((changes, true), move |(mut changes, first)| {
            let owner = owner.clone();
            let flow = flow.clone();
            async move {
                if !first && changes.changed().await.is_err() {
                    return None;
                }
                let (shown_owner, state) = changes.borrow_and_update().clone();
                let active = flow
                    .upgrade()
                    .is_some_and(|flow| lock(&flow.inner).active.is_some());
                Some((
                    view(&owner, shown_owner.as_deref(), state, active),
                    (changes, false),
                ))
            }
        })
        .boxed()
    }

    /// The instance left the registry: any flow stops.
    pub fn close(&self) {
        let flow = {
            let mut inner = lock(&self.inner);
            inner.operation = Operation::Closed;
            inner.active.take()
        };
        if let Some(flow) = flow {
            stop_flow(&flow);
        }
    }

    /// The end of flow `id`, published unless it was cancelled or replaced meanwhile.
    async fn finish(&self, id: &str, result: Result<(), SetupError>) {
        {
            let _locked = self.lock.lock().await;
            let mut inner = lock(&self.inner);
            if inner.active.as_ref().is_none_or(|active| active.id != id) {
                return;
            }
            inner.operation = Operation::Stopping;
            if let Some(response) = inner
                .active
                .as_mut()
                .and_then(|active| active.response.take())
            {
                response.abort();
            }
        }
        let _locked = self.lock.lock().await;
        if lock(&self.inner)
            .active
            .as_ref()
            .is_none_or(|active| active.id != id)
        {
            return;
        }
        if self.authenticator.refresh_methods_after_auth() {
            self.refresh_methods().await;
        }
        let message = match &result {
            Ok(()) => "Sign-in complete.".to_owned(),
            Err(error) => error.detail.clone(),
        };
        self.publish_flow(
            id,
            json!({
                "phase": if result.is_ok() { "succeeded" } else { "failed" },
                "interaction": null,
                "authorizationUrl": null,
                "expiresAt": null,
                "message": message,
            }),
        );
        let mut inner = lock(&self.inner);
        inner.active = None;
        inner.operation = Operation::Idle;
    }
}

fn stop_flow(flow: &Flow) {
    if let Some(response) = &flow.response {
        response.abort();
    }
    if let Some(task) = &flow.task {
        task.abort();
    }
}

/// A flow's work: the methods, the sessions stopped, then the driver's sign-in, within the
/// flow's time.
async fn run_flow(
    flow: Weak<AuthFlow>,
    id: String,
    expires_at: i64,
    method: Option<String>,
    stop_sessions: StopSessions,
) {
    let Some(this) = flow.upgrade() else { return };
    let work = async {
        let methods = this.authenticator.methods().await?;
        this.publish_flow(&id, json!({ "methods": methods }));
        let chosen = method
            .or_else(|| this.authenticator.default_method())
            .or_else(|| {
                methods
                    .first()
                    .and_then(|method| method["id"].as_str())
                    .map(str::to_owned)
            });
        let Some(chosen) =
            chosen.filter(|chosen| methods.iter().any(|method| method["id"] == *chosen))
        else {
            return Err(this.error(
                "start",
                "The provider did not advertise this sign-in method.",
            ));
        };
        let stopped = stop_sessions.await;
        this.stop_owned().await;
        stopped?;
        let context = FlowContext {
            flow_id: id.clone(),
            expires_at,
            flow: flow.clone(),
        };
        this.authenticator.authenticate(chosen, context).await
    };
    let result = match tokio::time::timeout(this.timeout, work).await {
        Ok(result) => result,
        Err(_) => Err(this.error("start", "Sign-in expired. Start again.")),
    };
    this.finish(&id, result).await;
}

/// The state with nothing running.
fn empty_state(instance_id: &str, binding: &Binding) -> Value {
    json!({
        "instanceId": instance_id,
        "phase": "idle",
        "flowId": null,
        "authorizationUrl": null,
        "expiresAt": null,
        "message": null,
        "interaction": null,
        "credentialOwner": binding.owner,
    })
}

/// The state as `owner` sees it.
fn view(owner: &str, flow_owner: Option<&str>, mut state: Value, active: bool) -> Value {
    if flow_owner.is_none_or(|flow_owner| flow_owner == owner) {
        return state;
    }
    for key in ["flowId", "authorizationUrl", "interaction", "expiresAt"] {
        state[key] = Value::Null;
    }
    if active {
        state["message"] = json!("Sign-in is in progress in another client.");
    }
    state
}

fn iso(millis: i64) -> String {
    tern_server_wire::time::iso(millis)
}

fn uuid_v4() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[cfg(test)]
mod tests;
