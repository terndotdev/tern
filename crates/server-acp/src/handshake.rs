//! The handshake (`initialize`, `selectAcpAgentAuthMethod` and `authenticateAfterRequired` in
//! `AcpSessionRuntime.ts`): the `initialize` request either protocol version reads, and which
//! method signs the client in when a session needs it.

use serde_json::{Map, Value, json};
use tern_server_wire::schema::js_trim;

use crate::rpc::AcpError;

/// The JSON-RPC error code of an agent that needs the client signed in.
pub const AUTH_REQUIRED: i64 = -32000;

/// `toNegotiatingInitializeRequest`: protocol version 2 with v2's `info` and `capabilities`,
/// and v1's `clientCapabilities` and `clientInfo`, so an agent of either version reads it.
pub fn initialize_request(
    client_capabilities: &Value,
    client_info: &Value,
    meta: Option<&Value>,
) -> Value {
    let mut capabilities = Map::new();
    if client_capabilities["auth"]["terminal"] == true {
        capabilities.insert("auth".into(), json!({ "terminal": {} }));
    }
    if !client_capabilities["elicitation"].is_null() {
        capabilities.insert(
            "elicitation".into(),
            client_capabilities["elicitation"].clone(),
        );
    }
    if let Some(meta) = client_capabilities.get("_meta") {
        capabilities.insert("_meta".into(), meta.clone());
    }
    let mut payload = Map::new();
    payload.insert("protocolVersion".into(), json!(2));
    payload.insert("info".into(), client_info.clone());
    payload.insert("capabilities".into(), Value::Object(capabilities));
    if let Some(meta) = meta {
        payload.insert("_meta".into(), meta.clone());
    }
    payload.insert("clientCapabilities".into(), client_capabilities.clone());
    payload.insert("clientInfo".into(), client_info.clone());
    Value::Object(payload)
}

/// Why the client refuses an agent that speaks ACP v2.
const SPEAKS_V2: &str = "The agent speaks ACP v2, which tern's ACP client does not speak yet";

/// Accepts an `initialize` answer tern's client speaks: an agent that answers with v2's `info`
/// (`isV2InitializeResponse`) speaks v2, which the client does not yet.
pub fn accept_initialize_result(result: &Value) -> Result<(), AcpError> {
    if result.get("info").is_some() {
        return Err(AcpError::transport(SPEAKS_V2));
    }
    Ok(())
}

/// Whether `error` is [`accept_initialize_result`]'s refusal of a v2 agent.
pub fn speaks_v2(error: &AcpError) -> bool {
    matches!(error, AcpError::Transport { detail: Some(detail), .. } if detail == SPEAKS_V2)
}

/// `selectAcpAgentAuthMethod`: the configured method, else the first the agent runs itself.
pub fn select_auth_method<'a>(
    methods: Option<&'a [Value]>,
    preferred: Option<&str>,
) -> Option<&'a Value> {
    let methods = methods?;
    match preferred.map(js_trim).filter(|id| !id.is_empty()) {
        Some(preferred) => methods.iter().find(|method| method["id"] == preferred),
        None => methods
            .iter()
            .find(|method| method.get("type").is_none_or(|kind| kind == "agent")),
    }
}

/// Whether a request failed because the agent needs the client signed in.
pub fn is_authentication_required(error: &AcpError) -> bool {
    error.request_code() == Some(AUTH_REQUIRED)
}

