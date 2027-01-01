//! Credentials in settings, which upstream keeps in its secret store rather than in
//! `settings.json` (`settingsSecrets.ts`, `mcpServerSecrets.ts`, and the secret halves of
//! `serverSettings.ts`):
//!
//! - **Stored.** A credential field holds `SECRET_REDACTED` in the file and its value in
//!   `userdata/secrets/<name>.bin`; a sensitive provider environment variable holds `""` with
//!   `valueRedacted`, and a sensitive MCP server variable the same. A secret reference
//!   (`{provider, reference}`) stays in the file as it is: a secret provider resolves it, in
//!   the bridge.
//! - **For the bridge**, the settings carry the stored values again (`materialize`), as
//!   upstream's services read them.
//! - **For clients**, every sensitive value is blank and marked as saved (`redact`), and a
//!   reference reads as a saved secret, since tern does not announce
//!   `settingsSecretReferences`.
//! - **Writes** move each new value into the store and drop the ones no row claims any more
//!   (`persist`), and a file holding a value inline has it moved when read (`move_inline`).
//!
//! Which fields hold credentials is recorded from upstream's schemas
//! (`baseline/settings-secrets.json`).
//!
//! Beside them are the rules for the numbers a user can set ([`limits`]) and for how much the
//! server does by itself ([`background_activity`]), which need no disk either.

pub mod background_activity;
pub mod limits;

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use tern_server_wire::encoding::base64url_encode;
use tern_server_wire::schema::js_trim;

/// `SECRET_REDACTED`: what a stored credential field holds in the file and on the wire.
pub const SECRET_REDACTED: &str = "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}";

const TABLE: &str = include_str!("baseline/settings-secrets.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Table {
    provider_config: HashMap<String, Vec<String>>,
    source_control_hosts: HashMap<String, Vec<String>>,
    usage_limit_sources: Vec<String>,
    text_generators: Vec<String>,
    cloud_speech_credentials: Vec<String>,
    eas_device_hosts: Vec<String>,
    simlock_device_hosts: Vec<String>,
    secret_provider_kinds: Vec<String>,
}

fn table() -> &'static Table {
    static TABLE_ONCE: OnceLock<Table> = OnceLock::new();
    #[expect(
        clippy::expect_used,
        reason = "bundled_secret_fields_decode checks this exact included JSON against the same type"
    )]
    let table = TABLE_ONCE
        .get_or_init(|| serde_json::from_str(TABLE).expect("the recorded secret fields read"));
    table
}

fn encode(text: &str) -> String {
    base64url_encode(text.as_bytes())
}

/// `isSecretReference`.
pub fn is_reference(value: &Value) -> bool {
    value.get("provider").is_some_and(Value::is_string)
        && value.get("reference").is_some_and(Value::is_string)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Field,
    Environment,
}

/// One credential slot (`SettingsSecret`).
#[derive(Clone, Debug)]
pub struct Secret {
    pub name: String,
    pub kind: Kind,
    pub value: String,
    pub redacted: bool,
    pub sensitive: bool,
    pub provider_instance_id: Option<String>,
    pub environment_variable: Option<String>,
}

/// What a mapping makes of a slot.
pub struct Mapped {
    pub value: String,
    pub redacted: bool,
}

fn keep(secret: &Secret) -> Mapped {
    Mapped {
        value: secret.value.clone(),
        redacted: secret.redacted,
    }
}

