//! Providers in own mode: upstream's provider registry, usage limit sources, sign-in,
//! installation, reset credits and client activity leases, which run in the provider bridge
//! (`bridge/src/providers.ts`) on the instances it hosts. Own mode keeps the provider list the
//! registry last reported, for `subscribeServerConfig`, and passes the RPCs on.
//!
//! - **Statuses.** The bridge answers `providers.current` once it starts and sends
//!   `providers.changed` with every change of the registry, as upstream's
//!   `ProviderRegistry.streamChanges` feeds the config stream.
//! - **Calls.** `rpc.call` runs upstream's handler for the method (`server.refreshProviders`,
//!   `provider.consumeResetCredit`, `provider.auth.*`, `provider.install.*`,
//!   `server.reportClientActivity`) and answers with its exit, encoded with the RPC's
//!   schemas. `rpc.subscribe` runs a stream (`provider.auth.subscribe`,
//!   `provider.install.subscribe`), whose elements come as `rpc.item` and
//!   whose end as `rpc.end`; dropping the subscription sends `rpc.unsubscribe`.
//! - **MCP server sign-in** (`provider.mcpSignIn.*`) is upstream's `McpSignIn`: own mode finds the
//!   thread's provider thread and its live session, and the bridge runs the session's sign-in.
//!
//! Without a bridge, own mode has no providers: the list is empty, refreshes and leases do
//! nothing, and the setup methods fail with an error that says the bridge is not running.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use super::threads::Answer;
use crate::bridge::{self, BridgeError};

/// Who sent a call: the session that opened the socket and the socket itself, which upstream's
/// sign-in flows and client activity leases are keyed by.
#[derive(Clone, Debug)]
pub struct Caller {
    pub auth_session_id: String,
    pub rpc_client_id: u64,
}

impl Caller {
    fn fields(&self) -> Value {
        json!({ "authSessionId": self.auth_session_id, "rpcClientId": self.rpc_client_id })
    }
}

/// What a subscription sends.
pub enum StreamEvent {
    Item(Value),
    End(Answer),
}

#[derive(Default)]
pub struct Providers {
    bridge: OnceLock<Arc<bridge::Bridge>>,
    codex: OnceLock<Weak<tern_server_codex::CodexAdapter>>,
    /// The providers the registry reported last, encoded as the wire carries them.
    list: watch::Sender<Option<Value>>,
    pending_codex_accounts: Mutex<HashMap<String, serde_json::Map<String, Value>>>,
    streams: Mutex<HashMap<String, mpsc::UnboundedSender<StreamEvent>>>,
    next_stream: AtomicU64,
    /// The running bridge reported its providers, so one that exits is started again to read
    /// them; a bridge that cannot start is not retried from here.
    reported: std::sync::atomic::AtomicBool,
}

/// A running stream in the bridge, stopped when dropped.
pub struct Subscription {
    pub events: mpsc::UnboundedReceiver<StreamEvent>,
    id: String,
    providers: Arc<Providers>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let removed = self
            .providers
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
        if removed.is_some() {
            self.providers
                .notify("rpc.unsubscribe", json!({ "streamId": self.id }));
        }
    }
}

/// The setup methods' error when no bridge runs, as upstream's `ProviderSetupError`.
fn without_bridge(method: &str, payload: Option<&Value>) -> Value {
    let instance = payload
        .and_then(|payload| payload.get("instanceId"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    json!({
        "_tag": "ProviderSetupError",
        "instanceId": instance,
        "operation": method.rsplit('.').next().unwrap_or(method),
        "detail": "tern-server runs providers in the provider bridge, which is not running.",
    })
}

fn invalid(method: &str) -> Answer {
    Answer::Defect(format!("{method} payload does not match its schema"))
}

/// How the bridge answered `rpc.call` or ended `rpc.subscribe`.
fn exit(method: &str, answer: Result<Value, BridgeError>) -> Answer {
    match answer {
        Ok(answer) => match answer.get("exit").and_then(Value::as_str) {
            Some("success") => Answer::Exit(Ok(answer.get("value").cloned().unwrap_or_default())),
            Some("failure") => Answer::Exit(Err(answer.get("error").cloned().unwrap_or_default())),
            _ => Answer::Defect(format!(
                "{method} failed in the provider bridge: {}",
                answer
                    .get("defect")
                    .and_then(Value::as_str)
                    .unwrap_or("an odd answer")
            )),
        },
        Err(BridgeError::Call(bridge::CallError::Failed(error)))
            if error.code == bridge::RpcError::INVALID_PARAMS =>
        {
            invalid(method)
        }
        Err(error) => Answer::Defect(format!("{method} failed in the provider bridge: {error}")),
    }
}

fn codex_row_mut<'a>(list: &'a mut Value, instance: &str) -> Option<&'a mut Value> {
    list.as_array_mut()?
        .iter_mut()
        .find(|provider| provider["instanceId"] == instance && provider["driver"] == "codex")
}

