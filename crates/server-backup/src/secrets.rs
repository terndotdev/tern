//! Keeps credentials out of a backup file. A setting that names one is dropped or blanked, by
//! its name and by the shape of its value, and what was taken out is reported by where it was,
//! never by what it was.

mod text;

use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::{Map, Value, json};
use tern_server_store::settings_secrets::{self, Mapped};

use text::scrubbed;
pub use text::{holds_credential, holds_token};

/// A TOML field with a string: its name, then the string in any of its forms.
#[expect(
    clippy::expect_used,
    reason = "a constant pattern that the tests below compile"
)]
static TOML_FIELD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"((?:"[^"\n]+"|'[^'\n]+'|[\w-]+))(\s*=\s*)("""(?s:.*?)"""|'''(?s:.*?)'''|"(?:[^"\\\n]|\\.)*"|'[^'\n]*')"#,
    )
    .expect("a constant pattern")
});

/// Whether a field of this name holds a credential, rather than a count, a file, a variable's
/// name or a program that gives one.
fn names_credential(name: &str) -> bool {
    let name: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    const NAMED: [&str; 16] = [
        "accesskey",
        "apikey",
        "authorization",
        "authkey",
        "bearer",
        "cookie",
        "credential",
        "encryptionkey",
        "jwt",
        "passphrase",
        "password",
        "passwd",
        "privatekey",
        "secret",
        "signingkey",
        "token",
    ];
    const NOT: [&str; 26] = [
        "age",
        "budget",
        "command",
        "count",
        "dir",
        "enabled",
        "envkey",
        "envvar",
        "expiry",
        "export",
        "file",
        "helper",
        "length",
        "limit",
        "mode",
        "name",
        "path",
        "refresh",
        "size",
        "threshold",
        "timeout",
        "ttl",
        "type",
        "url",
        "usage",
        "window",
    ];
    // `DB_PASS` and `MYSQL_PWD`, but not the shell's own `PWD` and `OLDPWD`.
    let short = name.ends_with("pass") && !name.ends_with("bypass")
        || name.ends_with("pwd") && !["pwd", "oldpwd"].contains(&name.as_str());
    let named = short || NAMED.iter().any(|part| name.contains(part));
    named && !NOT.iter().any(|end| name.ends_with(end))
}

/// Whether the field `name` holds a credential in `value`. A number is one too, but for a count
/// of a model's tokens.
fn is_credential(name: &str, value: &str) -> bool {
    let counts = || {
        let name = name.to_ascii_lowercase();
        name.contains("tokens") || name.contains("max")
    };
    names_credential(name)
        && is_literal(value)
        && !(value.trim().parse::<f64>().is_ok() && counts())
}

/// Whether a value could be a credential: not a switch, nor the name of the variable or the
/// placeholder that stands for one.
fn is_literal(value: &str) -> bool {
    let value = value.trim();
    let mut start = value.chars();
    let stands_for_one = match (start.next(), start.next()) {
        // `$1`, but not `$2b$10$…`.
        (Some('$'), Some(next)) => !next.is_ascii_digit() || value.len() == 2,
        (Some('$' | '<' | '{' | '%'), _) => true,
        _ => value.contains("${"),
    };
    !(value.is_empty() || ["true", "false"].contains(&value) || stands_for_one)
}

/// Takes the credentials out of `value`, adding where each was, under `at`, to `removed`.
pub fn json(value: &mut Value, at: &str, removed: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            if let Some(clean) = scrubbed(text) {
                removed.push(at.to_owned());
                *text = clean;
            }
        }
        Value::Array(items) => {
            let mut flag = String::new();
            for item in items {
                // `["--api-key", "<key>"]`.
                if let Some(text) = item.as_str() {
                    let is_flag = text.starts_with('-');
                    if !is_flag && is_credential(&flag, text) {
                        removed.push(at.to_owned());
                        *item = json!("");
                    }
                    flag = item
                        .as_str()
                        .filter(|_| is_flag)
                        .unwrap_or_default()
                        .to_owned();
                }
                json(item, at, removed);
            }
        }
        Value::Object(fields) => object(fields, at, removed),
        _ => {}
    }
}

fn object(fields: &mut Map<String, Value>, at: &str, removed: &mut Vec<String>) {
    let inside = |name: &str| match at {
        "" => name.to_owned(),
        at => format!("{at}.{name}"),
    };
    // A variable as tern's settings write one: `{ name, value, sensitive }`.
    if let Some(name) = fields.get("name").and_then(Value::as_str)
        && let Some(value) = fields.get("value").and_then(Value::as_str)
    {
        let hidden = fields.get("valueRedacted") == Some(&json!(true));
        let sensitive = fields.get("sensitive") == Some(&json!(true));
        if hidden || !value.is_empty() && (sensitive || is_credential(name, value)) {
            removed.push(inside(name));
            fields.insert("value".into(), json!(""));
        }
        fields.shift_remove("valueRedacted");
    }
    fields.retain(|name, field| {
        let credential = match field {
            Value::String(value) => is_credential(name, value),
            Value::Number(value) => is_credential(name, &value.to_string()),
            _ => false,
        };
        if credential {
            removed.push(inside(name));
        }
        !credential
    });
    for (name, field) in fields {
        json(field, &inside(name), removed);
    }
}

/// The server's settings without what the secret store holds for them and without what their
/// other fields give away. A reference to a password manager's item stays: it is no secret.
pub fn settings(settings: &Value, removed: &mut Vec<String>) -> Value {
    let mut clean = settings_secrets::map_secrets(settings, &mut |secret| {
        if secret.redacted || !secret.value.is_empty() {
            // An environment variable is looked at with the other ones below.
            if secret.environment_variable.is_some() {
                return Mapped {
                    value: secret.value.clone(),
                    redacted: secret.redacted,
                };
            }
            removed.push(secret.name.clone());
        }
        Mapped {
            value: String::new(),
            redacted: false,
        }
    });
    json(&mut clean, "", removed);
    clean
}

/// A TOML file without its credentials: such a field keeps its name with an empty string.
pub fn toml(text: &str, removed: &mut Vec<String>) -> String {
    let clean = TOML_FIELD.replace_all(text, |found: &Captures<'_>| {
        let name = found[1].trim_matches(['"', '\'']);
        let value = found[3].trim_matches(['"', '\'']);
        if is_credential(name, value) {
            removed.push(name.to_owned());
            return format!("{}{}\"\"", &found[1], &found[2]);
        }
        found[0].to_owned()
    });
    match scrubbed(&clean) {
        Some(scrubbed) => {
            removed.push("a value that looks like a token".to_owned());
            scrubbed
        }
        None => clean.into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "sk-ant-fake00000000000000000000";

    #[test]
    fn json_loses_its_credentials_and_nothing_else() {
        let mut value = json!({
            "env": {
                "ANTHROPIC_API_KEY": "anything",
                "GITHUB_TOKEN": "${GITHUB_TOKEN}",
                "CLAUDE_CODE_MAX_OUTPUT_TOKENS": "64000",
                "DB_PASSWORD": "123456",
                "LANG": "ko",
            },
            "db": { "password": 123456, "hash": "$2b$10$fake", "secret": "$2b$10$fake" },
            "tokenBudget": 1000,
            "tls": "-----BEGIN PRIVATE KEY-----\nMIIfake\n-----END PRIVATE KEY-----\n",
            "apiKeyHelper": "~/bin/key",
            "headers": { "Authorization": "Bearer abcdef" },
            "args": ["--api-key", "plain", "--port", "80", "--header", "X: Bearer abcdef"],
            "url": "https://me:pass@host/mcp?token=abc&a=1",
            "hooks": [{ "command": format!("curl -H {KEY} x") }],
        });
        let mut removed = Vec::new();
        json(&mut value, "", &mut removed);
        assert_eq!(
            value,
            json!({
                "env": {
                    "GITHUB_TOKEN": "${GITHUB_TOKEN}",
                    "CLAUDE_CODE_MAX_OUTPUT_TOKENS": "64000",
                    "LANG": "ko",
                },
                "db": { "hash": "$2b$10$fake" },
                "tokenBudget": 1000,
                "tls": "<removed>\n",
                "apiKeyHelper": "~/bin/key",
                "headers": {},
                "args": ["--api-key", "", "--port", "80", "--header", "X: Bearer <removed>"],
                "url": "https://host/mcp?token=<removed>&a=1",
                "hooks": [{ "command": "curl -H <removed> x" }],
            })
        );
        removed.sort();
        assert_eq!(
            removed,
            [
                "args",
                "args",
                "db.password",
                "db.secret",
                "env.ANTHROPIC_API_KEY",
                "env.DB_PASSWORD",
                "headers.Authorization",
                "hooks.command",
                "tls",
                "url",
            ]
        );
    }

    #[test]
    fn the_servers_settings_ask_for_no_stored_secret() {
        let stored = json!({
            "mcpServers": { "gh": { "transport": { "type": "http", "url": "https://x", "headers": [
                { "name": "Authorization", "value": "", "sensitive": true, "valueRedacted": true },
                { "name": "X-Team", "value": "a", "sensitive": false },
            ] } } },
            "providerInstances": { "claude": { "driver": "claudeAgent", "environment": [
                { "name": "ANTHROPIC_API_KEY", "value": "", "sensitive": true, "valueRedacted": true },
                { "name": "OPENAI_API_KEY", "value": "typed", "sensitive": false },
            ] } },
            "cloudSpeechCredentials": { "openai": settings_secrets::SECRET_REDACTED },
            "customHooks": { "h": { "command": "/Users/al/x.sh" } },
        });
        let mut removed = Vec::new();
        let clean = settings(&stored, &mut removed);
        let text = clean.to_string();
        assert!(
            !text.contains("valueRedacted") && !text.contains("typed"),
            "{text}"
        );
        assert!(!text.contains(settings_secrets::SECRET_REDACTED), "{text}");
        assert_eq!(clean["customHooks"], stored["customHooks"]);
        assert_eq!(
            clean["mcpServers"]["gh"]["transport"]["headers"][1],
            stored["mcpServers"]["gh"]["transport"]["headers"][1]
        );
        assert_eq!(removed.len(), 4, "{removed:?}");
        // Nothing is left for a second look.
        assert_eq!(settings(&clean, &mut Vec::new()), clean);
    }

    #[test]
    fn toml_keeps_its_fields_without_their_credentials() {
        let text = "model = \"gpt\"\nmodel_auto_compact_token_limit = 100\n\
            [mcp_servers.x]\nbearer_token_env_var = \"X_TOKEN\"\nurl = \"https://a?api_key=b\"\n\
            env = { API_KEY = \"abc\", LANG = 'ko' }\n\"Authorization\" = '''Bearer\nx'''\n";
        let mut removed = Vec::new();
        assert_eq!(
            toml(text, &mut removed),
            "model = \"gpt\"\nmodel_auto_compact_token_limit = 100\n\
            [mcp_servers.x]\nbearer_token_env_var = \"X_TOKEN\"\nurl = \"https://a?api_key=<removed>\"\n\
            env = { API_KEY = \"\", LANG = 'ko' }\n\"Authorization\" = \"\"\n"
        );
        assert_eq!(removed.len(), 3, "{removed:?}");
    }
}