/// `readSecretFieldValues`: a field's values, per server host for a keyed field.
fn read_values(value: &Value) -> Vec<(Option<String>, String)> {
    match value {
        Value::String(text) => vec![(None, text.clone())],
        value if is_reference(value) => Vec::new(),
        Value::Object(hosts) => hosts
            .iter()
            .filter_map(|(host, entry)| {
                entry
                    .as_str()
                    .map(|entry| (Some(js_trim(host).to_lowercase()), entry.to_owned()))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `writeSecretFieldValues`.
fn write_values(original: &Value, values: Vec<(Option<String>, String)>) -> Value {
    match original {
        Value::String(_) => json!(
            values
                .into_iter()
                .next()
                .map(|(_, value)| value)
                .unwrap_or_default()
        ),
        original if is_reference(original) => original.clone(),
        _ => {
            let mut written = Map::new();
            if let Value::Object(hosts) = original {
                for (host, entry) in hosts {
                    if is_reference(entry) {
                        written.insert(js_trim(host).to_lowercase(), entry.clone());
                    }
                }
            }
            for (host, value) in values {
                written.insert(host.unwrap_or_default(), json!(value));
            }
            Value::Object(written)
        }
    }
}

type SlotName<'a> = &'a dyn Fn(&str, Option<&str>) -> String;

/// Visits one group of secret fields with its slot names.
type GroupVisitor<'a> = dyn FnMut(&mut Map<String, Value>, &[String], SlotName<'_>) + 'a;

/// `mapFields` of `mapSettingsSecrets`.
fn map_fields(
    fields: &mut Map<String, Value>,
    secret_fields: &[String],
    name: SlotName<'_>,
    map: &mut dyn FnMut(&Secret) -> Mapped,
) {
    for field in secret_fields {
        let Some(value) = fields.get(field) else {
            continue;
        };
        if is_reference(value) {
            continue;
        }
        let values = read_values(value)
            .into_iter()
            .map(|(host, value)| {
                let secret = Secret {
                    name: name(field, host.as_deref()),
                    kind: Kind::Field,
                    redacted: value == SECRET_REDACTED,
                    value,
                    sensitive: true,
                    provider_instance_id: None,
                    environment_variable: None,
                };
                let mapped = map(&secret);
                let value = if mapped.redacted {
                    SECRET_REDACTED.to_owned()
                } else {
                    mapped.value
                };
                (host, value)
            })
            .collect();
        let written = write_values(value, values);
        fields.insert(field.clone(), written);
    }
}

/// `mapSettingsSecretValues`'s per-field mapping: every literal or reference a credential field
/// holds, with its slot's name.
fn map_field_values(
    fields: &mut Map<String, Value>,
    secret_fields: &[String],
    name: SlotName<'_>,
    map: &mut dyn FnMut(&Value, &str) -> Value,
) {
    let mut map_value = |value: &Value, slot: &str| {
        if value.is_string() || is_reference(value) {
            map(value, slot)
        } else {
            value.clone()
        }
    };
    for field in secret_fields {
        let Some(value) = fields.get(field) else {
            continue;
        };
        let mapped = match value {
            Value::Object(hosts) if !is_reference(value) => Value::Object(
                hosts
                    .iter()
                    .map(|(host, entry)| {
                        let slot = name(field, Some(&js_trim(host).to_lowercase()));
                        (host.clone(), map_value(entry, &slot))
                    })
                    .collect(),
            ),
            value => map_value(value, &name(field, None)),
        };
        fields.insert(field.clone(), mapped);
    }
}

/// The groups `mapSecretFieldGroups` walks, each field group with its slot names.
fn for_each_group(
    settings: &mut Map<String, Value>,
    fields: &mut GroupVisitor<'_>,
    environment: &mut dyn FnMut(&str, &mut Vec<Value>),
) {
    let table = table();
    if let Some(Value::Object(instances)) = settings.get_mut("providerInstances") {
        for (instance_id, instance) in instances.iter_mut() {
            let Some(instance) = instance.as_object_mut() else {
                continue;
            };
            let driver = instance
                .get("driver")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if let Some(Value::Object(config)) = instance.get_mut("config") {
                let secret_fields = table
                    .provider_config
                    .get(&driver)
                    .cloned()
                    .unwrap_or_default();
                let name = |field: &str, host: Option<&str>| {
                    let mut name = format!(
                        "provider-config-{}-{}-{}",
                        encode(instance_id),
                        encode(&driver),
                        encode(field)
                    );
                    if let Some(host) = host {
                        name.push('-');
                        name.push_str(&encode(host));
                    }
                    name
                };
                fields(config, &secret_fields, &name);
            }
            if let Some(Value::Array(variables)) = instance.get_mut("environment") {
                environment(instance_id, variables);
            }
        }
    }
    if let Some(Value::Object(hosts)) = settings.get_mut("sourceControlHosts") {
        for (kind, entry) in hosts.iter_mut() {
            let Some(entry) = entry.as_object_mut() else {
                continue;
            };
            let secret_fields = table
                .source_control_hosts
                .get(kind)
                .cloned()
                .unwrap_or_default();
            let name = |field: &str, host: Option<&str>| match host {
                None => format!("source-control-{}-{}", encode(kind), encode(field)),
                Some(host) => format!(
                    "source-control-{}-{}-{}",
                    encode(kind),
                    encode(field),
                    encode(&js_trim(host).to_lowercase())
                ),
            };
            fields(entry, &secret_fields, &name);
        }
    }
    let keyed = |prefix: &'static str| {
        move |id: String| {
            move |field: &str, host: Option<&str>| {
                let mut name = format!("{prefix}-{}-{}", encode(&id), encode(field));
                if let Some(host) = host {
                    name.push('-');
                    name.push_str(&encode(host));
                }
                name
            }
        }
    };
    if let Some(Value::Object(sources)) = settings.get_mut("usageLimitSources") {
        for (id, source) in sources.iter_mut() {
            let Some(source) = source.as_object_mut() else {
                continue;
            };
            let name = |field: &str, host: Option<&str>| {
                let mut name = format!("usage-limit-source-{}", encode(id));
                if field != "managementKey" || host.is_some() {
                    name.push('-');
                    name.push_str(&encode(field));
                    if let Some(host) = host {
                        name.push('-');
                        name.push_str(&encode(host));
                    }
                }
                name
            };
            fields(source, &table.usage_limit_sources, &name);
        }
    }
    if let Some(Value::Object(generators)) = settings.get_mut("textGenerators") {
        for (id, generator) in generators.iter_mut() {
            let Some(generator) = generator.as_object_mut() else {
                continue;
            };
            let name = keyed("text-generator")(id.clone());
            fields(generator, &table.text_generators, &name);
        }
    }
    for (key, prefix, secret_fields) in [
        ("easDeviceHosts", "device-host", &table.eas_device_hosts),
        (
            "simlockDeviceHosts",
            "simlock-device-host",
            &table.simlock_device_hosts,
        ),
    ] {
        if let Some(Value::Array(hosts)) = settings.get_mut(key) {
            for host in hosts.iter_mut() {
                let Some(host) = host.as_object_mut() else {
                    continue;
                };
                let id = host
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let name = keyed(prefix)(id);
                fields(host, secret_fields, &name);
            }
        }
    }
    if let Some(Value::Object(credentials)) = settings.get_mut("cloudSpeechCredentials") {
        // Named by the provider field alone, as upstream names them.
        let name = |field: &str, _host: Option<&str>| format!("voice-cloud-{field}");
        fields(credentials, &table.cloud_speech_credentials, &name);
    }
}

/// `mapSettingsSecrets`: every credential slot, fields and provider environment variables.
pub fn map_secrets(settings: &Value, map: &mut dyn FnMut(&Secret) -> Mapped) -> Value {
    let mut settings = settings.clone();
    let Some(object) = settings.as_object_mut() else {
        return settings;
    };
    let map = std::cell::RefCell::new(map);
    for_each_group(
        object,
        &mut |fields, secret_fields, name| {
            map_fields(fields, secret_fields, name, &mut **map.borrow_mut());
        },
        &mut |instance_id, variables| {
            for variable in variables.iter_mut() {
                let Some(entry) = variable.as_object_mut() else {
                    continue;
                };
                let name = entry
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let value = entry.get("value").cloned().unwrap_or(json!(""));
                let reference = (!value.is_string()).then(|| value.clone());
                let secret = Secret {
                    name: format!("provider-env-{}-{}", encode(instance_id), encode(&name)),
                    kind: Kind::Environment,
                    value: value.as_str().unwrap_or_default().to_owned(),
                    redacted: reference.is_none()
                        && entry.get("valueRedacted") == Some(&json!(true)),
                    sensitive: entry.get("sensitive") == Some(&json!(true)),
                    provider_instance_id: Some(instance_id.to_owned()),
                    environment_variable: Some(name),
                };
                let mapped = (map.borrow_mut())(&secret);
                entry.shift_remove("valueRedacted");
                if let Some(reference) = reference {
                    entry.insert("value".into(), reference);
                    continue;
                }
                entry.insert("value".into(), json!(mapped.value));
                if mapped.redacted {
                    entry.insert("valueRedacted".into(), json!(true));
                }
            }
        },
    );
    settings
}

/// `mapSettingsSecretValues`: each literal or reference a credential field holds, with its slot's
/// name. Provider environment variables are left as they are.
pub fn map_secret_values(settings: &Value, map: &mut dyn FnMut(&Value, &str) -> Value) -> Value {
    let mut settings = settings.clone();
    let Some(object) = settings.as_object_mut() else {
        return settings;
    };
    for_each_group(
        object,
        &mut |fields, secret_fields, name| map_field_values(fields, secret_fields, name, map),
        &mut |_, _| {},
    );
    settings
}

/// Where an MCP server variable sits: its owner (`env` or `project-<id>`), its kind (`env` or
/// `header`) and its secret's name.
struct McpSite {
    owner: String,
    kind: &'static str,
    secret: String,
}

/// `mcpServerSecretName`.
fn mcp_secret_name(owner: &str, server: &str, kind: &str, variable: &str) -> String {
    format!("mcp-{owner}-{}-{kind}-{}", encode(server), encode(variable))
}

/// Each MCP server variable, with its secret's name.
fn mcp_variables(settings: &mut Value, map: &mut dyn FnMut(&str, &mut Map<String, Value>)) {
    mcp_variables_with_site(settings, &mut |site, variable| map(&site.secret, variable));
}

/// Each MCP server variable, with where it sits.
fn mcp_variables_with_site(
    settings: &mut Value,
    map: &mut dyn FnMut(&McpSite, &mut Map<String, Value>),
) {
    fn entry(
        owner: &str,
        server: &str,
        entry: &mut Value,
        map: &mut dyn FnMut(&McpSite, &mut Map<String, Value>),
    ) {
        let Some(transport) = entry.get_mut("transport").and_then(Value::as_object_mut) else {
            return;
        };
        let (kind, key) = if transport.get("type").and_then(Value::as_str) == Some("stdio") {
            ("env", "env")
        } else {
            ("header", "headers")
        };
        let Some(Value::Array(variables)) = transport.get_mut(key) else {
            return;
        };
        for variable in variables.iter_mut() {
            let Some(variable) = variable.as_object_mut() else {
                continue;
            };
            let name = variable
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let site = McpSite {
                owner: owner.to_owned(),
                kind,
                secret: mcp_secret_name(owner, server, kind, name),
            };
            map(&site, variable);
        }
    }
    if let Some(Value::Object(servers)) = settings.get_mut("mcpServers") {
        for (server, value) in servers.iter_mut() {
            entry("env", server, value, map);
        }
    }
    if let Some(Value::Object(projects)) = settings.get_mut("projectSettingsOverrides") {
        for (id, overrides) in projects.iter_mut() {
            let owner = format!("project-{}", encode(id));
            if let Some(Value::Object(servers)) = overrides.get_mut("mcpServers") {
                for (server, value) in servers.iter_mut() {
                    entry(&owner, server, value, map);
                }
            }
        }
    }
}

fn flag(variable: &Map<String, Value>, key: &str) -> bool {
    variable.get(key) == Some(&json!(true))
}

fn text<'a>(variable: &'a Map<String, Value>, key: &str) -> &'a str {
    variable
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// The settings for the bridge: each saved credential filled in from the store (`read`), as
/// upstream's `materializeSettingsSecrets` hands them to its services.
pub fn materialize(settings: &Value, read: &dyn Fn(&str) -> Option<String>) -> Value {
    let mut stored: HashMap<String, String> = HashMap::new();
    let mut materialized = map_secrets(settings, &mut |secret| {
        let value = if secret.sensitive && secret.redacted {
            stored
                .entry(secret.name.clone())
                .or_insert_with(|| read(&secret.name).unwrap_or_default())
                .clone()
        } else {
            secret.value.clone()
        };
        Mapped {
            value,
            redacted: secret.sensitive && secret.kind == Kind::Environment && secret.redacted,
        }
    });
    mcp_variables(&mut materialized, &mut |name, variable| {
        // A value typed into the file wins over a stored one.
        if !flag(variable, "sensitive")
            || !flag(variable, "valueRedacted")
            || !text(variable, "value").is_empty()
        {
            return;
        }
        if let Some(value) = read(name) {
            variable.insert("value".into(), json!(value));
        }
    });
    materialized
}

/// What a client sees (`redactServerSettingsForClient` for a client without
/// `settingsSecretReferences` and HTTP usage limit sources, as tern): sensitive values blank and
/// marked as saved, references as saved secrets, MCP variables blank, other secret provider
/// kinds' configs left out, and only `cliproxy` usage limit sources.
pub fn redact(settings: &Value) -> Value {
    let redacted = map_secrets(settings, &mut |secret| {
        if secret.sensitive {
            Mapped {
                value: String::new(),
                redacted: secret.redacted || !secret.value.is_empty(),
            }
        } else {
            Mapped {
                value: secret.value.clone(),
                redacted: false,
            }
        }
    });
    let mut shown = map_secret_values(&redacted, &mut |value, _| {
        if is_reference(value) {
            json!(SECRET_REDACTED)
        } else {
            value.clone()
        }
    });
    mcp_variables(&mut shown, &mut |_, variable| {
        if !flag(variable, "sensitive") {
            variable.shift_remove("valueRedacted");
            return;
        }
        let saved = !text(variable, "value").is_empty() || flag(variable, "valueRedacted");
        variable.insert("value".into(), json!(""));
        if saved {
            variable.insert("valueRedacted".into(), json!(true));
        }
    });
    let kinds = &table().secret_provider_kinds;
    if let Some(Value::Object(providers)) = shown.get_mut("secretProviders") {
        for entry in providers.values_mut() {
            let known = entry
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|kind| kinds.iter().any(|known| known == kind));
            if !known && let Some(entry) = entry.as_object_mut() {
                entry.shift_remove("config");
            }
        }
    }
    if let Some(Value::Object(sources)) = shown.get_mut("usageLimitSources") {
        sources.retain(|_, source| source.get("kind").and_then(Value::as_str) == Some("cliproxy"));
    }
    shown
}