fn apply_codex_patch(provider: &mut Value, patch: &Value) -> bool {
    if provider["auth"]["subscriptionSharing"] == true {
        return false;
    }
    let mut changed = false;
    if let Some(limits) = patch
        .get("usageLimits")
        .filter(|limits| *limits != &provider["usageLimits"])
    {
        // A direct refresh supplies reset credits; a notification does not.
        let mut next = limits.clone();
        if next.get("resetCredits").is_none()
            && let Some(credits) = provider["usageLimits"].get("resetCredits")
        {
            next["resetCredits"] = credits.clone();
        }
        provider["usageLimits"] = next;
        changed = true;
    }
    if let Some(auth) = patch.get("auth") {
        let mut next = auth.clone();
        if provider["auth"]["status"] == next["status"]
            && provider["auth"]["type"] == next["type"]
            && provider["auth"]["email"] == next["email"]
        {
            if let Some(label) = provider["auth"].get("label") {
                next["label"] = label.clone();
            }
            for key in [
                "canLogout",
                "action",
                "profileId",
                "workspaceId",
                "endpoint",
            ] {
                if let Some(value) = provider["auth"].get(key) {
                    next[key] = value.clone();
                }
            }
        }
        if provider["auth"] != next {
            provider["auth"] = next;
            changed = true;
        }
    }
    changed
}

impl Providers {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    pub fn attach_codex(&self, adapter: &Arc<tern_server_codex::CodexAdapter>) {
        let _ = self.codex.set(Arc::downgrade(adapter));
    }

    pub fn update_codex_account(&self, instance: &str, patch: Value) {
        let mut pending = self
            .pending_codex_accounts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.list.send_if_modified(|list| {
            if let Some(provider) = list.as_mut().and_then(|list| codex_row_mut(list, instance)) {
                return apply_codex_patch(provider, &patch);
            }
            if let Value::Object(patch) = patch {
                pending
                    .entry(instance.to_owned())
                    .or_default()
                    .extend(patch);
            }
            false
        });
    }

    fn publish_list(&self, mut list: Value) {
        let mut pending = self
            .pending_codex_accounts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = self.list.borrow().clone();
        if self.codex.get().is_some()
            && let Some(previous) = previous.as_ref().and_then(Value::as_array)
        {
            for old in previous
                .iter()
                .filter(|provider| provider["driver"] == "codex")
            {
                let Some(instance) = old["instanceId"].as_str() else {
                    continue;
                };
                let Some(next) = codex_row_mut(&mut list, instance) else {
                    continue;
                };
                let auth_unchanged = [
                    "status",
                    "type",
                    "email",
                    "profileId",
                    "workspaceId",
                    "subscriptionSharing",
                ]
                .iter()
                .all(|key| old["auth"][key] == next["auth"][key]);
                let checked_at = |limits: &Value| {
                    limits["checkedAt"]
                        .as_str()?
                        .parse::<jiff::Timestamp>()
                        .ok()
                };
                if auth_unchanged
                    && next["auth"]["subscriptionSharing"] != true
                    && checked_at(&old["usageLimits"]) > checked_at(&next["usageLimits"])
                {
                    next["usageLimits"] = old["usageLimits"].clone();
                }
            }
        }
        pending.retain(|instance, patch| {
            let Some(provider) = codex_row_mut(&mut list, instance) else {
                return true;
            };
            apply_codex_patch(provider, &Value::Object(std::mem::take(patch)));
            false
        });
        self.list.send_replace(Some(list));
    }

    /// Asks `bridge` from now on, and reads its providers once it runs.
    pub fn attach(self: &Arc<Self>, bridge: Arc<bridge::Bridge>) {
        if self.bridge.set(bridge.clone()).is_err() {
            return;
        }
        self.read_current();
    }

