//! Build the user's provider MCP configuration from materialized settings and environment.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::{Value, json};

static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\$\{(?:env:)?([A-Za-z_][A-Za-z0-9_]*)(?::-([^}]*))?\}")
        .expect("environment reference")
});

pub type LoginVariables = fn(&[&str]) -> HashMap<String, String>;

/// Project and thread overrides can toggle an inherited server. Only a project can add a
/// server, and it must provide its transport.
pub fn provider_tools(
    settings: &Value,
    project_id: Option<&str>,
    overrides: Option<&Value>,
    login_variables: Option<LoginVariables>,
) -> Value {
    let project = project_id.map_or(&Value::Null, |id| &settings["projectSettingsOverrides"][id]);
    let overrides = overrides.unwrap_or(&Value::Null);
    let mut servers = settings["mcpServers"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    for (name, entry) in project["mcpServers"].as_object().into_iter().flatten() {
        if let Some(transport) = entry.get("transport") {
            servers.insert(
                name.clone(),
                json!({"enabled": entry["enabled"], "transport": transport}),
            );
        } else if let Some(server) = servers.get_mut(name) {
            server["enabled"] = entry["enabled"].clone();
        }
    }
    let mut servers = servers
        .into_iter()
        .filter_map(|(name, server)| {
            let on = overrides["mcpServers"][&name]
                .as_bool()
                .or(server["enabled"].as_bool())?;
            on.then(|| (name, server["transport"].clone()))
        })
        .collect::<Vec<_>>();
    servers.sort_by_cached_key(|(name, _)| name.to_lowercase());
    let mut referenced = HashSet::new();
    for (_, transport) in &mut servers {
        strings(transport, |text| {
            for captures in REFERENCE.captures_iter(text) {
                if let Some(name) = captures.get(1) {
                    referenced.insert(name.as_str().to_owned());
                }
            }
        });
    }
    let environment = referenced
        .iter()
        .filter_map(|name| std::env::var(name).ok().map(|value| (name.as_str(), value)))
        .collect::<HashMap<_, _>>();
    let unset = referenced
        .iter()
        .filter(|name| !environment.contains_key(name.as_str()))
        .map(String::as_str)
        .collect::<Vec<_>>();
    let shell = login_variables
        .filter(|_| !unset.is_empty())
        .map_or_else(HashMap::new, |read| read(&unset));
    let servers = servers
        .into_iter()
        .filter_map(|(name, mut transport)| {
            let mut missing = false;
            strings(&mut transport, |text| {
                let expanded = REFERENCE.replace_all(text, |capture: &Captures<'_>| {
                    let name = &capture[1];
                    let value = environment.get(name).or_else(|| shell.get(name));
                    match (value, capture.get(2)) {
                        (None, Some(fallback)) => fallback.as_str().to_owned(),
                        (Some(value), Some(fallback)) if value.is_empty() => {
                            fallback.as_str().to_owned()
                        }
                        (Some(value), _) => value.clone(),
                        (None, None) => {
                            missing = true;
                            String::new()
                        }
                    }
                });
                *text = expanded.into_owned();
            });
            if missing {
                tracing::warn!(
                    server = name,
                    "An MCP server was left out because an environment variable was unset"
                );
                None
            } else {
                Some(json!({"name": name, "transport": transport}))
            }
        })
        .collect::<Vec<_>>();

    let mut skills = settings["disabledSkills"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|name| (name.to_lowercase(), name))
        .collect::<BTreeMap<_, _>>();
    for (switches, disabled) in [
        (&project["disabledSkills"], true),
        (&overrides["skills"], false),
    ] {
        for (name, value) in switches.as_object().into_iter().flatten() {
            match value.as_bool() {
                Some(flag) if flag == disabled => {
                    skills.entry(name.to_lowercase()).or_insert(name);
                }
                Some(_) => {
                    skills.remove(&name.to_lowercase());
                }
                None => {}
            }
        }
    }
    let mut disabled = skills.into_values().collect::<Vec<_>>();
    disabled.sort_unstable();
    json!({"servers": servers, "disabledSkills": disabled})
}

fn strings(transport: &mut Value, mut visit: impl FnMut(&mut String)) {
    let (fields, variables) = if transport["type"] == "stdio" {
        if let Some(Value::String(command)) = transport.get_mut("command") {
            visit(command);
        }
        if let Some(args) = transport.get_mut("args").and_then(Value::as_array_mut) {
            for arg in args {
                if let Value::String(arg) = arg {
                    visit(arg);
                }
            }
        }
        ("env", "value")
    } else {
        if let Some(Value::String(url)) = transport.get_mut("url") {
            visit(url);
        }
        ("headers", "value")
    };
    if let Some(entries) = transport.get_mut(fields).and_then(Value::as_array_mut) {
        for entry in entries {
            if let Some(Value::String(value)) = entry.get_mut(variables) {
                visit(value);
            }
        }
    }
}
