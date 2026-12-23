//! What a Claude text generation runs with (the bridge's `textGenerationLaunch.ts` over
//! upstream's `ClaudeTextGeneration.ts`): the instance's executable and environment, the model
//! and effort its catalog resolves, and Claude's settings. `tern-server-text-generation` runs
//! `claude -p` with it.

use std::path::Path;

use serde_json::{Map, Value, json};
use tern_server_claude::adapter::instance::Instance as Settings;
use tern_server_claude::model::ModelCatalog;
use tern_server_claude::query::settings::SettingsReader;
use tern_server_provider::model_options::{ModelSelection, OptionDescriptor, option_descriptors};
use tern_server_text_generation::{Operation, TextGenerationError};

/// Where Claude Code's managed MCP configuration lives on this platform
/// (`hasClaudeManagedMcpConfig`).
fn managed_mcp_config() -> &'static Path {
    Path::new(if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode/managed-mcp.json"
    } else if cfg!(windows) {
        "C:\\Program Files\\ClaudeCode\\managed-mcp.json"
    } else {
        "/etc/claude-code/managed-mcp.json"
    })
}

/// The prepared request for `operation` on `input` with `selection`:
/// `{driver: "claudeAgent", modelSelection, launch: {binary, env, titleDirectory, model, effort,
/// settings, strictMcpConfig}}`. Titles run in `title_directory`, one fixed folder, since Claude
/// Code keeps a `~/.claude/projects` entry for every folder it runs in.
pub(crate) fn prepare(
    instance: &Settings,
    catalog: &ModelCatalog,
    operation: Operation,
    input: &Value,
    selection: &Value,
    title_directory: &Path,
) -> Result<Value, TextGenerationError> {
    let mut resolved = ModelSelection::from_value(selection).unwrap_or_default();
    resolved.model = catalog.slug(&resolved.model).to_owned();
    let model = Some(resolved.model.as_str());
    let descriptors = option_descriptors(&catalog.capabilities(model), resolved.options.as_deref());
    let boolean = |id: &str| {
        descriptors.iter().find_map(|descriptor| match descriptor {
            OptionDescriptor::Boolean {
                id: found,
                current_value,
                ..
            } if found == id => Some(*current_value),
            _ => None,
        })
    };
    let effort = catalog.normalize_effort(
        catalog
            .effort(model, resolved.text_option("effort"))
            .as_deref(),
        model,
    );
    let ultracode = boolean("ultracode").flatten();
    // Only a chosen value; otherwise Claude Code's own default applies, as in chat turns.
    let thinking = boolean("thinking").and_then(|_| resolved.flag_option("thinking"));
    let fast_mode = boolean("fastMode").flatten();
    let reader = SettingsReader {
        home: &instance.home,
        claude_home: &instance.claude_home,
        environment: &instance.environment,
    };
    let cwd = input["cwd"].as_str();
    let mut settings: Map<String, Value> = reader
        .launch_arg_settings(&instance.settings.launch_args, cwd)
        .map_err(|error| operation.error(error.to_string()))?
        .unwrap_or_default();
    settings.insert("disableAllHooks".into(), json!(true));
    if let Some(thinking) = thinking {
        settings.insert("alwaysThinkingEnabled".into(), json!(thinking));
    }
    if fast_mode == Some(true) {
        settings.insert("fastMode".into(), json!(true));
    }
    if let Some(ultracode) = ultracode {
        settings.insert("ultracode".into(), json!(ultracode));
    }
    // managed-mcp.json already isolates servers and makes Claude refuse --strict-mcp-config.
    let managed_mcp = managed_mcp_config().exists();
    Ok(json!({
        "driver": "claudeAgent",
        "modelSelection": selection,
        "launch": {
            "binary": instance.settings.binary_path,
            "env": instance.environment,
            "titleDirectory": title_directory.display().to_string(),
            "model": catalog.api_model_id(&resolved),
            "effort": effort,
            "settings": Value::Object(settings).to_string(),
            "strictMcpConfig": !managed_mcp,
        },
    }))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use tern_server_claude::adapter::instance::resolve;
    use tern_server_paths::testing::local;

    use super::*;

    fn catalog() -> ModelCatalog {
        serde_json::from_value(json!({ "models": [{
            "model": {
                "slug": "claude-opus-5-5",
                "aliases": ["opus"],
                "capabilities": { "optionDescriptors": [
                    { "id": "effort", "label": "Effort", "type": "select", "options": [
                        { "id": "high", "label": "High", "isDefault": true },
                        { "id": "max", "label": "Max" },
                    ] },
                    { "id": "thinking", "label": "Thinking", "type": "boolean" },
                    { "id": "fastMode", "label": "Fast", "type": "boolean", "currentValue": true },
                    { "id": "ultracode", "label": "Ultracode", "type": "boolean" },
                ] },
            },
            "runtime": { "effortMap": { "max": "xhigh" } },
        }] }))
        .unwrap()
    }

    #[test]
    fn a_launch_carries_the_catalogs_model_and_effort_and_claudes_settings() {
        let host = HashMap::from([("HOME".to_owned(), local("/home/me"))]);
        let entry = json!({
            "driver": "claudeAgent",
            "config": {
                "binaryPath": "~/bin/claude",
                "launchArgs": r#"--settings '{"model":"x","disableAllHooks":false}'"#,
            },
            "environment": [],
        });
        let instance = resolve("claudeAgent", &entry, &host).unwrap();
        let selection = json!({
            "instanceId": "claudeAgent",
            "model": "opus",
            "options": [{ "id": "effort", "value": "max" }, { "id": "thinking", "value": false }],
        });
        let input = json!({ "cwd": "/work" });
        let prepared = prepare(
            &instance,
            &catalog(),
            Operation::ThreadTitle,
            &input,
            &selection,
            Path::new("/base/caches/claude-title"),
        )
        .unwrap();
        assert_eq!(prepared["driver"], "claudeAgent");
        assert_eq!(prepared["modelSelection"], selection);
        let launch = &prepared["launch"];
        assert_eq!(launch["binary"], local("/home/me/bin/claude"));
        assert_eq!(launch["titleDirectory"], "/base/caches/claude-title");
        assert_eq!(launch["model"], "claude-opus-5-5");
        assert_eq!(launch["effort"], "xhigh");
        // The launch's own settings first, hooks off, then the selection's toggles.
        assert_eq!(
            launch["settings"],
            r#"{"model":"x","disableAllHooks":true,"alwaysThinkingEnabled":false,"fastMode":true}"#
        );
        assert_eq!(launch["strictMcpConfig"], !managed_mcp_config().exists());
        assert_eq!(launch["env"]["CLAUDE_CODE_ENTRYPOINT"], "tern");
    }

    #[test]
    fn unreadable_launch_settings_fail_with_what_to_fix() {
        let host = HashMap::from([("HOME".to_owned(), "/home/me".to_owned())]);
        let entry = json!({
            "driver": "claudeAgent",
            "config": { "launchArgs": "--settings {nope" },
            "environment": [],
        });
        let instance = resolve("claudeAgent", &entry, &host).unwrap();
        let error = prepare(
            &instance,
            &catalog(),
            Operation::CommitMessage,
            &json!({ "cwd": "/work" }),
            &json!({ "instanceId": "claudeAgent", "model": "opus" }),
            Path::new("/t"),
        )
        .unwrap_err();
        assert_eq!(error.operation, "generateCommitMessage");
        assert!(
            error
                .detail
                .starts_with("Claude could not read the --settings launch argument")
        );
    }
}
