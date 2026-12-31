//! Signing in to a provider instance (`ProviderAuthService.ts`): the `provider.auth.*` calls,
//! routed to the instance's [`AuthFlow`].
//!
//! Only one sign-in, sign-out or removal runs across the registry at a time, and none starts
//! while another instance sharing the same sign-in changes it. A change stops the sessions that
//! ran on the old sign-in first, the instance's own and those of instances sharing it.

pub mod flow;
mod google;

use std::collections::HashSet;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use futures_util::stream::{self, BoxStream, StreamExt};
use serde_json::{Value, json};

use crate::registry::Registry;
pub use flow::{AuthFlow, Authenticator, Binding, FlowContext};

/// `ProviderSetupError`: a sign-in or installation step that failed, in words for the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupError {
    pub instance_id: String,
    pub operation: String,
    pub detail: String,
}

impl SetupError {
    pub fn new(instance_id: &str, operation: &str, detail: &str) -> Self {
        Self {
            instance_id: instance_id.to_owned(),
            operation: operation.to_owned(),
            detail: detail.to_owned(),
        }
    }

    /// The error as the wire carries it.
    pub fn to_value(&self) -> Value {
        json!({
            "_tag": "ProviderSetupError",
            "instanceId": self.instance_id,
            "operation": self.operation,
            "detail": self.detail,
        })
    }
}

impl std::fmt::Display for SetupError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for SetupError {}

/// Why the sessions on a sign-in could not all stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionsError {
    /// The threads with live sessions could not be read.
    Read,
    /// A session did not stop.
    Stop,
}

/// The sessions the server runs on each provider instance, which tern-server keeps.
pub trait Sessions: Send + Sync + 'static {
    /// Stops every live session that runs on one of `instance_ids`, saying the sign-in changed.
    fn release(&self, instance_ids: Vec<String>) -> BoxFuture<'static, Result<(), SessionsError>>;
}

pub struct AuthService {
    registry: Arc<Registry>,
    sessions: Arc<dyn Sessions>,
    /// One credential change at a time across the registry.
    changes: tokio::sync::Mutex<()>,
}

impl AuthService {
    pub fn new(registry: Arc<Registry>, sessions: Arc<dyn Sessions>) -> Arc<Self> {
        Arc::new(Self {
            registry,
            sessions,
            changes: tokio::sync::Mutex::new(()),
        })
    }

    /// The flow of `instance_id`, or why there is none.
    fn flow(&self, instance_id: &str, operation: &str) -> Result<Arc<AuthFlow>, SetupError> {
        match self.registry.instance(instance_id) {
            Some(instance) => instance.auth().ok_or_else(|| {
                SetupError::new(
                    instance_id,
                    operation,
                    "This provider does not support sign-in in tern.",
                )
            }),
            None => Err(SetupError::new(
                instance_id,
                operation,
                "This provider instance is no longer available.",
            )),
        }
    }

    /// The flows of the other instances with `binding`.
    fn sharing(&self, instance_id: &str, binding: &Binding) -> Vec<Arc<AuthFlow>> {
        self.registry
            .live()
            .into_iter()
            .filter(|(id, _, _)| id != instance_id)
            .filter_map(|(_, _, instance)| instance.auth())
            .filter(|flow| flow.binding() == binding)
            .collect()
    }

    /// `checkSharedBinding`: refuses while another instance sharing the sign-in changes it.
    fn check_shared(&self, flow: &AuthFlow, operation: &str) -> Result<(), SetupError> {
        if self
            .sharing(flow.instance_id(), flow.binding())
            .iter()
            .any(|other| other.is_changing())
        {
            return Err(SetupError::new(
                flow.instance_id(),
                operation,
                "Another provider instance is changing this shared sign-in. Finish or cancel it first.",
            ));
        }
        Ok(())
    }

