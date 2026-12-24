//! Keeps credentials out of a backup file. A setting that names one is dropped or blanked, by
//! its name and by the shape of its value, and what was taken out is reported by where it was,
//! never by what it was.

mod text;
mod toml;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};
use tern_server_store::settings_secrets::{self, Mapped};

pub use text::holds_token;
use text::scrubbed;
use toml::Toml;

/// What the name of a field with a credential has in it.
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

/// How a name ends that has one of [`NAMED`] in it for something else: a count, a file, a
/// variable's name or a program that gives one.
const NOT: [&str; 29] = [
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
    "format",
    "helper",
    "jar",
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
    "uri",
    "url",
    "usage",
    "window",
];

/// `api_key`, `apiKey` and `API-Key` alike.
fn plain(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether a field of this name says something about a credential and holds none.
fn names_other(name: &str) -> bool {
    let name = plain(name);
    NOT.iter().any(|end| name.ends_with(end))
}

/// Whether a field of this name holds a credential.
fn names_credential(name: &str) -> bool {
    let plain = plain(name);
    // `DB_PASS` and `MYSQL_PWD`, but not the shell's own `PWD` and `OLDPWD`.
    let short = plain.ends_with("pass") && !plain.ends_with("bypass")
        || plain.ends_with("pwd") && !["pwd", "oldpwd"].contains(&plain.as_str());
    (short || NAMED.iter().any(|part| plain.contains(part))) && !names_other(name)
}

/// Whether whatever is inside a field of this name is a credential: `apiKeys`, `[secrets]`, but
/// not `secretProviders`.
fn names_credentials(name: &str) -> bool {
    let name = plain(name);
    let name = name.strip_suffix('s').unwrap_or(&name);
    NAMED.iter().any(|end| name.ends_with(end))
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
        && !is_package(name, value)
        && !(value.trim().parse::<f64>().is_ok() && counts())
}

/// What stands for a credential, whole: `${KEY}` and `$(…)` anywhere, else `$KEY`, `$env:KEY`,
/// `$self.key`, `$1`, `%KEY%`, `%s`, `<key>` or `{key}`. A password may start with any of these
/// marks.
#[expect(
    clippy::expect_used,
    reason = "a constant pattern that the tests below compile"
)]
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\$\{[^}]*\}|\$\([^)]*\)|\A(?:\$[A-Za-z_]\w*(?:[.:/]\w+)*[.:/-]?|\$[0-9$@*#?!]?",
        r"|%\w+%|(?:%(?:\(\w+\))?[a-z0-9@]?[.:/]?)+|<[^<>]+>.*|\{.*\})\z",
    ))
    .expect("a constant pattern")
});

/// Whether a value could be a credential: not a switch, nor the name of the variable or the
/// placeholder that stands for one.
fn is_literal(value: &str) -> bool {
    let value = value.trim();
    let nothing = ["true", "false", "none", "null", "nil"];
    let nothing = nothing.iter().any(|word| value.eq_ignore_ascii_case(word));
    !(value.is_empty() || nothing || PLACEHOLDER.is_match(value))
}

/// Whether a list of packages has one of this name at this version: `"js-tokens": "^4.0.0"`.
fn is_package(name: &str, version: &str) -> bool {
    let is_version = |c: char| c.is_ascii_digit() || " |^~.".contains(c);
    let named = name == "js-tokens" || name.contains("cookie") && !name.contains('_');
    named && version.contains('.') && version.chars().all(is_version)
}

/// The user in `me:<password>`, after a flag that takes both.
fn user_in<'a>(flag: &str, value: &'a str) -> Option<&'a str> {
    let (user, password) = value.split_once(':')?;
    // `docker run --user 1000:1000` names a group, and `-u https://…` an address.
    let is_group = !user.is_empty() && user.bytes().all(|c| c.is_ascii_digit());
    let signs_in = ["-u", "--user", "--proxy-user"].contains(&flag)
        && !(is_group || password.starts_with("//"));
    (signs_in && is_literal(password)).then_some(user)
}