/// `moveInlineSettingsSecrets`: the credential fields a file holds inline, which go to the store
/// (`store`) and read as saved. `None` when there is none to move. A value that cannot be
/// stored stays inline, as upstream leaves it with a warning.
pub fn move_inline(settings: &Value, store: &mut dyn FnMut(&str, &str) -> bool) -> Option<Value> {
    let mut moved = HashSet::new();
    map_secrets(settings, &mut |secret| {
        if secret.kind == Kind::Field && !secret.redacted && !secret.value.is_empty() {
            if store(&secret.name, &secret.value) {
                moved.insert(secret.name.clone());
            } else {
                tracing::warn!("failed to move a settings secret into the secret store");
            }
        }
        keep(secret)
    });
    if moved.is_empty() {
        return None;
    }
    Some(map_secrets(settings, &mut |secret| {
        if moved.contains(&secret.name) {
            Mapped {
                value: String::new(),
                redacted: true,
            }
        } else {
            keep(secret)
        }
    }))
}

/// One change `persist` makes to the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Write {
        name: String,
        value: String,
    },
    /// Copies what `from` holds to `name`, as an MCP server renamed keeps its secrets.
    Copy {
        name: String,
        from: String,
    },
    Remove {
        name: String,
    },
}

impl Change {
    pub fn name(&self) -> &str {
        match self {
            Self::Write { name, .. } | Self::Copy { name, .. } | Self::Remove { name } => name,
        }
    }
}

