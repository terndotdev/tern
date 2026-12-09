//! The public /mcp route on own mode's listener.
use std::sync::Arc;
use std::time::Duration;

use hyper::body::Incoming;
use hyper::header;
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};

use tern_server_agent_tools::{AgentTools, Caller, Mode};
pub use tern_server_mcp::*;
use tern_server_threads::turns::intake::Limit;
use tern_server_wire::Body;

pub async fn route(request: Request<Incoming>, own: Arc<super::Own>) -> Response<Body> {
    if request.headers().contains_key(header::ORIGIN) {
        return empty(StatusCode::FORBIDDEN);
    }
    let mcp = &own.turns.mcp;
    let token = bearer(&request);
    let environment_id = own
        .environment()
        .map(|environment| environment.id.clone())
        .or_else(|| mcp.environment_id.get().cloned())
        .unwrap_or_default();
    let mut caller = if let Some((caller, _)) = mcp.resolve(&token) {
        Caller::Thread(caller)
    } else {
        if token.is_empty() {
            return unauthorized(false);
        }
        let access = own.access.clone();
        let client =
            tokio::task::spawn_blocking(move || access.authenticate_mcp_client(&token, now_ms()))
                .await
                .ok()
                .flatten();
        let Some(client) = client else {
            return unauthorized(true);
        };
        Caller::Client {
            namespace: format!("client:{}", client.session_id),
            access: client.access,
            narrowed_to: None,
        }
    };
    if let Caller::Client { narrowed_to, .. } = &mut caller
        && let Some(mode) = request.headers().get("t3-mode-limit")
    {
        *narrowed_to = mode.to_str().ok().and_then(mode_limit);
        if narrowed_to.is_none() {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({
                    "error": "invalid_mode_limit",
                    "message": "T3-Mode-Limit must be <runtimeMode>/<interactionMode>, e.g. auto/default."
                }),
                &[("cache-control", "no-store".to_owned())],
            );
        }
    }
    let exposure_mode = if matches!(&caller, Caller::Thread(_)) {
        request
            .headers()
            .get("t3-tool-exposure")
            .and_then(|mode| Mode::parse(mode.to_str().ok()?))
    } else {
        None
    };
    let settings = own.settings.current();
    let providers = own.providers.current();
    let tools = AgentTools {
        threads: &own.threads,
        shell: &own.shell,
        caller,
        environment_id: &environment_id,
        settings: &settings,
        providers: &providers,
        source_control: &own.source_control,
        devices: &own.devices,
        exposure: &own.mcp_exposure,
        exposure_mode,
    };
    let turns = &own.turns;
    mcp.transport
        .serve(request, tools.caller.namespace(), |method, input| {
            let tools = &tools;
            async move {
                if method == "tools/list" {
                    Ok(tools.list())
                } else {
                    let capture = if let Caller::Thread(caller) = &tools.caller {
                        capture_epoch(turns, caller, &input).await
                    } else {
                        None
                    };
                    let result = tools.call(&input).await;
                    if let (Some((mut capture, fields)), Ok(result)) = (capture, &result) {
                        capture["input"] = fields;
                        capture["result"] = if capture["images"] == true && capture["tool"] == "device_screenshot" {
                            let images = result["content"].as_array().into_iter().flatten()
                                .filter(|item| item["type"] == "image")
                                .filter(|item| item["data"].as_str().is_some_and(|data| data.len() <= 4 * 1024 * 1024))
                                .take(1).collect::<Vec<_>>();
                            json!({"content": images, "structuredContent": result["structuredContent"], "isError": result["isError"]})
                        } else {
                            json!({"structuredContent": result["structuredContent"], "isError": result["isError"]})
                        };
                        let _ = tokio::time::timeout(Duration::from_secs(1),
                            turns.ask_running_bridge("provider.mcpResult", capture)).await;
                    }
                    if exposure_mode == Some(Mode::Deferred)
                        && input["name"] == "tool_search"
                        && result.as_ref().is_ok_and(|result| {
                            result["structuredContent"]["tools"]
                                .as_array()
                                .is_some_and(|tools| !tools.is_empty())
                        })
                    {
                        mcp.transport.tools_changed(tools.caller.namespace());
                    }
                    result
                }
            }
        })
        .await
}

fn mode_limit(value: &str) -> Option<Limit> {
    let (runtime, interaction) = value.trim().split_once('/')?;
    if !matches!(
        runtime,
        "approval-required" | "auto-accept-edits" | "auto" | "full-access"
    ) || !matches!(interaction, "plan" | "default")
    {
        return None;
    }
    Some(Limit {
        runtime_mode: runtime.to_owned(),
        interaction_mode: interaction.to_owned(),
    })
}

/// Results are keyed by the provider credential and the turn's epoch, so a late result
/// cannot be attributed to a replacement session or a newer turn.
async fn capture_epoch(
    turns: &super::turns::Turns,
    caller: &ThreadCaller,
    call: &Value,
) -> Option<(Value, Value)> {
    let (tool, arguments) = if call["name"] == "tool_call" {
        (&call["arguments"]["name"], &call["arguments"]["arguments"])
    } else {
        (&call["name"], &call["arguments"])
    };
    let tool = tool.as_str()?;
    if arguments.to_string().len() > 32 * 1024 {
        return None;
    }
    let mut params = json!({"threadId": caller.thread_id, "credentialId": caller.credential_id});
    let captured = tokio::time::timeout(
        Duration::from_secs(1),
        turns.ask_running_bridge("provider.mcpResultEpoch", params.clone()),
    )
    .await
    .ok()?
    .ok()??;
    params["epoch"] = json!(captured["epoch"].as_u64()?);
    params["images"] = captured["images"].clone();
    params["tool"] = json!(tool);
    Some((
        params,
        arguments
            .as_object()
            .map_or_else(|| json!({}), |_| arguments.clone()),
    ))
}