    /// `stopSessions`: the sessions on the sign-in of `flow` stop, and what the instances
    /// sharing it admitted stops too.
    fn stop_sessions(&self, flow: &AuthFlow) -> BoxFuture<'static, Result<(), SetupError>> {
        let instance_id = flow.instance_id().to_owned();
        let sharing = self.sharing(&instance_id, flow.binding());
        let mut affected: HashSet<String> = HashSet::from([instance_id.clone()]);
        affected.extend(sharing.iter().map(|other| other.instance_id().to_owned()));
        let released = self.sessions.release(affected.into_iter().collect());
        Box::pin(async move {
            released.await.map_err(|error| {
                let detail = match error {
                    SessionsError::Read => {
                        "Could not read the provider's active sessions. Try again."
                    }
                    SessionsError::Stop => {
                        "Could not stop all sessions for this provider. Try again."
                    }
                };
                SetupError::new(&instance_id, "stopSessions", detail)
            })?;
            for other in sharing {
                other.invalidate().await;
            }
            Ok(())
        })
    }

    /// `provider.auth.start`: `{instanceId, methodId?}` for the client `owner`.
    pub async fn start(&self, input: &Value, owner: &str) -> Result<Value, SetupError> {
        let instance_id = input["instanceId"].as_str().unwrap_or_default();
        let _changing = self.changes.lock().await;
        let flow = self.flow(instance_id, "start")?;
        self.check_shared(&flow, "start")?;
        let method = input["methodId"].as_str().map(str::to_owned);
        flow.start(owner, self.stop_sessions(&flow), method).await
    }

    /// `provider.auth.respond`: `{instanceId, flowId, interactionId, response}`.
    pub async fn respond(&self, input: &Value, owner: &str) -> Result<Value, SetupError> {
        let instance_id = input["instanceId"].as_str().unwrap_or_default();
        self.flow(instance_id, "respond")?
            .respond(owner, input)
            .await
    }

    /// `provider.auth.complete`: `{instanceId, flowId, callbackUrl}`, the redirect the person
    /// pasted.
    pub async fn complete(&self, input: &Value, owner: &str) -> Result<Value, SetupError> {
        let instance_id = input["instanceId"].as_str().unwrap_or_default();
        self.flow(instance_id, "complete")?
            .complete(owner, input)
            .await
    }

    /// `provider.auth.cancel`: `{instanceId, flowId}`.
    pub async fn cancel(&self, input: &Value, owner: &str) -> Result<Value, SetupError> {
        let instance_id = input["instanceId"].as_str().unwrap_or_default();
        let flow_id = input["flowId"].as_str().unwrap_or_default();
        self.flow(instance_id, "cancel")?
            .cancel(owner, flow_id)
            .await
    }

    /// `provider.auth.removeMethod`: `{instanceId, methodId}`.
    pub async fn remove_method(&self, input: &Value) -> Result<Value, SetupError> {
        let instance_id = input["instanceId"].as_str().unwrap_or_default();
        let _changing = self.changes.lock().await;
        let flow = self.flow(instance_id, "removeMethod")?;
        self.check_shared(&flow, "removeMethod")?;
        let method = input["methodId"].as_str().unwrap_or_default().to_owned();
        match flow.remove_method(method) {
            Some(removed) => removed.await,
            None => Err(SetupError::new(
                instance_id,
                "removeMethod",
                "This provider does not support removing saved sign-in methods.",
            )),
        }
    }

    /// Manual selection keeps the old launch's running turns. Resolve the
    /// instance once and let its own admission guard cover the network check.
    pub async fn select_account(&self, input: &Value, owner: &str) -> Result<Value, SetupError> {
        let id = input["instanceId"].as_str().unwrap_or_default();
        let method = input["methodId"].as_str().unwrap_or_default();
        let changed =
            || SetupError::new(id, "selectAccount", "This account is no longer available.");
        let instance = self.registry.instance(id).ok_or_else(changed)?;
        let flow = instance.auth().ok_or_else(changed)?;
        self.check_shared(&flow, "selectAccount")?;
        let codex = crate::drivers::codex::codex_instance(&instance).ok_or_else(changed)?;
        codex
            .select_method(method)
            .await
            .map_err(|e| SetupError::new(id, "selectAccount", &e.detail))?;
        if !self
            .registry
            .instance(id)
            .is_some_and(|live| Arc::ptr_eq(&live, &instance))
        {
            return Err(changed());
        }
        flow.subscribe(owner).next().await.ok_or_else(changed)
    }

    /// `provider.auth.logout`: `{instanceId}`.
    pub async fn logout(&self, input: &Value) -> Result<Value, SetupError> {
        let instance_id = input["instanceId"].as_str().unwrap_or_default();
        let _changing = self.changes.lock().await;
        let flow = self.flow(instance_id, "logout")?;
        self.check_shared(&flow, "logout")?;
        flow.logout(self.stop_sessions(&flow)).await
    }

    /// `tryHandlePromptCommand`: whether `text`, sent in a thread on `instance_id`, was the
    /// provider's sign-out command, which then ran. Only a person may sign out from chat.
    pub async fn try_handle_prompt_command(
        &self,
        instance_id: &str,
        text: &str,
        has_attachments: bool,
        sent_by_person: bool,
    ) -> Result<bool, SetupError> {
        let is_logout = |flow: &AuthFlow| flow.is_logout_prompt(text, has_attachments);
        if !self
            .flow(instance_id, "logout")
            .is_ok_and(|flow| is_logout(&flow))
        {
            return Ok(false);
        }
        if !sent_by_person {
            return Err(SetupError::new(
                instance_id,
                "logout",
                "Only a person can sign out of a provider from chat. Sign out in Settings.",
            ));
        }
        let _changing = self.changes.lock().await;
        let flow = self.flow(instance_id, "logout")?;
        if !is_logout(&flow) {
            return Ok(false);
        }
        self.check_shared(&flow, "logout")?;
        flow.logout(self.stop_sessions(&flow)).await?;
        Ok(true)
    }

    /// `provider.auth.subscribe`: `{instanceId}` as `owner` sees it, following the instance
    /// when the registry rebuilds it. Fails at once when the instance has no sign-in.
    pub fn subscribe(
        self: &Arc<Self>,
        input: &Value,
        owner: &str,
    ) -> Result<BoxStream<'static, Result<Value, SetupError>>, SetupError> {
        let instance_id = input["instanceId"].as_str().unwrap_or_default().to_owned();
        // Subscribed before the flow is read, so no rebuild falls between.
        let changes = self.registry.instance_changes();
        let initial = self.flow(&instance_id, "subscribe")?;
        let owner = owner.to_owned();
        let service = Arc::downgrade(self);
        // Each flow the instance has in turn, the same one only once.
        let flows = stream::once(async move { Ok(initial) })
            .chain(stream::unfold(
                (changes, instance_id),
                move |(mut changes, instance_id)| {
                    let service = service.clone();
                    async move {
                        changes.changed().await.ok()?;
                        let flow = service.upgrade()?.flow(&instance_id, "subscribe");
                        Some((flow, (changes, instance_id)))
                    }
                },
            ))
            .scan(None::<Arc<AuthFlow>>, |shown, flow| {
                let next = match flow {
                    Ok(flow)
                        if shown
                            .as_ref()
                            .is_some_and(|shown| Arc::ptr_eq(shown, &flow)) =>
                    {
                        Some(None)
                    }
                    Ok(flow) => {
                        *shown = Some(flow.clone());
                        Some(Some(Ok(flow)))
                    }
                    Err(error) => Some(Some(Err(error))),
                };
                futures_util::future::ready(next)
            })
            .filter_map(futures_util::future::ready);
        Ok(switch_map(flows.boxed(), move |flow| {
            flow.subscribe(&owner)
        }))
    }
}