/// `withEchoedSecretReferences`: a client shown a reference as a saved secret sends the marker
/// back, which keeps the reference.
fn with_echoed_references(current: &Value, next: &Value) -> Value {
    let mut references: HashMap<String, Value> = HashMap::new();
    map_secret_values(current, &mut |value, name| {
        if is_reference(value) {
            references.insert(name.to_owned(), value.clone());
        }
        value.clone()
    });
    if references.is_empty() {
        return next.clone();
    }
    map_secret_values(next, &mut |value, name| {
        if value == SECRET_REDACTED {
            references
                .get(name)
                .cloned()
                .unwrap_or_else(|| value.clone())
        } else {
            value.clone()
        }
    })
}

/// A URL as two spellings of one address share it, without a trailing slash on the path.
fn destination(url: &Value) -> Value {
    let Some(text) = url.as_str() else {
        return url.clone();
    };
    match url::Url::parse(text) {
        Ok(mut parsed) => {
            let path = parsed.path().trim_end_matches('/').to_owned();
            parsed.set_path(&path);
            json!(parsed.as_str())
        }
        Err(_) => url.clone(),
    }
}

/// `withoutRedirectedSecrets`: a kept secret is cleared when the address it is sent to changed,
/// for the slots that name one (usage limit sources, text generators, Simlock hosts). OpenCode's
/// server is one upstream also checks; tern dropped OpenCode and sends its password nowhere.
fn without_redirected(current: &Value, next: &Value) -> Value {
    let kept = |secret: &Value, saved: &Value| {
        secret == SECRET_REDACTED
            || (is_reference(secret)
                && is_reference(saved)
                && secret["provider"] == saved["provider"]
                && secret["reference"] == saved["reference"])
    };
    let rebound = |entry: &mut Value, previous: Option<&Value>, secret: &str, url: &str| {
        let Some(previous) = previous.filter(|previous| previous.is_object()) else {
            return;
        };
        let Some(fields) = entry.as_object_mut() else {
            return;
        };
        let null = Value::Null;
        let moved = destination(previous.get(url).unwrap_or(&null))
            != destination(fields.get(url).unwrap_or(&null));
        if moved
            && kept(
                fields.get(secret).unwrap_or(&null),
                previous.get(secret).unwrap_or(&null),
            )
        {
            fields.insert(secret.to_owned(), json!(""));
        }
    };
    let mut next = next.clone();
    for (key, secret, url) in [
        ("usageLimitSources", "managementKey", "url"),
        ("textGenerators", "apiKey", "baseUrl"),
    ] {
        if let Some(Value::Object(entries)) = next.get_mut(key) {
            for (id, entry) in entries.iter_mut() {
                rebound(entry, current[key].get(id), secret, url);
            }
        }
    }
    if let Some(Value::Array(hosts)) = next.get_mut("simlockDeviceHosts") {
        for host in hosts.iter_mut() {
            let previous = current["simlockDeviceHosts"]
                .as_array()
                .and_then(|hosts| hosts.iter().find(|saved| saved["id"] == host["id"]));
            rebound(host, previous, "agentToken", "gatewayUrl");
        }
    }
    next
}