/// A single value as text.
fn single(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Takes the credentials out of `value`, adding where each was, under `at`, to `removed`.
pub fn json(value: &mut Value, at: &str, removed: &mut Vec<String>) {
    take_out(value, at, "", removed);
}

/// `within` is the field around `value` that [`names_credentials`], or empty.
fn take_out(value: &mut Value, at: &str, within: &str, removed: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            if let Some(clean) = scrubbed(text) {
                removed.push(at.to_owned());
                *text = clean;
            }
        }
        Value::Array(items) => array(items, at, within, removed),
        Value::Object(_) => {
            // A reference to a password manager's item is no secret.
            let is_reference = settings_secrets::is_reference(value);
            let within = if is_reference { "" } else { within };
            if let Value::Object(fields) = value {
                object(fields, at, within, removed);
            }
        }
        _ => {}
    }
}

fn array(items: &mut [Value], at: &str, within: &str, removed: &mut Vec<String>) {
    let is_pair = items.len() == 2;
    let mut before = String::new();
    for item in items {
        let text = single(item).unwrap_or_default();
        let is_flag = text.starts_with('-');
        if let Some(user) = user_in(&before, &text) {
            removed.push(at.to_owned());
            *item = json!(format!("{user}:"));
        } else if is_credential(within, &text) || !is_flag && is_credential(&before, &text) {
            removed.push(at.to_owned());
            *item = json!("");
        } else {
            take_out(item, at, within, removed);
        }
        // `["--api-key", "<key>"]` and `["X-Api-Key", "<key>"]`.
        before = if is_flag || is_pair {
            text
        } else {
            String::new()
        };
    }
}

