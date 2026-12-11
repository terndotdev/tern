//! GitHub settings patches apply per host, under the settings write lock.

use serde_json::{Map, Value, json};
use tern_server_wire::github::{account_name, host_name, token_text};

use crate::settings_secrets::SECRET_REDACTED;

pub(super) fn hosts(
    current: &Value,
    patch: &Value,
    app_write: bool,
) -> Result<Value, &'static str> {
    let patch = patch
        .as_object()
        .ok_or("Expected source-control settings.")?;
    let mut result = object(current);
    for (provider, fields) in patch {
        if provider != "github" {
            return Err("Only GitHub source-control settings can be edited.");
        }
        let fields = fields.as_object().ok_or("Expected GitHub settings.")?;
        let mut github = object(&current[provider]);
        for (field, entries) in fields {
            if !matches!(field.as_str(), "tokens" | "hosts" | "signIns") {
                return Err("This GitHub setting is not supported.");
            }
            let entries = entries
                .as_object()
                .ok_or("Expected settings by GitHub host.")?;
            let mut saved = object(&current[provider][field]);
            for (host, value) in entries {
                let host = host_name(host).ok_or("Enter a GitHub hostname without a URL path.")?;
                match field.as_str() {
                    "tokens" => {
                        let token = value.as_str().ok_or("Enter a GitHub token.")?.trim();
                        if token == SECRET_REDACTED {
                            continue;
                        }
                        if token.is_empty() {
                            saved.remove(&host);
                        } else if token_text(token) {
                            saved.insert(host, json!(token));
                        } else {
                            return Err("The GitHub token is invalid.");
                        }
                    }
                    "hosts" => {
                        let choice = account_choice(saved.get(&host), value)?;
                        if choice.is_empty() {
                            saved.remove(&host);
                        } else {
                            saved.insert(host, Value::Object(choice));
                        }
                    }
                    "signIns" if host == "github.com" => match value.as_str() {
                        Some("") => {
                            saved.remove(&host);
                        }
                        Some(SECRET_REDACTED) => {}
                        Some(session) if app_write => {
                            saved.insert(host, json!(session));
                        }
                        _ => return Err("GitHub App sessions can only be saved by the server."),
                    },
                    _ => return Err("This GitHub setting is not supported."),
                }
            }
            github.insert(field.clone(), Value::Object(saved));
        }
        result.insert(provider.clone(), github.into());
    }
    Ok(result.into())
}

fn account_choice(
    saved: Option<&Value>,
    patch: &Value,
) -> Result<Map<String, Value>, &'static str> {
    let choice = patch
        .as_object()
        .ok_or("Expected a GitHub account choice.")?;
    let mut next = object(saved.unwrap_or(&Value::Null));
    for (key, value) in choice {
        match key.as_str() {
            "enabled" if value.is_boolean() => {
                next.insert(key.clone(), value.clone());
            }
            "account" if value.is_null() => {
                next.remove(key);
            }
            "account" if value.as_str().is_some_and(account_name) => {
                next.insert(key.clone(), value.clone());
            }
            _ => return Err("The GitHub account choice is invalid."),
        }
    }
    Ok(next)
}

/// Older settings store the instructions as a string. Keep them when updating a single field.
pub(super) fn normalize_writing(settings: &mut Value) {
    if let Some(text) = settings["sourceControlWritingStyle"].as_str() {
        let instructions = text.trim();
        settings["sourceControlWritingStyle"] = json!({
            "mode": if instructions.is_empty() { "repo_conventions" } else { "custom" },
            "customInstructions": instructions,
            "followChangeRequestTemplates": true,
        });
    }
}

pub(super) fn writing(current: &Value, patch: &Value) -> Result<Value, &'static str> {
    let Some(fields) = patch.as_object() else {
        return Err("Expected a commit and pull request writing style.");
    };
    let mut style = object(current);
    for (key, value) in fields {
        let valid = match key.as_str() {
            "mode" => matches!(
                value.as_str(),
                Some("repo_conventions" | "conventional_commits" | "custom")
            ),
            "customInstructions" => value.as_str().is_some_and(|text| text.len() <= 20_000),
            "followChangeRequestTemplates" => value.is_boolean(),
            _ => false,
        };
        if !valid {
            return Err("The commit and pull request writing style is invalid.");
        }
        style.insert(key.clone(), value.clone());
    }
    Ok(style.into())
}

pub(super) fn model(value: &Value) -> Result<(), &'static str> {
    if value.is_null() {
        return Ok(());
    }
    let name = |key| {
        value[key]
            .as_str()
            .is_some_and(|text| !text.trim().is_empty())
    };
    if name("instanceId") && name("model") && value.get("options").is_none_or(Value::is_array) {
        return Ok(());
    }
    Err("Choose a valid source-control writer model.")
}

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}