/// `persistSettingsSecrets` for a write from `current` to `next`: the settings to store, with
/// each new value moved out, and the store changes that go with them. A row a write leaves
/// redacted keeps its stored secret, a cleared or no longer sensitive row drops it, and so does a
/// slot no row names any more. MCP server variables are planned apart, by [`persist_mcp`].
pub fn persist(current: &Value, next: &Value) -> (Value, Vec<Change>) {
    let next = without_redirected(current, &with_echoed_references(current, next));
    let mut previous: Vec<Secret> = Vec::new();
    let mut inline_values: HashMap<String, String> = HashMap::new();
    map_secrets(current, &mut |secret| {
        if secret.sensitive {
            previous.push(secret.clone());
            if !secret.redacted && !secret.value.is_empty() {
                inline_values.insert(secret.name.clone(), secret.value.clone());
            }
        }
        keep(secret)
    });
    let mut changes: Vec<Change> = Vec::new();
    let mut next_names = HashSet::new();
    let mut kept_names = HashSet::new();
    let mut written_names = HashSet::new();
    let mut inline_writes: Vec<(String, Change)> = Vec::new();
    let settings = map_secrets(&next, &mut |secret| {
        if !secret.sensitive {
            changes.push(Change::Remove {
                name: secret.name.clone(),
            });
            return Mapped {
                value: secret.value.clone(),
                redacted: false,
            };
        }
        if secret.redacted {
            kept_names.insert(secret.name.clone());
            next_names.insert(secret.name.clone());
            if let Some(value) = inline_values.get(&secret.name)
                && !inline_writes.iter().any(|(name, _)| name == &secret.name)
            {
                inline_writes.push((
                    secret.name.clone(),
                    Change::Write {
                        name: secret.name.clone(),
                        value: value.clone(),
                    },
                ));
            }
            return Mapped {
                value: String::new(),
                redacted: true,
            };
        }
        if secret.value.is_empty() {
            changes.push(Change::Remove {
                name: secret.name.clone(),
            });
            return Mapped {
                value: String::new(),
                redacted: false,
            };
        }
        next_names.insert(secret.name.clone());
        written_names.insert(secret.name.clone());
        changes.push(Change::Write {
            name: secret.name.clone(),
            value: secret.value.clone(),
        });
        Mapped {
            value: String::new(),
            redacted: true,
        }
    });
    for (name, change) in inline_writes {
        if !written_names.contains(&name) {
            changes.push(change);
        }
    }
    for secret in &previous {
        if next_names.contains(&secret.name)
            || changes.iter().any(|change| change.name() == secret.name)
        {
            continue;
        }
        changes.push(Change::Remove {
            name: secret.name.clone(),
        });
    }
    // A redacted row still claims its stored secret, so a duplicate row must not remove it.
    changes.retain(|change| {
        matches!(change, Change::Write { .. }) || !kept_names.contains(change.name())
    });
    (settings, changes)
}

