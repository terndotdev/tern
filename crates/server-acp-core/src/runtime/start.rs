//! The handshake and the first session (`initialize`, `start` and `startOnce` in
//! `AcpSessionRuntime.ts`).

use serde_json::{Map, Value, json};

use crate::handshake;

use super::session::run_load_with_replay_idle;
use super::{AcpRuntime, Activation, Inner, ResumeMethod, updates};
use crate::model;
use crate::rpc::AcpError;

/// What a session setup left (`AcpSessionRuntimeStartResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct StartResult {
    pub session_id: String,
    /// The agent's `initialize` answer.
    pub initialize_result: Value,
    /// Its answer to `session/new`, `load`, `resume` or `fork`.
    pub session_setup_result: Value,
    /// The configuration option that holds the model, when one does.
    pub model_config_id: Option<String>,
}

impl AcpRuntime {
    /// `initialize`, once; reading capabilities needs no session.
    pub async fn initialize(&self) -> Result<Value, AcpError> {
        let inner = self.inner();
        inner.ensure_connected()?;
        let _flight = inner.initialize_flight.lock().await;
        if let Some(result) = inner.lock().initialize.clone() {
            return Ok(result);
        }
        let options = &inner.options;
        let request = handshake::initialize_request(
            &options.client_capabilities,
            &options.client_info,
            options.initialize_meta.as_ref(),
        );
        let result = inner.startup_call("initialize", request).await?;
        handshake::accept_initialize_result(&result)?;
        inner.lock().initialize = Some(result.clone());
        Ok(result)
    }

    /// `authenticate` with a method, after `initialize`.
    pub async fn authenticate(&self, method_id: &str) -> Result<(), AcpError> {
        self.initialize().await?;
        self.inner()
            .call(
                "authenticate",
                handshake::authenticate_request(method_id),
                None,
            )
            .await
            .map(drop)
    }

    /// The first session, once: opened, loaded or resumed, with what the agent sent about it
    /// meanwhile applied after.
    pub async fn start(&self) -> Result<StartResult, AcpError> {
        let inner = self.inner();
        inner.ensure_connected()?;
        let _flight = inner.start_flight.lock().await;
        if let Some(started) = inner.lock().started.clone() {
            return Ok(started);
        }
        inner.lock().starting = true;
        let outcome = start_once(self).await;
        let result = match outcome {
            Ok(result) => result,
            Err(error) => {
                let mut state = inner.lock();
                state.starting = false;
                state.startup_metadata.clear();
                return Err(error);
            }
        };
        let _permit = inner.notifications.lock().await;
        let change_count_before_metadata = {
            let mut state = inner.lock();
            if let Some(error) = state.termination.clone() {
                state.starting = false;
                return Err(error);
            }
            state.starting = false;
            state.started = Some(result.clone());
            let metadata = std::mem::take(&mut state.startup_metadata);
            let count = state.session_change_count;
            for notification in metadata {
                if notification["sessionId"].as_str() == Some(result.session_id.as_str()) {
                    updates::process(inner, &mut state, &notification);
                }
            }
            count
        };
        drop(_permit);
        self.follow_late_load(&result, Some(change_count_before_metadata));
        Ok(result)
    }

    /// The started session, or why there is none (`getStartedState`).
    pub fn started(&self) -> Result<StartResult, AcpError> {
        let inner = self.inner();
        inner.ensure_connected()?;
        inner
            .lock()
            .started
            .clone()
            .ok_or_else(|| AcpError::transport("ACP session runtime has not been started"))
    }
}

async fn start_once(runtime: &AcpRuntime) -> Result<StartResult, AcpError> {
    let initialize_result = runtime.initialize().await?;
    let inner = runtime.inner();
    if let Some(check) = &inner.options.hooks.after_initialize {
        check(&initialize_result).await?;
    }
    if inner.options.authenticate_eagerly {
        // The configured method decides: Antigravity takes methods it does not list.
        let method_id = inner.options.auth_method_id.clone().unwrap_or_default();
        inner
            .call(
                "authenticate",
                handshake::authenticate_request(&method_id),
                None,
            )
            .await?;
    }
    let setup = match setup_session(runtime, &initialize_result).await {
        Err(error)
            if handshake::is_authentication_required(&error)
                && inner.options.authenticate_on_auth_required != Some(false) =>
        {
            let method_id = handshake::auth_method_after_required(
                &initialize_result,
                inner.options.auth_method_id.as_deref(),
                error,
            )?;
            inner
                .call(
                    "authenticate",
                    handshake::authenticate_request(&method_id),
                    None,
                )
                .await?;
            setup_session(runtime, &initialize_result).await?
        }
        outcome => outcome?,
    };
    let (session_id, session_setup_result) = setup;
    inner.lock().mode_state = model::parse_session_mode_state(&session_setup_result);
    inner
        .config_options
        .send_replace(setup_config_options(&session_setup_result));
    Ok(StartResult {
        session_id,
        model_config_id: model::extract_model_config_id(&session_setup_result),
        initialize_result,
        session_setup_result,
    })
}