/// Each item of `outer` followed by the states its inner stream gives, until the next item; an
/// error ends the stream after it is given.
fn switch_map(
    outer: BoxStream<'static, Result<Arc<AuthFlow>, SetupError>>,
    inner: impl Fn(Arc<AuthFlow>) -> BoxStream<'static, Value> + Send + Sync + 'static,
) -> BoxStream<'static, Result<Value, SetupError>> {
    enum Step {
        Outer(Option<Result<Arc<AuthFlow>, SetupError>>),
        Inner(Option<Value>),
    }
    let inner = Arc::new(inner);
    stream::unfold(
        (Some(outer), None::<BoxStream<'static, Value>>),
        move |(outer, mut current)| {
            let inner = inner.clone();
            let mut outer = outer;
            async move {
                loop {
                    let step = match (outer.as_mut(), current.as_mut()) {
                        (None, None) => return None,
                        (Some(outer), Some(current)) => tokio::select! {
                            biased;
                            next = outer.next() => Step::Outer(next),
                            next = current.next() => Step::Inner(next),
                        },
                        (Some(outer), None) => Step::Outer(outer.next().await),
                        (None, Some(current)) => Step::Inner(current.next().await),
                    };
                    match step {
                        Step::Outer(Some(Ok(flow))) => current = Some(inner(flow)),
                        Step::Outer(Some(Err(error))) => {
                            return Some((Err(error), (None, None)));
                        }
                        Step::Outer(None) => outer = None,
                        Step::Inner(Some(state)) => return Some((Ok(state), (outer, current))),
                        Step::Inner(None) => current = None,
                    }
                }
            }
        },
    )
    .boxed()
}

#[cfg(test)]
mod tests;