/// `planMcpServerSecrets` for a write from `current` to `next`: the settings to store, and the
/// store changes that go with them. A sensitive variable with a typed value has it moved to the
/// store; one sent back redacted keeps its secret, moved when `storedAs` names where it was before
/// a rename, or taken from a value typed into the file by hand; one cleared or no longer sensitive
/// drops it, and so does a variable no server names any more.
pub fn persist_mcp(current: &Value, next: &Value) -> (Value, Vec<Change>) {
    let mut stored: HashMap<String, (String, bool)> = HashMap::new();
    let mut current = current.clone();
    mcp_variables(&mut current, &mut |name, variable| {
        if flag(variable, "sensitive") {
            stored.insert(
                name.to_owned(),
                (
                    text(variable, "value").to_owned(),
                    flag(variable, "valueRedacted"),
                ),
            );
        }
    });
    let mut changes = Vec::new();
    let mut kept = HashSet::new();
    let mut settings = next.clone();
    mcp_variables_with_site(&mut settings, &mut |site, variable| {
        let stored_as = variable.shift_remove("storedAs");
        let redacted = flag(variable, "valueRedacted");
        variable.shift_remove("valueRedacted");
        if !flag(variable, "sensitive") {
            return;
        }
        let value = text(variable, "value").to_owned();
        if !value.is_empty() {
            kept.insert(site.secret.clone());
            changes.push(Change::Write {
                name: site.secret.clone(),
                value,
            });
            variable.insert("value".into(), json!(""));
            variable.insert("valueRedacted".into(), json!(true));
            return;
        }
        if !redacted {
            return;
        }
        let from = match &stored_as {
            Some(stored_as) => mcp_secret_name(
                &site.owner,
                stored_as["server"].as_str().unwrap_or_default(),
                site.kind,
                stored_as["variable"].as_str().unwrap_or_default(),
            ),
            None => site.secret.clone(),
        };
        let Some((previous, previous_redacted)) = stored.get(&from) else {
            return;
        };
        kept.insert(site.secret.clone());
        if !previous_redacted && !previous.is_empty() {
            changes.push(Change::Write {
                name: site.secret.clone(),
                value: previous.clone(),
            });
        } else if from != site.secret {
            changes.push(Change::Copy {
                name: site.secret.clone(),
                from,
            });
        }
        variable.insert("valueRedacted".into(), json!(true));
    });
    let mut gone: Vec<&String> = stored.keys().filter(|name| !kept.contains(*name)).collect();
    gone.sort();
    changes.extend(
        gone.into_iter()
            .map(|name| Change::Remove { name: name.clone() }),
    );
    (settings, changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instance(environment: Value) -> Value {
        json!({ "providerInstances": { "claude_work": {
            "driver": "claudeAgent", "environment": environment,
        } } })
    }

    #[test]
    fn a_sensitive_variable_moves_to_the_store_and_reads_back_for_the_bridge() {
        let current = instance(json!([]));
        let typed = instance(json!([
            { "name": "API_KEY", "value": "sk-1", "sensitive": true },
            { "name": "MODE", "value": "fast", "sensitive": false },
        ]));
        let (stored, changes) = persist(&current, &typed);
        let name = format!(
            "provider-env-{}-{}",
            encode("claude_work"),
            encode("API_KEY")
        );
        assert_eq!(
            stored["providerInstances"]["claude_work"]["environment"],
            json!([
                { "name": "API_KEY", "value": "", "sensitive": true, "valueRedacted": true },
                { "name": "MODE", "value": "fast", "sensitive": false },
            ])
        );
        assert!(changes.contains(&Change::Write {
            name: name.clone(),
            value: "sk-1".into()
        }));

        let read = |slot: &str| (slot == name).then(|| "sk-1".to_owned());
        let bridge = materialize(&stored, &read);
        assert_eq!(
            bridge["providerInstances"]["claude_work"]["environment"][0]["value"],
            json!("sk-1")
        );
        let client = redact(&materialize(&stored, &read));
        assert_eq!(
            client["providerInstances"]["claude_work"]["environment"][0],
            json!({ "name": "API_KEY", "value": "", "sensitive": true, "valueRedacted": true })
        );

        // Sent back as the client saw it, the secret stays; cleared, it goes.
        let (_, changes) = persist(&stored, &client);
        assert!(changes.iter().all(|change| change.name() != name));
        let (_, changes) = persist(&stored, &instance(json!([])));
        assert_eq!(changes, vec![Change::Remove { name }]);
    }

    #[test]
    fn credential_fields_are_named_by_slot_and_hidden_from_clients() {
        let settings = json!({
            "providerInstances": { "ag": { "driver": "antigravity", "config": { "apiKey": "k" } } },
            "sourceControlHosts": { "github": { "tokens": { " GitHub.Example ": "t", "ref.example": { "provider": "op", "reference": "op://x" } } } },
            "usageLimitSources": { "s": { "kind": "http", "managementKey": "m" } },
        });
        let mut names = Vec::new();
        map_secrets(&settings, &mut |secret| {
            names.push(secret.name.clone());
            keep(secret)
        });
        assert_eq!(
            names,
            vec![
                format!(
                    "provider-config-{}-{}-{}",
                    encode("ag"),
                    encode("antigravity"),
                    encode("apiKey")
                ),
                format!(
                    "source-control-{}-{}-{}",
                    encode("github"),
                    encode("tokens"),
                    encode("github.example")
                ),
                format!("usage-limit-source-{}", encode("s")),
            ]
        );
        let moved = move_inline(&settings, &mut |_, _| true).unwrap();
        assert_eq!(
            moved["providerInstances"]["ag"]["config"]["apiKey"],
            json!(SECRET_REDACTED)
        );
        assert_eq!(
            moved["sourceControlHosts"]["github"]["tokens"],
            json!({ "ref.example": { "provider": "op", "reference": "op://x" }, "github.example": SECRET_REDACTED })
        );
        let client = redact(&settings);
        assert_eq!(
            client["providerInstances"]["ag"]["config"]["apiKey"],
            json!(SECRET_REDACTED)
        );
        assert_eq!(
            client["sourceControlHosts"]["github"]["tokens"]["ref.example"],
            json!(SECRET_REDACTED)
        );
        // Only `cliproxy` sources reach a client that does not read HTTP ones.
        assert_eq!(client["usageLimitSources"], json!({}));
    }
}

#[test]
fn bundled_secret_fields_decode() {
    serde_json::from_str::<Table>(TABLE).unwrap();
}
