use std::path::Path;

use super::{AUTH_COMMAND, COMMAND_TIMEOUT, Error, Request};

/// Build Codex's managed app-server arguments. The provider name remains stable
/// because Codex records it in resumable threads.
pub fn app_server_args(
    server_program: &Path,
    endpoint: &Path,
    request: &Request,
) -> Result<Vec<String>, Error> {
    let command = absolute_text(server_program)?;
    let endpoint = absolute_text(endpoint)?;
    // JSON's string and array quoting is also valid in these TOML values.
    let command = serde_json::to_string(command).map_err(|_| Error)?;
    let args = serde_json::to_string(&[
        AUTH_COMMAND,
        endpoint,
        request.instance_id(),
        request.environment_id(),
        request.profile_key(),
    ])
    .map_err(|_| Error)?;
    let timeout = COMMAND_TIMEOUT.as_millis();
    let provider = format!(
        "model_providers.openai_token_sharing={{name=\"OpenAI Token Sharing\",base_url=\"https://api.openai.com/v1\",model_catalog_url=\"https://api.openai.com/v1/models\",wire_api=\"responses\",requires_openai_auth=false,supports_websockets=false,auth={{command={command},args={args},timeout_ms={timeout},refresh_interval_ms=0}}}}"
    );
    let mut argv = vec!["app-server".to_owned()];
    for setting in [
        "thread_unload_delay_secs=0",
        "model_provider=\"openai_token_sharing\"",
        &provider,
        "features.api_key_model_discovery=true",
        "features.multi_agent=false",
        "features.multi_agent_v2=false",
        "agents.enabled=false",
    ] {
        argv.push("-c".to_owned());
        argv.push(setting.to_owned());
    }
    Ok(argv)
}

fn absolute_text(path: &Path) -> Result<&str, Error> {
    path.to_str()
        .filter(|text| path.is_absolute() && !text.chars().any(char::is_control))
        .ok_or(Error)
}
