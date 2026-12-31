//! Providers in own mode: the provider registry `tern-server-providers` runs (step 18o), and the
//! RPCs upstream's `ws.ts` answers on it.
//!
//! - **Statuses.** The registry's list, for `subscribeServerConfig`, with each change.
//! - **Claude's other accounts.** `server.checkClaudeAccount`, tern's own, reads the limits of an
//!   account not in use, with Claude Code in its folder.
//! - **Calls.** `server.refreshProviders`, `server.reportClientActivity`,
//!   `provider.consumeResetCredit`, `provider.auth.*` and `provider.install.*`, answered as
//!   `ws.ts` answers them, failures encoded as upstream's `ProviderSetupError`.
//! - **Streams.** `provider.auth.subscribe` and `provider.install.subscribe`, as
//!   [`Subscription`]s that stop when dropped.
//! - **MCP server sign-in** (`provider.mcpSignIn.*`) is upstream's `McpSignIn`: own mode finds the
//!   thread's provider thread and its live session, whose adapter runs the sign-in.
//! - **Global skills.** `provider.skills.*`, tern's own, read and change an agent's own global
//!   skills (`global_skills`).
//!
//! The registry starts with own mode ([`Providers::start`], `start`); until then the list is
//! empty and the setup methods say so.

mod global_skills;
mod google;
pub(super) use google::google_removal;
mod hooks;
pub(super) mod shadow;
pub(crate) mod skills;
mod start;

use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use serde_json::{Value, json};
use tern_protocol::global_skills::{
    CREATE_GLOBAL_SKILL, DELETE_GLOBAL_SKILL, LIST_GLOBAL_SKILLS, READ_GLOBAL_SKILL,
    UPDATE_GLOBAL_SKILL,
};
use tern_server_providers::Registry;
use tern_server_providers::auth::SetupError;
use tern_server_providers::drivers::claude::{ClaudeInstance, claude_instance};
use tern_server_providers::drivers::codex::codex_instance;
use tern_server_providers::manifest::Refresh;
use tokio::sync::{mpsc, watch};

use super::{spawn_boxed, threads::Answer};

pub(crate) use start::{Started, claude_sdk_without_node};

/// Who sent a call: the session that opened the socket and the socket itself, which upstream's
/// sign-in flows and client activity leases are keyed by.
#[derive(Clone, Debug)]
pub struct Caller {
    pub auth_session_id: String,
    pub rpc_client_id: u64,
}

/// What a subscription sends.
pub enum StreamEvent {
    Item(Value),
    End(Answer),
}

pub struct Providers {
    started: OnceLock<Started>,
    shadow_check: Arc<tokio::sync::Mutex<()>>,
    /// Held while a call reads or changes a provider's global skills.
    global_skills: Arc<tokio::sync::Mutex<()>>,
    /// The registry's list, as the config stream sends it.
    list: watch::Sender<Value>,
    /// The Codex adapter, whose live app-servers answer for their instances' usage.
    codex: OnceLock<Weak<tern_server_codex::CodexAdapter>>,
    /// The manifest's `updatedAt` the last check of every instance ran with
    /// (`probedManifestUpdatedAt`).
    probed_manifest: Mutex<Option<Value>>,
}

impl Default for Providers {
    fn default() -> Self {
        Self {
            started: OnceLock::new(),
            shadow_check: Default::default(),
            global_skills: Default::default(),
            list: watch::Sender::new(json!([])),
            codex: OnceLock::new(),
            probed_manifest: Mutex::new(None),
        }
    }
}