fn object(fields: &mut Map<String, Value>, at: &str, within: &str, removed: &mut Vec<String>) {
    let inside = |name: &str| match at {
        "" => name.to_owned(),
        at => format!("{at}.{name}"),
    };
    // `{ "name": "API_KEY", "value": "<key>" }`, with `sensitive` in tern's settings.
    if let Some(value) = fields.get("value").and_then(single) {
        let is_set = |mark: &str| fields.get(mark) == Some(&json!(true));
        let mut names = fields.values().filter_map(Value::as_str);
        let named = names.any(|name| !name.contains(' ') && is_credential(name, &value));
        if is_set("valueRedacted") || !value.is_empty() && (is_set("sensitive") || named) {
            let name = fields.get("name").and_then(Value::as_str);
            removed.push(inside(name.unwrap_or("value")));
            fields.insert("value".into(), json!(""));
        }
        fields.shift_remove("valueRedacted");
    }
    fields.retain(|name, field| {
        let credential = single(field).is_some_and(|value| {
            is_credential(name, &value) || !names_other(name) && is_credential(within, &value)
        });
        if credential {
            removed.push(inside(name));
        }
        !credential
    });
    for (name, field) in fields {
        let within = if names_credentials(name) {
            name
        } else {
            within
        };
        take_out(field, &inside(name), within, removed);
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

/// A TOML file without its credentials, each an empty string now. `None` when it is no TOML.
pub fn toml(text: &str, removed: &mut Vec<String>) -> Option<String> {
    let file = Toml::read(text)?;
    let mut clean = file.value.clone();
    json(&mut clean, "", removed);
    // One may be in a line that is commented out.
    let comment = |text: &str| scrubbed(text);
    removed.extend(file.comments().filter_map(comment).map(|_| "#".to_owned()));
    Some(file.with(&clean, comment))
}

/// What a file with the name of a JSON or TOML file has in its fields.
pub fn fields(name: &str, content: &[u8]) -> Option<Value> {
    if name.ends_with(".json") {
        serde_json::from_slice(content).ok()
    } else if name.ends_with(".toml") {
        Some(Toml::read(std::str::from_utf8(content).ok()?)?.value)
    } else {
        None
    }
}

/// Whether a file holds a credential: in a field of its own, or anywhere in its text.
pub fn holds_credential(name: &str, content: &[u8]) -> bool {
    let mut removed = Vec::new();
    if let Some(mut value) = fields(name, content) {
        json(&mut value, "", &mut removed);
    }
    !removed.is_empty() || text::holds_credential(content)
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
                "PIN_SECRET": "1.2.3",
                "SYMBOL_PASSWORD": "%Summer2026!",
                "NPM_TOKEN": "%NPM_TOKEN%",
                "LANG": "ko",
            },
            "db": { "password": 123456, "hash": "$2b$10$fake", "secret": "$2b$10$fake" },
            "apiKeys": ["plain", "${KEY}"],
            "credentials": { "al": "plain", "type": "basic", "bo": { "pin": 12 } },
            "tokens": { "input": 5, "ref": { "provider": "op", "reference": "op://x", "pin": 1 } },
            "secretProviders": { "op": { "kind": "cli" } },
            "pairs": [["X-Api-Key", "plain"], ["--password", 12], ["-u", "al:pw"], ["-u", "1:1"]],
            "variables": [{ "header": "X-Api-Key", "value": "plain" }, { "id": "a", "value": 1 }],
            "run": "tool api_key=plain",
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
                    "NPM_TOKEN": "%NPM_TOKEN%",
                    "CLAUDE_CODE_MAX_OUTPUT_TOKENS": "64000",
                    "LANG": "ko",
                },
                "db": { "hash": "$2b$10$fake" },
                "apiKeys": ["", "${KEY}"],
                "credentials": { "type": "basic", "bo": {} },
                "tokens": { "input": 5, "ref": { "provider": "op", "reference": "op://x", "pin": 1 } },
                "secretProviders": { "op": { "kind": "cli" } },
                "pairs": [["X-Api-Key", ""], ["--password", ""], ["-u", "al:"], ["-u", "1:1"]],
                "variables": [{ "header": "X-Api-Key", "value": "" }, { "id": "a", "value": 1 }],
                "run": "tool api_key=<removed>",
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
                "apiKeys",
                "args",
                "args",
                "credentials.al",
                "credentials.bo.pin",
                "db.password",
                "db.secret",
                "env.ANTHROPIC_API_KEY",
                "env.DB_PASSWORD",
                "env.PIN_SECRET",
                "env.SYMBOL_PASSWORD",
                "headers.Authorization",
                "hooks.command",
                "pairs",
                "pairs",
                "pairs",
                "run",
                "tls",
                "url",
                "variables.value",
            ]
        );
    }

    #[test]
    fn only_a_whole_placeholder_stands_for_a_credential() {
        for password in [
            "$ummer!26",
            "$2b$10$x",
            "%Summer2026!",
            "<abc",
            "{ab}c1",
            "a$b",
            "$a-1",
        ] {
            assert!(is_literal(password), "{password}");
        }
        for placeholder in [
            "$KEY",
            "$env:KEY",
            "$self.key",
            "$1",
            "$",
            "pre-${KEY}",
            "$(cat key)",
            "%KEY%",
            "%s",
            "%(key)s",
            "<your key>",
            "{key}",
            "{{ key }}",
            "${{ secrets.KEY }}",
        ] {
            assert!(!is_literal(placeholder), "{placeholder}");
        }
    }

    #[test]
    fn a_file_with_fields_is_looked_at_as_such() {
        for (name, text) in [
            ("a.json", r#"{ "password": 12345 }"#),
            ("a.json", r#"{ "apiKeys": { "al": "plain" } }"#),
            ("a.toml", "[[servers]]\nname = 'API_KEY'\nvalue = 'plain'"),
            ("a.toml", "no toml, but --password plain"),
        ] {
            assert!(holds_credential(name, text.as_bytes()), "{text}");
        }
        let versions = r#"{ "js-tokens": "^3.0.0 || ^4.0.0", "cookie": "0.7.1", "tokens": 5 }"#;
        assert!(!holds_credential("package.json", versions.as_bytes()));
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
            env = { API_KEY = \"abc\", LANG = 'ko' }\n\"Authorization\" = '''Bearer\nx'''\n\
            args = [\"--api-key\", # the key\n \"abc\", '-v']\npassword = 12345\n\
            headers = [{ name = \"X-Api-Key\", value = 'abc' }]\n# token = \"abc\"\n";
        let mut removed = Vec::new();
        assert_eq!(
            toml(text, &mut removed).unwrap(),
            "model = \"gpt\"\nmodel_auto_compact_token_limit = 100\n\
            [mcp_servers.x]\nbearer_token_env_var = \"X_TOKEN\"\nurl = \"https://a?api_key=<removed>\"\n\
            env = { API_KEY = \"\", LANG = 'ko' }\n\"Authorization\" = \"\"\n\
            args = [\"--api-key\", # the key\n \"\", '-v']\npassword = \"\"\n\
            headers = [{ name = \"X-Api-Key\", value = \"\" }]\n# token = \"<removed>\"\n"
        );
        removed.sort();
        assert_eq!(
            removed,
            [
                "#",
                "mcp_servers.x.Authorization",
                "mcp_servers.x.args",
                "mcp_servers.x.env.API_KEY",
                "mcp_servers.x.headers.X-Api-Key",
                "mcp_servers.x.password",
                "mcp_servers.x.url",
            ]
        );
    }
}