/// `authenticateAfterRequired`'s choice: the method to authenticate with after a session setup
/// failed with `auth_required`, or why there is none. A configured method the agent does not
/// list, and a method a person must run (a terminal or an environment variable), fail; with no
/// method at all, `auth_required` itself is the answer.
pub fn auth_method_after_required(
    initialize_result: &Value,
    configured: Option<&str>,
    auth_required: AcpError,
) -> Result<String, AcpError> {
    let configured = configured.map(js_trim).filter(|id| !id.is_empty());
    let methods = initialize_result
        .get("authMethods")
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    let method = select_auth_method(methods, configured);
    if let (Some(configured), Some(_), None) = (configured, methods, method) {
        return Err(AcpError::transport(format!(
            "ACP agent did not advertise configured authentication method \"{configured}\""
        )));
    }
    if let Some(method) = method
        && let Some(kind) = method["type"].as_str()
        && kind != "agent"
    {
        return Err(AcpError::transport(format!(
            "ACP authentication method \"{}\" requires {kind} authentication, which cannot run inside a headless provider session",
            method["id"].as_str().unwrap_or_default()
        )));
    }
    method
        .and_then(|method| method["id"].as_str())
        .or(configured)
        .map(str::to_owned)
        .ok_or(auth_required)
}

/// `authenticate`'s payload.
pub fn authenticate_request(method_id: &str) -> Value {
    json!({ "methodId": method_id })
}

#[cfg(test)]
mod tests {
    use tern_server_bridge::codec::RpcError;

    use super::*;

    fn auth_required() -> AcpError {
        AcpError::request(
            RpcError::new(AUTH_REQUIRED, "Please sign in"),
            "session/new",
        )
    }

    fn initialized(methods: Value) -> Value {
        json!({ "protocolVersion": 1, "authMethods": methods })
    }

    #[test]
    fn the_request_carries_both_versions_fields() {
        let capabilities = json!({
            "fs": { "readTextFile": true },
            "auth": { "terminal": true },
            "elicitation": { "form": {} },
        });
        let info = json!({ "name": "tern", "version": "1" });
        let request = initialize_request(&capabilities, &info, None);
        assert_eq!(request["protocolVersion"], 2);
        assert_eq!(request["clientCapabilities"], capabilities);
        assert_eq!(request["clientInfo"], info);
        assert_eq!(
            request["capabilities"],
            json!({ "auth": { "terminal": {} }, "elicitation": { "form": {} } })
        );
    }

    #[test]
    fn a_v2_answer_is_refused() {
        assert!(accept_initialize_result(&json!({ "protocolVersion": 1 })).is_ok());
        let refused = accept_initialize_result(&json!({ "protocolVersion": 2, "info": {} }));
        assert!(speaks_v2(&refused.unwrap_err()));
        assert!(!speaks_v2(&AcpError::transport("another failure")));
    }

    #[test]
    fn the_agent_managed_method_is_chosen_unless_one_is_configured() {
        let methods = [
            json!({ "id": "key", "type": "env_var" }),
            json!({ "id": "login", "name": "Login" }),
        ];
        assert_eq!(
            select_auth_method(Some(&methods), None).unwrap()["id"],
            "login"
        );
        assert_eq!(
            select_auth_method(Some(&methods), Some(" key ")).unwrap()["id"],
            "key"
        );
        assert!(select_auth_method(Some(&methods), Some("other")).is_none());
    }

    #[test]
    fn after_auth_required_the_agent_method_signs_in() {
        let result = initialized(json!([{ "id": "login" }]));
        assert_eq!(
            auth_method_after_required(&result, None, auth_required()).unwrap(),
            "login"
        );
    }

    #[test]
    fn a_method_a_person_must_run_is_refused() {
        let result = initialized(json!([{ "id": "key", "type": "env_var" }]));
        let error = auth_method_after_required(&result, Some("key"), auth_required()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("requires env_var authentication")
        );
    }

    #[test]
    fn a_configured_method_the_agent_does_not_list_is_refused() {
        let result = initialized(json!([{ "id": "login" }]));
        let error =
            auth_method_after_required(&result, Some("other"), auth_required()).unwrap_err();
        assert!(error.to_string().contains("did not advertise"));
    }

    #[test]
    fn a_configured_method_is_used_when_the_agent_lists_none() {
        let result = json!({ "protocolVersion": 1 });
        assert_eq!(
            auth_method_after_required(&result, Some("x"), auth_required()).unwrap(),
            "x"
        );
        let error = auth_method_after_required(&result, None, auth_required()).unwrap_err();
        assert!(is_authentication_required(&error));
    }
}