/// A running stream, stopped when dropped.
pub struct Subscription {
    pub events: mpsc::UnboundedReceiver<StreamEvent>,
    task: tokio::task::AbortHandle,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn invalid(method: &str) -> Answer {
    Answer::Defect(format!("{method} payload does not match its schema"))
}

fn setup_failure(error: SetupError) -> Answer {
    Answer::Exit(Err(error.to_value()))
}

/// `ProviderInstanceId`: trimmed, a letter then letters, digits, `_` or `-`, at most 64.
fn instance_id(value: &Value) -> Option<String> {
    let id = value.as_str()?.trim();
    let mut chars = id.chars();
    let valid = chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && id.len() <= 64;
    valid.then(|| id.to_owned())
}

/// A required trimmed, non-empty string.
fn text_field(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The payload as the method's schema decodes it: an object whose `instanceId` (when the method
/// takes one) and other required strings read, trimmed as upstream trims them.
fn decode(method: &str, payload: Option<Value>) -> Option<Value> {
    let mut input = match payload {
        Some(Value::Object(object)) => object,
        _ => return None,
    };
    let required: &[&str] = match method {
        "provider.auth.respond" => &["flowId", "interactionId"],
        "provider.auth.complete" => &["flowId", "callbackUrl"],
        "provider.auth.cancel" => &["flowId"],
        "provider.auth.removeMethod" | "provider.auth.selectAccount" => &["methodId"],
        "provider.install.cancel" => &["operationId"],
        _ => &[],
    };
    for key in required {
        let text = text_field(input.get(*key)?)?;
        input.insert((*key).into(), json!(text));
    }
    if method == "provider.auth.respond" && !input.get("response").is_some_and(auth_response) {
        return None;
    }
    // `callbackUrl: TrimmedNonEmptyString.check(Schema.isMaxLength(16_384))`.
    if method == "provider.auth.complete"
        && input["callbackUrl"]
            .as_str()
            .is_some_and(|url| url.encode_utf16().count() > 16_384)
    {
        return None;
    }
    let takes_instance = method.starts_with("provider.auth.")
        || method.starts_with("provider.install.")
        || method.starts_with("provider.skills.")
        || method == "server.checkClaudeAccount"
        || (method == "provider.consumeResetCredit" && !input.contains_key("sourceId"));
    if method == "server.checkClaudeAccount"
        && input
            .get("homePath")
            .is_some_and(|path| !path.is_string() && !path.is_null())
    {
        return None;
    }
    match input.get("instanceId") {
        Some(Value::Null) if method == "server.refreshProviders" => {
            input.shift_remove("instanceId");
        }
        Some(id) => {
            let id = instance_id(id)?;
            input.insert("instanceId".into(), json!(id));
        }
        None if takes_instance => return None,
        None => {}
    }
    if method == "server.refreshProviders"
        && [
            "fresh",
            "refreshModels",
            "modelCatalogOnly",
            "limitsOnly",
            "reloadSecrets",
            "workspaceSnapshotsOnDemand",
            "omitProviders",
            "usageLimitsCommand",
            "providerCatalogsOnDemand",
            "machineCatalog",
        ]
        .iter()
        // A null reads as a flag left out, as upstream's wire decodes an absent optional.
        .any(|key| {
            input
                .get(*key)
                .is_some_and(|flag| !flag.is_boolean() && !flag.is_null())
        })
    {
        return None;
    }
    Some(Value::Object(input))
}

/// `ProviderAuthResponse`: the person's answer in a browser, what they typed in a terminal, or
/// the credentials they entered.
fn auth_response(response: &Value) -> bool {
    let utf16_at_most = |value: &Value, limit: usize| {
        value
            .as_str()
            .is_some_and(|text| text.encode_utf16().count() <= limit)
    };
    let between = |value: &Value, max: u64| value.as_u64().is_some_and(|n| (1..=max).contains(&n));
    match response["type"].as_str() {
        Some("browser") => matches!(response["action"].as_str(), Some("accept" | "decline")),
        Some("terminal") => {
            utf16_at_most(&response["data"], 4_096)
                && response.get("binary").is_none_or(Value::is_boolean)
                && response
                    .get("size")
                    .is_none_or(|size| between(&size["cols"], 500) && between(&size["rows"], 200))
        }
        Some("credentials") => response["values"].as_object().is_some_and(|values| {
            values.len() <= 16 && values.values().all(|value| utf16_at_most(value, 16_384))
        }),
        _ => false,
    }
}

impl Providers {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// The registry, once it started.
    pub fn registry(&self) -> Option<&Arc<Registry>> {
        self.started.get().map(|started| &started.registry)
    }

    /// The config folders of the Claude accounts agents may run with, in use or not.
    pub(crate) fn claude_homes(&self) -> Vec<std::path::PathBuf> {
        let live = self.registry().map(|registry| registry.live());
        live.into_iter()
            .flatten()
            .filter_map(|(_, _, instance)| Some(claude_instance(&instance)?.account_homes()))
            .flatten()
            .collect()
    }

    pub(crate) fn started(&self) -> Option<&Started> {
        self.started.get()
    }

    /// The Codex adapter, whose live app-servers answer for their instances' usage.
    pub fn attach_codex(&self, adapter: &Arc<tern_server_codex::CodexAdapter>) {
        let _ = self.codex.set(Arc::downgrade(adapter));
    }

    fn codex(&self) -> Option<Arc<tern_server_codex::CodexAdapter>> {
        self.codex.get().and_then(Weak::upgrade)
    }

    /// The providers as the config snapshot carries them.
    pub fn current(&self) -> Value {
        self.list.borrow().clone()
    }

    /// Each change of the providers, from now on.
    pub fn changes(&self) -> watch::Receiver<Value> {
        self.list.subscribe()
    }

    /// Runs upstream's handler for a unary provider method.
    pub async fn call(&self, method: &str, payload: Option<Value>, caller: &Caller) -> Answer {
        let Some(input) = decode(method, payload) else {
            return invalid(method);
        };
        let Some(started) = self.started() else {
            return match method {
                "server.refreshProviders" => Answer::Exit(Ok(json!({ "providers": [] }))),
                "server.reportClientActivity" => Answer::Exit(Ok(Value::Null)),
                _ => setup_failure(SetupError::new(
                    input["instanceId"].as_str().unwrap_or("unknown"),
                    method.rsplit('.').next().unwrap_or(method),
                    "tern-server has not started its providers yet. Try again.",
                )),
            };
        };
        // Upstream answers once its instances are built; a call that comes while the server
        // starts waits for them too.
        if method != "server.reportClientActivity" {
            started.registry.ready().await;
        }
        let owner = caller.auth_session_id.as_str();
        let answered = |result: Result<Value, SetupError>| match result {
            Ok(value) => Answer::Exit(Ok(value)),
            Err(error) => setup_failure(error),
        };
        match method {
            "server.refreshProviders" => answered(self.refresh(started, &input).await),
            "server.reportClientActivity" => {
                let background = &started.registry.host().background;
                match background.report(&caller.auth_session_id, caller.rpc_client_id, &input) {
                    Ok(()) => Answer::Exit(Ok(Value::Null)),
                    Err(_) => invalid(method),
                }
            }
            "server.checkClaudeAccount" => self.check_claude_account(started, &input).await,
            "provider.consumeResetCredit" => self.consume_reset_credit(started, &input).await,
            "provider.auth.start" => answered(started.auth.start(&input, owner).await),
            "provider.auth.respond" => answered(started.auth.respond(&input, owner).await),
            "provider.auth.complete" => answered(started.auth.complete(&input, owner).await),
            "provider.auth.cancel" => answered(started.auth.cancel(&input, owner).await),
            "provider.auth.removeMethod" => answered(started.auth.remove_method(&input).await),
            "provider.auth.selectAccount" => {
                answered(started.auth.select_account(&input, owner).await)
            }
            "provider.auth.logout" => answered(started.auth.logout(&input).await),
            "provider.install.start" => answered(started.installation.start(&input).await),
            "provider.install.cancel" => answered(started.installation.cancel(&input).await),
            "provider.install.remove" => answered(started.installation.remove(&input).await),
            LIST_GLOBAL_SKILLS | READ_GLOBAL_SKILL | CREATE_GLOBAL_SKILL | UPDATE_GLOBAL_SKILL
            | DELETE_GLOBAL_SKILL => {
                global_skills::call(self, &started.registry, method, &input).await
            }
            _ => Answer::Defect(format!("{method} is not a provider method")),
        }
    }

    /// `server.refreshProviders` as `ws.ts` answers it, with tern's own steps: a Codex instance's
    /// live app-server answers a usage refresh of it, and its account and usage win after a
    /// status refresh.
    async fn refresh(&self, started: &Started, input: &Value) -> Result<Value, SetupError> {
        let registry = &started.registry;
        let instance = input["instanceId"].as_str().map(str::to_owned);
        let flag = |key: &str| input[key] == true;
        if flag("modelCatalogOnly") {
            self.refresh_model_catalog(registry).await;
            return Ok(json!({ "providers": [] }));
        }
        if flag("limitsOnly") {
            if let Some(id) = &instance
                && let Some(codex) = self.codex()
                && codex.refresh_active(id, true).await
            {
                return Ok(json!({ "providers": [] }));
            }
            registry.refresh_usage(instance.as_deref(), None).await;
            return Ok(json!({ "providers": [] }));
        }
        if flag("workspaceSnapshotsOnDemand") {
            return Err(SetupError::new(
                instance.as_deref().unwrap_or("unknown"),
                "refresh",
                "tern-server does not answer with on-demand workspace snapshots.",
            ));
        }
        let cwd = input["cwd"]
            .as_str()
            .map(str::trim)
            .filter(|cwd| !cwd.is_empty());
        if let (Some(id), Some(_)) = (&instance, cwd) {
            // tern's client never asks for a folder's providers, and the registry keeps none.
            return Err(SetupError::new(
                id,
                "refresh",
                "tern-server does not read providers for a folder.",
            ));
        }
        if flag("refreshModels") {
            registry.host().manifest.refresh(Refresh::Force).await;
            for (id, _, live) in registry.live() {
                if instance.as_ref().is_none_or(|wanted| *wanted == id) {
                    live.invalidate_caches().await;
                }
            }
        }
        if flag("reloadSecrets") {
            // tern reads no secret provider: an instance waiting on one is only built again.
            let parked = instance.iter().cloned().collect::<Vec<_>>();
            registry.rebuild(&parked).await;
        }
        let mut providers = match &instance {
            Some(id) => registry.refresh_instance(id).await,
            None => {
                self.note_probed_manifest(registry);
                registry.refresh_all().await
            }
        };
        if let Some(id) = &instance
            && let Some(codex) = self.codex()
        {
            codex.refresh_active(id, false).await;
            providers = registry.current();
        }
        if flag("refreshModels") {
            for (id, _, live) in registry.live() {
                if instance.as_ref().is_some_and(|wanted| *wanted != id) {
                    continue;
                }
                let listed = providers.as_array().into_iter().flatten().any(|row| {
                    row["instanceId"] == id.as_str()
                        && row["enabled"] == true
                        && row["installed"] == true
                });
                let Some(refresh) = live.refresh_models().filter(|_| listed) else {
                    continue;
                };
                refresh
                    .await
                    .map_err(|detail| SetupError::new(&id, "refresh-models", &detail))?;
                providers = registry.refresh_instance(&id).await;
            }
        }
        if flag("omitProviders") {
            return Ok(json!({ "providers": [] }));
        }
        Ok(json!({ "providers": providers }))
    }

    /// Remembers the manifest every instance is about to be checked with.
    fn note_probed_manifest(&self, registry: &Registry) {
        let updated_at = registry.host().manifest.current()["updatedAt"].clone();
        *self
            .probed_manifest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(updated_at);
    }

    /// `refreshModelCatalog`: the manifest fetched unless it is fresh, and every instance checked
    /// again while the manifest is newer than the one they were checked with, twice at most.
    async fn refresh_model_catalog(&self, registry: &Arc<Registry>) {
        let updated_at =
            registry.host().manifest.refresh(Refresh::OnDemand).await["updatedAt"].clone();
        for _ in 0..2 {
            let probed = self
                .probed_manifest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if probed.as_ref() == Some(&updated_at) {
                return;
            }
            self.note_probed_manifest(registry);
            registry.refresh_all().await;
        }
    }

    /// `server.checkClaudeAccount`: the limits of the account signed in to `homePath`, or to the
    /// instance's own home without one, `{limits, email?}`, or why they were not read,
    /// `{failure}`.
    async fn check_claude_account(&self, started: &Started, input: &Value) -> Answer {
        let id = input["instanceId"].as_str().unwrap_or_default();
        let failure = |detail: &str| setup_failure(SetupError::new(id, "check-account", detail));
        let Some(instance) = started.registry.instance(id) else {
            return failure("Provider instance not found.");
        };
        let Some(claude) = claude_instance(&instance) else {
            return failure("This provider is not Claude.");
        };
        match claude.check_account(input["homePath"].as_str()).await {
            Ok(reading) => Answer::Exit(Ok(reading.to_value())),
            Err(detail) => failure(&detail),
        }
    }

    /// `provider.consumeResetCredit`, as `ws.ts` answers it.
    async fn consume_reset_credit(&self, started: &Started, input: &Value) -> Answer {
        if input.get("sourceId").is_some() {
            // tern configures no usage limit sources.
            return Answer::Exit(Err(json!({
                "_tag": "UsageLimitSourceError",
                "detail": "The usage limit source is missing or disabled.",
            })));
        }
        let id = input["instanceId"].as_str().unwrap_or_default();
        let failure =
            |detail: &str| setup_failure(SetupError::new(id, "consume-reset-credit", detail));
        let Some(instance) = started.registry.instance(id) else {
            return failure("Provider instance not found.");
        };
        if instance.snapshot().get()["enabled"] != true {
            return failure("This provider is disabled.");
        }
        if let Some(codex) = codex_instance(&instance) {
            return match codex.consume_reset_credit().await {
                Ok(outcome) => Answer::Exit(Ok(outcome)),
                Err(detail) => failure(&detail),
            };
        }
        // Claude's credits are never read on macOS, the reference platform, so it has none to
        // redeem (`claudeResetCredits.ts`); the Linux reading is not ported yet.
        if instance.as_any().is::<ClaudeInstance>() {
            return Answer::Exit(Ok(json!({ "outcome": "noCredit" })));
        }
        failure("This provider does not bank reset credits.")
    }

    /// Starts upstream's stream for a provider method.
    pub async fn subscribe(
        self: &Arc<Self>,
        method: &str,
        payload: Option<Value>,
        caller: &Caller,
    ) -> Result<Subscription, Answer> {
        let Some(input) = decode(method, payload) else {
            return Err(invalid(method));
        };
        let Some(started) = self.started() else {
            return Err(setup_failure(SetupError::new(
                input["instanceId"].as_str().unwrap_or("unknown"),
                "subscribe",
                "tern-server has not started its providers yet. Try again.",
            )));
        };
        started.registry.ready().await;
        let stream: BoxStream<'static, Result<Value, SetupError>> = match method {
            "provider.auth.subscribe" => started
                .auth
                .subscribe(&input, &caller.auth_session_id)
                .map_err(setup_failure)?,
            "provider.install.subscribe" => started
                .installation
                .subscribe(&input)
                .map_err(setup_failure)?
                .map(Ok)
                .boxed(),
            _ => return Err(Answer::Defect(format!("{method} is not a provider stream"))),
        };
        let (sender, events) = mpsc::unbounded_channel();
        let task = spawn_boxed(Box::pin(async move {
            let mut stream = stream;
            while let Some(item) = stream.next().await {
                let event = match item {
                    Ok(item) => StreamEvent::Item(item),
                    Err(error) => {
                        let _ = sender.send(StreamEvent::End(setup_failure(error)));
                        return;
                    }
                };
                if sender.send(event).is_err() {
                    return;
                }
            }
            let _ = sender.send(StreamEvent::End(Answer::Exit(Ok(Value::Null))));
        }));
        Ok(Subscription {
            events,
            task: task.abort_handle(),
        })
    }

    /// A socket closed: its client activity leases go.
    pub fn client_gone(&self, caller: &Caller) {
        if let Some(started) = self.started() {
            started
                .registry
                .host()
                .background
                .remove_connection(&caller.auth_session_id, caller.rpc_client_id);
        }
    }

    /// Reads an instance's usage limits again.
    fn refresh_usage(
        &self,
        instance_id: &str,
        unless_reported_since: Option<Instant>,
    ) -> BoxFuture<'static, ()> {
        let registry = self.registry().cloned();
        let id = instance_id.to_owned();
        Box::pin(async move {
            if let Some(registry) = registry {
                registry
                    .refresh_usage(Some(&id), unless_reported_since)
                    .await;
            }
        })
    }
}