async fn setup_session(
    runtime: &AcpRuntime,
    initialize_result: &Value,
) -> Result<(String, Value), AcpError> {
    let inner = runtime.inner();
    let options = &inner.options;
    let agent = &initialize_result["agentCapabilities"];
    let Some(session_id) = options.resume_session_id.clone() else {
        let mut payload = Map::new();
        payload.insert("cwd".into(), json!(options.cwd));
        payload.insert(
            "mcpServers".into(),
            Value::Array(session_mcp_servers(inner, initialize_result, None)),
        );
        payload.extend(session_setup_fields(inner, initialize_result));
        let created = inner
            .startup_call("session/new", Value::Object(payload))
            .await?;
        let session_id = created["sessionId"].as_str().unwrap_or_default().to_owned();
        return Ok((session_id, created));
    };
    let payload = activation_payload(inner, &session_id, initialize_result, None);
    if agent["loadSession"] == true && options.resume_method != Some(ResumeMethod::Resume) {
        let response = run_load_with_replay_idle(runtime, payload, initialize_result).await?;
        Ok((session_id, response))
    } else if !agent["sessionCapabilities"]["resume"].is_null() {
        let response = inner.startup_call("session/resume", payload).await?;
        Ok((session_id, response))
    } else {
        Err(AcpError::code(
            -32601,
            "ACP agent does not advertise session/load or session/resume support",
        ))
    }
}

/// The payload of `session/load`, `resume` or `fork` for `session_id`.
pub(crate) fn activation_payload(
    inner: &Inner,
    session_id: &str,
    initialize_result: &Value,
    activation: Option<&Activation>,
) -> Value {
    let mut payload = Map::new();
    payload.insert("sessionId".into(), json!(session_id));
    payload.insert("cwd".into(), json!(inner.options.cwd));
    payload.extend(session_setup_fields(inner, initialize_result));
    payload.insert(
        "mcpServers".into(),
        Value::Array(session_mcp_servers(inner, initialize_result, activation)),
    );
    Value::Object(payload)
}

/// `sessionMcpServers`: tern's server over ACP or HTTP when the agent takes it, else stdio, and
/// without HTTP entries for an agent that does not advertise HTTP.
pub(crate) fn session_mcp_servers(
    inner: &Inner,
    initialize_result: &Value,
    activation: Option<&Activation>,
) -> Vec<Value> {
    let capabilities = &initialize_result["agentCapabilities"]["mcpCapabilities"];
    let options = &inner.options;
    let acp_servers = activation.map_or(&options.acp_mcp_servers, |a| &a.acp_mcp_servers);
    let http_servers = activation.map_or(&options.http_mcp_servers, |a| &a.http_mcp_servers);
    let selected = if capabilities["acp"] == true && !acp_servers.is_empty() {
        acp_servers
    } else if capabilities["http"] == true && !http_servers.is_empty() {
        http_servers
    } else {
        activation.map_or(&options.mcp_servers, |a| &a.mcp_servers)
    };
    if capabilities["http"] == true {
        selected.clone()
    } else {
        selected
            .iter()
            .filter(|server| server["type"] != "http")
            .cloned()
            .collect()
    }
}

/// `sessionSetupFields`: the extra folders, the agent's own roots when it takes them, and the
/// driver's `_meta`.
fn session_setup_fields(inner: &Inner, initialize_result: &Value) -> Map<String, Value> {
    let options = &inner.options;
    let mut directories = options.additional_directories.clone();
    if !initialize_result["agentCapabilities"]["sessionCapabilities"]["additionalDirectories"]
        .is_null()
    {
        directories.extend(options.extra_roots.iter().cloned());
    }
    let mut fields = Map::new();
    if !directories.is_empty() {
        fields.insert("additionalDirectories".into(), json!(directories));
    }
    if let Some(meta) = options
        .hooks
        .session_meta
        .as_ref()
        .and_then(|meta| meta(initialize_result))
        .filter(|meta| !meta.is_null())
    {
        fields.insert("_meta".into(), meta);
    }
    fields
}

/// `sessionConfigOptionsFromSetup`: a setup answer's options, none when it has none.
pub(crate) fn setup_config_options(response: &Value) -> Vec<Value> {
    response["configOptions"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}
