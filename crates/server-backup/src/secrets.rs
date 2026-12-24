//! Keeps credentials out of a backup file. A setting that names one is dropped or blanked, by
//! its name and by the shape of its value, and what was taken out is reported by where it was,
//! never by what it was.

use std::sync::LazyLock;

use regex::{Captures, Regex, bytes};
use serde_json::{Map, Value, json};
use tern_server_store::settings_secrets::{self, Mapped};

/// Keys and tokens services hand out, by the forms they document.
const TOKENS: &str = concat!(
    r"sk-[A-Za-z0-9_-]{20,}",
    r"|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{16,}",
    r"|xox[abeprs]-[A-Za-z0-9-]{10,}|(?:AKIA|ASIA)[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{30,}",
    r"|ya29\.[A-Za-z0-9_-]{20,}|1//0[A-Za-z0-9_-]{20,}|npm_[A-Za-z0-9]{30,}|hf_[A-Za-z0-9]{30,}",
    r"|eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
    r"|-----BEGIN [A-Z ]*PRIVATE KEY-----",
);

#[expect(
    clippy::expect_used,
    reason = "every pattern is a constant that the tests below compile"
)]
fn compiled(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a constant pattern")
}

static TOKEN: LazyLock<Regex> = LazyLock::new(|| compiled(TOKENS));
#[expect(clippy::expect_used, reason = "the same constant TOKEN compiles")]
static TOKEN_BYTES: LazyLock<bytes::Regex> =
    LazyLock::new(|| bytes::Regex::new(TOKENS).expect("a constant pattern"));
/// `Bearer <token>`, `--api-key <key>`, `API_KEY=<key>` and `?token=<token>` in a command or a URL.
static NAMED: LazyLock<Regex> = LazyLock::new(|| {
    compiled(
        r#"(?i)(\b(?:bearer|basic)\s+|(?:^|[\s"'?&;-])[\w-]*(?:api[_-]?key|access[_-]?key|token|secret|passw(?:or)?d)[\w-]*(?:=|\s+)["']?)([^\s"'&;=][^\s"'&;]*)"#,
    )
});
/// The user and password in a URL.
static USER: LazyLock<Regex> = LazyLock::new(|| compiled(r"://[^/\s:@]+:[^/\s@]+@"));
/// A TOML field with a string: its name, then the string in any of its forms.
static TOML_FIELD: LazyLock<Regex> = LazyLock::new(|| {
    compiled(
        r#"((?:"[^"\n]+"|'[^'\n]+'|[\w-]+))(\s*=\s*)("""(?s:.*?)"""|'''(?s:.*?)'''|"(?:[^"\\\n]|\\.)*"|'[^'\n]*')"#,
    )
});

/// Whether bytes hold something that looks like a credential.
pub fn holds_token(text: &[u8]) -> bool {
    TOKEN_BYTES.is_match(text)
}

/// Whether a field of this name holds a credential, rather than a count, a file, a variable's
/// name or a program that gives one.
fn names_credential(name: &str) -> bool {
    let name: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    const NAMED: [&str; 12] = [
        "accesskey",
        "apikey",
        "authorization",
        "authkey",
        "cookie",
        "credential",
        "passphrase",
        "password",
        "passwd",
        "privatekey",
        "secret",
        "token",
    ];
    const NOT: [&str; 13] = [
        "command", "dir", "enabled", "envkey", "envvar", "export", "file", "helper", "limit",
        "mode", "path", "refresh", "url",
    ];
    NAMED.iter().any(|part| name.contains(part)) && !NOT.iter().any(|end| name.ends_with(end))
}

/// Whether a value could be a credential: not a number or a switch, nor the name of the variable
/// or the placeholder that stands for one.
fn is_literal(value: &str) -> bool {
    let value = value.trim();
    !(value.is_empty()
        || value.parse::<f64>().is_ok()
        || ["true", "false"].contains(&value)
        || value.starts_with(['$', '<', '{', '%'])
        || value.contains("${"))
}

/// `text` without the credentials in it, `None` when it holds none.
fn scrubbed(text: &str) -> Option<String> {
    let clean = TOKEN.replace_all(text, "");
    let clean = USER.replace_all(&clean, "://");
    let clean = NAMED.replace_all(&clean, |found: &Captures<'_>| {
        let value = if is_literal(&found[2]) && !found[2].starts_with("--") {
            ""
        } else {
            &found[2]
        };
        format!("{}{value}", &found[1])
    });
    (clean != text).then(|| clean.into_owned())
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
            let mut named = false;
            for item in items {
                // `["--api-key", "<key>"]`.
                if let Some(text) = item.as_str() {
                    let is_flag = text.starts_with('-');
                    if named && !is_flag && is_literal(text) {
                        removed.push(at.to_owned());
                        *item = json!("");
                    }
                    named = is_flag && names_credential(item.as_str().unwrap_or_default());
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
        if hidden || !value.is_empty() && (sensitive || names_credential(name) && is_literal(value))
        {
            removed.push(inside(name));
            fields.insert("value".into(), json!(""));
        }
        fields.shift_remove("valueRedacted");
    }
    fields.retain(|name, field| {
        let credential = names_credential(name) && field.as_str().is_some_and(is_literal);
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
        if names_credential(name) && is_literal(value) {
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
                "LANG": "ko",
            },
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
                "apiKeyHelper": "~/bin/key",
                "headers": {},
                "args": ["--api-key", "", "--port", "80", "--header", "X: Bearer "],
                "url": "https://host/mcp?token=&a=1",
                "hooks": [{ "command": "curl -H  x" }],
            })
        );
        removed.sort();
        assert_eq!(
            removed,
            [
                "args",
                "args",
                "env.ANTHROPIC_API_KEY",
                "headers.Authorization",
                "hooks.command",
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
            [mcp_servers.x]\nbearer_token_env_var = \"X_TOKEN\"\nurl = \"https://a?api_key=\"\n\
            env = { API_KEY = \"\", LANG = 'ko' }\n\"Authorization\" = \"\"\n"
        );
        assert_eq!(removed.len(), 3, "{removed:?}");
    }

    #[test]
    fn a_token_is_known_by_its_shape() {
        assert!(holds_token(KEY.as_bytes()));
        assert!(holds_token(b"\xff ghp_aaaaaaaaaaaaaaaaaaaaaaaa"));
        assert!(holds_token(b"-----BEGIN OPENSSH PRIVATE KEY-----"));
        assert!(!holds_token(b"set sk-ant-... or ghp_xxx in your shell"));
    }
}