/// What turns ask of the registry: a usage refresh and the chat sign-out command.
pub(crate) struct ForTurns(pub Weak<Providers>);

impl super::turns::ProviderRegistry for ForTurns {
    fn ready(&self) -> BoxFuture<'static, ()> {
        let registry = self
            .0
            .upgrade()
            .and_then(|providers| providers.started().map(|started| started.registry.clone()));
        Box::pin(async move {
            if let Some(registry) = registry {
                registry.ready().await;
            }
        })
    }

    fn listed(&self) -> Value {
        let providers = self.0.upgrade();
        let registry = providers
            .as_ref()
            .and_then(|providers| providers.registry());
        registry.map_or(Value::Null, |registry| registry.current())
    }

    fn refresh_usage(
        &self,
        instance_id: &str,
        unless_reported_since: Option<Instant>,
    ) -> BoxFuture<'static, ()> {
        match self.0.upgrade() {
            Some(providers) => providers.refresh_usage(instance_id, unless_reported_since),
            None => Box::pin(async {}),
        }
    }

    fn try_handle_prompt_command(
        &self,
        command: super::turns::PromptCommand,
    ) -> BoxFuture<'static, Result<bool, String>> {
        let auth = self
            .0
            .upgrade()
            .and_then(|providers| providers.started().map(|started| started.auth.clone()));
        Box::pin(async move {
            let Some(auth) = auth else {
                return Ok(false);
            };
            auth.try_handle_prompt_command(
                &command.instance_id,
                &command.text,
                command.has_attachments,
                command.sent_by_person,
            )
            .await
            .map_err(|error| error.detail)
        })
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