    /// Reads the registry's providers, as a started bridge has them.
    fn read_current(self: &Arc<Self>) {
        let Some(bridge) = self.bridge.get().cloned() else {
            return;
        };
        let providers = Arc::downgrade(self);
        tokio::spawn(async move {
            match bridge.request("providers.current", json!({})).await {
                Ok(list) => {
                    if let Some(providers) = providers.upgrade() {
                        providers.reported.store(true, Ordering::SeqCst);
                        providers.publish_list(list);
                    }
                }
                Err(error) => tracing::warn!(%error, "could not read the providers"),
            }
        });
    }

    pub fn attached(&self) -> bool {
        self.bridge.get().is_some()
    }

    fn notify(&self, method: &str, params: Value) {
        let Some(bridge) = self.bridge.get().cloned() else {
            return;
        };
        let method = method.to_owned();
        tokio::spawn(async move {
            if let Some(client) = bridge.running().await {
                let _ = client.notify(&method, params);
            }
        });
    }

    /// Takes the bridge's notifications for providers; false for any other.
    pub fn route(&self, method: &str, params: &Value) -> bool {
        match method {
            "providers.changed" => {
                self.publish_list(params["providers"].clone());
            }
            "rpc.item" | "rpc.end" => {
                let Some(id) = params["streamId"].as_str() else {
                    return true;
                };
                let mut streams = self
                    .streams
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if method == "rpc.end" {
                    if let Some(sender) = streams.remove(id) {
                        let _ =
                            sender.send(StreamEvent::End(exit("the stream", Ok(params.clone()))));
                    }
                } else if let Some(sender) = streams.get(id) {
                    let _ = sender.send(StreamEvent::Item(params["item"].clone()));
                }
            }
            _ => return false,
        }
        true
    }

    /// The bridge exited: its streams end, and the providers are read again from the next one,
    /// which starts after the bridge's restart delay, as upstream's registry is always there.
    pub fn exited(self: &Arc<Self>) {
        if let Some(codex) = self.codex.get().and_then(Weak::upgrade) {
            tokio::spawn(async move { codex.stop_managed().await });
        }
        let providers = Arc::downgrade(self);
        let again = self.reported.swap(false, Ordering::SeqCst);
        tokio::spawn(async move {
            if !again {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            if let Some(providers) = providers.upgrade() {
                providers.read_current();
            }
        });
        let streams: Vec<_> = self
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .collect();
        for (_, sender) in streams {
            let _ = sender.send(StreamEvent::End(Answer::Defect(
                "the provider bridge exited".into(),
            )));
        }
    }

    /// The providers as the config snapshot carries them.
    pub fn current(&self) -> Value {
        self.list.borrow().clone().unwrap_or_else(|| json!([]))
    }

    /// Each change of the providers, from now on.
    pub fn changes(&self) -> watch::Receiver<Option<Value>> {
        self.list.subscribe()
    }

    /// Runs upstream's handler for a unary provider method.
    pub async fn call(&self, method: &str, payload: Option<Value>, caller: &Caller) -> Answer {
        let Some(bridge) = self.bridge.get() else {
            return match method {
                "server.refreshProviders" => Answer::Exit(Ok(json!({ "providers": [] }))),
                "server.reportClientActivity" => Answer::Exit(Ok(Value::Null)),
                _ => Answer::Exit(Err(without_bridge(method, payload.as_ref()))),
            };
        };
        if method == "server.refreshProviders"
            && let Some(input) = payload.as_ref()
            && let Some(instance) = input["instanceId"].as_str()
            && let Some(codex) = self.codex.get().and_then(Weak::upgrade)
            && input["limitsOnly"] == true
            && codex.refresh_active(instance, true).await
        {
            return Answer::Exit(Ok(json!({"providers": []})));
        }
        let refresh_status = (method == "server.refreshProviders")
            .then_some(payload.as_ref())
            .flatten()
            .filter(|input| input["modelCatalogOnly"] != true && input["limitsOnly"] != true)
            .and_then(|input| input["instanceId"].as_str())
            .map(str::to_owned);
        let mut params = caller.fields();
        params["method"] = json!(method);
        params["payload"] = payload.unwrap_or(Value::Null);
        let answer = exit(method, bridge.request("rpc.call", params).await);
        if matches!(answer, Answer::Exit(Ok(_)))
            && let Some(instance) = refresh_status
            && let Some(codex) = self.codex.get().and_then(Weak::upgrade)
        {
            codex.refresh_active(&instance, false).await;
        }
        answer
    }

    /// Starts upstream's stream for a provider method.
    pub async fn subscribe(
        self: &Arc<Self>,
        method: &str,
        payload: Option<Value>,
        caller: &Caller,
    ) -> Result<Subscription, Answer> {
        let Some(bridge) = self.bridge.get() else {
            return Err(Answer::Exit(Err(without_bridge(method, payload.as_ref()))));
        };
        let id = self.next_stream.fetch_add(1, Ordering::Relaxed).to_string();
        let (sender, events) = mpsc::unbounded_channel();
        // Registered first: the bridge may send an element before it answers.
        self.streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), sender);
        let subscription = Subscription {
            events,
            id: id.clone(),
            providers: self.clone(),
        };
        let mut params = caller.fields();
        params["method"] = json!(method);
        params["payload"] = payload.unwrap_or(Value::Null);
        params["streamId"] = json!(id);
        match bridge.request("rpc.subscribe", params).await {
            Ok(_) => Ok(subscription),
            Err(error) => Err(exit(method, Err(error))),
        }
    }

    /// A socket closed: its client activity leases go.
    pub fn client_gone(&self, caller: &Caller) {
        self.notify("rpc.clientGone", caller.fields());
    }
}

