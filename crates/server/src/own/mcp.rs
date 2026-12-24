//! The public /mcp route on own mode's listener.
use std::sync::Arc;

use hyper::body::Incoming;
use hyper::header;
use hyper::{Request, Response, StatusCode};
use serde_json::json;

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
        && let Some(mode) = request
            .headers()
            .get("tern-mode-limit")
            // What outside clients set up before #910 send.
            .or_else(|| request.headers().get("t3-mode-limit"))
    {
        *narrowed_to = mode.to_str().ok().and_then(mode_limit);
        if narrowed_to.is_none() {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({
                    "error": "invalid_mode_limit",
                    "message": "Tern-Mode-Limit must be <runtimeMode>/<interactionMode>, e.g. auto/default."
                }),
                &[("cache-control", "no-store".to_owned())],
            );
        }
    }
    let exposure_mode = if matches!(&caller, Caller::Thread(_)) {
        request
            .headers()
            .get("tern-tool-exposure")
            .and_then(|mode| Mode::parse(mode.to_str().ok()?))
    } else {
        None
    };
    let settings = own.settings.current();
    let providers = own.providers.current();
    let browser_artifacts = own.state_dir().join("browser-artifacts");
    let paths = own.server_paths();
    let tools = AgentTools {
        projects: &own.projects,
        threads: &own.threads,
        shell: &own.shell,
        caller,
        environment_id: &environment_id,
        settings: &settings,
        providers: &providers,
        source_control: &own.source_control,
        devices: &own.devices,
        mac_app: &own.mac_app,
        previews: &own.previews,
        paths: &paths,
        attachments_dir: own.assets.attachments_dir(),
        browser_artifacts: &browser_artifacts,
        scheduled_tasks: &own.scheduled_tasks,
        workflows: &own.workflows,
        exposure: &own.mcp_exposure,
        exposure_mode,
    };
    mcp.transport
        .serve(request, tools.caller.namespace(), |method, input| {
            let tools = &tools;
            async move {
                if method == "tools/list" {
                    Ok(tools.list())
                } else {
                    let result = tools.call(&input).await;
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
