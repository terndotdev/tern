//! `mcpServers` patches, as upstream's `ServerSettingsPatch` decodes them
//! (`McpServerName`, `McpServerConfig` in `packages/contracts/src/agentTools.ts`): each entry
//! replaces one server whole, and `null` removes it. Secrets are planned after, by
//! `settings_secrets::persist_mcp`.

use serde_json::{Map, Value, json};
use tern_server_wire::own_tools;
use tern_server_wire::schema::{js_trim, utf16_len};

/// Upstream's `MCP_SERVER_NAME_MAX_CHARS`.
const NAME_MAX: usize = 48;
/// The servers every session already gets, which a user's server cannot replace.
const RESERVED: &[&str] = &[
    own_tools::SERVER,
    own_tools::DIRECT_SERVER,
    own_tools::FORMER_SERVERS[0],
    own_tools::FORMER_SERVERS[1],
];

/// The environment's servers after `patch`.
pub(super) fn servers(current: &Value, patch: &Value) -> Result<Value, String> {
    let patch = patch.as_object().ok_or("Expected MCP servers by name.")?;
    let mut servers = current.as_object().cloned().unwrap_or_default();
    for (name, entry) in patch {
        let name = server_name(name)?;
        if entry.is_null() {
            servers.shift_remove(&name);
        } else if RESERVED.contains(&name.as_str()) {
            return Err(format!("\"{name}\" is reserved."));
        } else {
            let config = config(entry).map_err(|cause| format!("{name}: {cause}"))?;
            servers.insert(name, config);
        }
    }
    Ok(Value::Object(servers))
}

/// `McpServerName`: trimmed, lowercase letters, digits, `-` and `_`, starting with a letter.
fn server_name(name: &str) -> Result<String, String> {
    let name = js_trim(name);
    let mut chars = name.chars();
    let valid = chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !valid || utf16_len(name) > NAME_MAX {
        return Err(format!(
            "\"{name}\" is not a valid MCP server name: use up to {NAME_MAX} lowercase letters, digits, - and _, starting with a letter."
        ));
    }
    Ok(name.to_owned())
}

/// `McpServerConfig`, with its defaults filled in.
fn config(entry: &Value) -> Result<Value, String> {
    let entry = entry.as_object().ok_or("Expected an MCP server.")?;
    let enabled = match entry.get("enabled") {
        None => true,
        Some(Value::Bool(enabled)) => *enabled,
        Some(_) => return Err("enabled must be a boolean.".into()),
    };
    let transport = entry
        .get("transport")
        .and_then(Value::as_object)
        .ok_or("Expected a transport.")?;
    let transport = match transport.get("type").and_then(Value::as_str) {
        Some("stdio") => {
            let command = text(transport.get("command"), "command")?;
            let args = match transport.get("args") {
                None => Vec::new(),
                Some(Value::Array(args)) => args
                    .iter()
                    .map(|arg| arg.as_str().map(|arg| json!(arg)))
                    .collect::<Option<Vec<_>>>()
                    .ok_or("args must be strings.")?,
                Some(_) => return Err("args must be a list.".into()),
            };
            json!({
                "type": "stdio",
                "command": command,
                "args": args,
                "env": variables(transport.get("env"))?,
            })
        }
        Some("http") => json!({
            "type": "http",
            "url": text(transport.get("url"), "url")?,
            "headers": variables(transport.get("headers"))?,
        }),
        _ => return Err("The transport must be stdio or http.".into()),
    };
    Ok(json!({"enabled": enabled, "transport": transport}))
}

/// `McpServerVariable`s.
fn variables(list: Option<&Value>) -> Result<Value, String> {
    let list = match list {
        None => return Ok(json!([])),
        Some(Value::Array(list)) => list,
        Some(_) => return Err("Expected a list of variables.".into()),
    };
    list.iter()
        .map(|variable| {
            let variable = variable.as_object().ok_or("Expected a variable.")?;
            let mut out = Map::new();
            out.insert(
                "name".into(),
                json!(text(variable.get("name"), "A variable's name")?),
            );
            out.insert(
                "value".into(),
                match variable.get("value") {
                    None => json!(""),
                    Some(Value::String(value)) => json!(value),
                    Some(_) => return Err("A variable's value must be text.".to_owned()),
                },
            );
            out.insert(
                "sensitive".into(),
                json!(flag(variable.get("sensitive"), "sensitive")?),
            );
            if let Some(redacted) = variable.get("valueRedacted") {
                out.insert(
                    "valueRedacted".into(),
                    json!(flag(Some(redacted), "valueRedacted")?),
                );
            }
            if let Some(stored) = variable.get("storedAs") {
                out.insert(
                    "storedAs".into(),
                    json!({
                        "server": text(stored.get("server"), "storedAs.server")?,
                        "variable": text(stored.get("variable"), "storedAs.variable")?,
                    }),
                );
            }
            Ok(Value::Object(out))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

/// `TrimmedNonEmptyString`.
fn text(value: Option<&Value>, what: &str) -> Result<String, String> {
    value
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("{what} must not be empty."))
}

fn flag(value: Option<&Value>, what: &str) -> Result<bool, String> {
    match value {
        None => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(format!("{what} must be a boolean.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_replaces_its_server_and_null_removes_it() {
        let current = json!({
            "linear": {"enabled": true, "transport": {"type": "http", "url": "https://a", "headers": []}},
            "files": {"enabled": false, "transport": {"type": "stdio", "command": "x", "args": [], "env": []}},
        });
        let next = servers(
            &current,
            &json!({
                "files": null,
                " notion ": {"transport": {"type": "stdio", "command": " npx ", "env": [
                    {"name": " TOKEN ", "value": "fake", "sensitive": true}
                ]}},
            }),
        )
        .unwrap();
        assert_eq!(
            next,
            json!({
                "linear": current["linear"],
                "notion": {"enabled": true, "transport": {
                    "type": "stdio", "command": "npx", "args": [],
                    "env": [{"name": "TOKEN", "value": "fake", "sensitive": true}],
                }},
            })
        );
    }

    #[test]
    fn names_and_transports_upstream_refuses_are_refused() {
        let server = json!({"transport": {"type": "http", "url": "https://a"}});
        for name in ["Linear", "1st", "t3-code", "tern", "a b", ""] {
            assert!(
                servers(&json!({}), &json!({(name): server})).is_err(),
                "{name}"
            );
        }
        assert!(servers(&json!({}), &json!({(("a".repeat(49))): server})).is_err());
        // A server saved before its name was reserved can still be removed.
        assert_eq!(
            servers(&json!({"tern": server}), &json!({"tern": null})),
            Ok(json!({}))
        );
        for transport in [
            json!({"type": "http", "url": "  "}),
            json!({"type": "stdio"}),
            json!({"type": "sse", "url": "https://a"}),
            json!({"type": "stdio", "command": "x", "args": [1]}),
        ] {
            assert!(servers(&json!({}), &json!({"a": {"transport": transport}})).is_err());
        }
    }
}