/// `provider.mcpSignIn.start` and `.complete`, as upstream's `McpSignIn` answers them: the
/// thread's provider thread and its live session are found in own mode, and the session's
/// adapter runs its sign-in. Failures other than the sign-in's own say only which server, as upstream
/// keeps URLs and tokens out of them.
pub async fn mcp_sign_in(
    turns: &super::turns::Turns,
    payload: Option<Value>,
    start: bool,
) -> Answer {
    let method = if start {
        "provider.mcpSignIn.start"
    } else {
        "provider.mcpSignIn.complete"
    };
    let text = |key: &str| {
        payload
            .as_ref()
            .and_then(|payload| payload.get(key))
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned)
    };
    let (Some(thread_id), Some(provider_thread_id), Some(server)) =
        (text("threadId"), text("providerThreadId"), text("server"))
    else {
        return invalid(method);
    };
    let callback_url = text("callbackUrl");
    if !start && callback_url.is_none() {
        return invalid(method);
    }
    let fail = |detail: String| {
        Answer::Exit(Err(json!({
            "_tag": "ProviderMcpSignInError",
            "server": server,
            "detail": detail,
        })))
    };
    let stopped =
        || fail("The agent session has ended. Send a message, then sign in again.".into());
    let generic = || {
        fail(if start {
            format!("Couldn't start the sign-in to {server}.")
        } else {
            format!("Couldn't finish the sign-in to {server}.")
        })
    };
    let (provider_thread, session) = match turns
        .mcp_sign_in_target(&thread_id, &provider_thread_id)
        .await
    {
        Ok(Ok(found)) => found,
        Ok(Err(false)) => return stopped(),
        Ok(Err(true)) => return fail("This agent can't sign MCP servers in from tern.".into()),
        Err(error) => {
            tracing::warn!(thread_id, server, error, "mcp-sign-in.failed");
            return generic();
        }
    };
    let mut params = json!({
        "operation": if start { "start" } else { "complete" },
        "providerThread": provider_thread,
        "server": server,
    });
    if let Some(url) = callback_url {
        params["callbackUrl"] = json!(url);
    }
    let now = || super::iso(jiff::Timestamp::now().as_millisecond());
    match session
        .run(tern_server_provider::Operation::McpSignIn, params)
        .await
    {
        Ok(answer) if start => {
            let url = answer
                .get("authorizationUrl")
                .cloned()
                .unwrap_or(Value::Null);
            let signed_in = if url.is_null() {
                json!(now())
            } else {
                Value::Null
            };
            Answer::Exit(Ok(
                json!({ "authorizationUrl": url, "signedInAt": signed_in }),
            ))
        }
        Ok(_) => Answer::Exit(Ok(json!({ "signedInAt": now() }))),
        Err(error @ tern_server_provider::AdapterError::Failed(_)) => match error.tag() {
            Some(tern_server_provider::error::MCP_SIGN_IN) => {
                Answer::Exit(Err(error.data().cloned().unwrap_or_default()))
            }
            Some(tern_server_provider::error::SESSION_STOPPED) => stopped(),
            tag => {
                tracing::warn!(
                    thread_id,
                    server,
                    cause = tag.unwrap_or("unknown"),
                    "mcp-sign-in.failed"
                );
                generic()
            }
        },
        Err(_) => stopped(),
    }
}

#[cfg(test)]
mod tests;
