//! Codex shadow instances belong to the server. The ledger owns both their
//! lifetime and their retry keys. Only the public rows enter a settings
//! snapshot, so even an older server reading settings.json sees no private data.

use super::{Mutation, Settings, read};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tern_server_wire::encoding::sha256_hex;
use uuid::Uuid;

// The ledger and the homes rest on Unix file ownership, modes and
// descriptor-relative opens. Windows has no such checks in tern yet, so its
// build keeps the rows' format and refuses to create or open a shadow (#1219).
#[cfg(unix)]
mod home;
#[cfg(unix)]
mod ledger;
#[cfg(windows)]
mod unsupported;
pub use home::CodexShadowHome;
#[cfg(windows)]
use unsupported::{home, ledger};
#[cfg(test)]
mod tests;

const PREFIX: &str = "codex_shadow_";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    id: String,
    intent: String,
    // A removed instance reserves both identifiers, but forgets its label.
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    home: Option<home::Binding>,
}

fn valid_uuid(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|id| {
        id.get_variant() == uuid::Variant::RFC4122
            && id.get_version_num() == 4
            && id.to_string() == value
    })
}

pub(super) fn reserved(id: &str) -> bool {
    id.strip_prefix(PREFIX).is_some_and(valid_uuid)
}

fn shadow(entry: &Value) -> bool {
    entry["driver"] == "codex" && entry["config"]["setupMode"] == "shadow"
}

pub(super) fn conflict() -> Value {
    json!({"_tag":"ProviderInstanceConflict"})
}

// Only a standalone removal may touch a server-issued ID. In particular,
// an echoed entry or usage confirmation cannot materialize a second copy.
pub(super) fn check_mutation(mutation: &Mutation) -> Result<Option<&str>, Value> {
    match mutation {
        Mutation::Create {
            instance_id,
            instance,
        }
        | Mutation::Upsert {
            instance_id,
            instance,
        } if reserved(instance_id) || shadow(instance) => Err(conflict()),
        Mutation::AllowUsageAccessIfUnchanged { instance_id, .. } if reserved(instance_id) => {
            Err(conflict())
        }
        Mutation::Remove { instance_id } if reserved(instance_id) => Ok(Some(instance_id)),
        _ => Ok(None),
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && name.trim() == name
        && !name.chars().any(char::is_control)
}

fn project(settings: &mut Value, rows: &[Row]) {
    let Some(instances) = settings["providerInstances"].as_object_mut() else {
        return;
    };
    // Settings supplied on disk cannot impersonate a server-owned instance.
    instances.retain(|id, entry| !reserved(id) && !shadow(entry));
    for row in rows {
        if let Some(name) = &row.name {
            instances.insert(
                row.id.clone(),
                json!({
                    "driver":"codex","displayName":name,"enabled":true,
                    "config":{"setupMode":"shadow"}
                }),
            );
        }
    }
}

impl Settings {
    pub(super) fn project_shadows(&self, settings: &mut Value) {
        let rows = ledger::load(&self.path).unwrap_or_default();
        project(settings, &rows);
    }

    /// Create one server-owned Codex instance per creation intent. The caller
    /// must check providers:manage on every attempt, including retries. The UUID
    /// is a deduplication key and grants no access. No CLI or home is opened.
    pub async fn create_codex_shadow(
        &self,
        display_name: &str,
        idempotency_key: &str,
    ) -> Result<String, Value> {
        if !valid_name(display_name) || !valid_uuid(idempotency_key) {
            return Err(conflict());
        }
        let _writing = self.writing.lock().await;
        let _commit = self.lock_commit()?;
        let file = read(&self.path).map_err(|_| conflict())?;
        let intent = sha256_hex(idempotency_key.as_bytes());
        self.change_shadows(&file, true, |rows| {
            if let Some(row) = rows.iter().find(|row| row.intent == intent) {
                if row.name.as_deref() != Some(display_name) {
                    return Err(conflict());
                }
                return Ok((row.id.clone(), false));
            }
            let id = format!("{PREFIX}{}", Uuid::new_v4());
            if rows.iter().any(|row| row.id == id) {
                return Err(conflict());
            }
            rows.push(Row {
                id: id.clone(),
                intent,
                name: Some(display_name.to_owned()),
                home: None,
            });
            Ok((id, true))
        })
    }

    pub(super) fn remove_shadow(
        &self,
        file: &Map<String, Value>,
        id: &str,
    ) -> Result<Value, Value> {
        self.change_shadows(file, false, |rows| {
            let row = rows
                .iter_mut()
                .find(|row| row.id == id)
                .ok_or_else(conflict)?;
            Ok(((), row.name.take().is_some()))
        })?;
        Ok(self.current())
    }

    // Both callers hold writing and commit, as for any other settings change.
    fn change_shadows<T>(
        &self,
        file: &Map<String, Value>,
        create: bool,
        change: impl FnOnce(&mut Vec<Row>) -> Result<(T, bool), Value>,
    ) -> Result<T, Value> {
        let mut settings = self.file_settings(file);
        let instances = settings["providerInstances"]
            .as_object()
            .ok_or_else(conflict)?;
        if instances
            .iter()
            .any(|(id, entry)| reserved(id) || shadow(entry))
        {
            return Err(conflict());
        }
        // A running server may still know about rows after the entire
        // directory disappeared. Do not initialize over that evidence.
        let initialize = create
            && !self.current()["providerInstances"]
                .as_object()
                .is_some_and(|entries| entries.keys().any(|id| reserved(id)));
        let directory = ledger::lock(&self.path, initialize).map_err(|_| conflict())?;
        let mut rows = ledger::read(&directory).map_err(|_| conflict())?;
        let (answer, changed) = change(&mut rows)?;
        if changed {
            ledger::save(&self.path, &rows, &directory).map_err(|_| conflict())?;
        }
        project(&mut settings, &rows);
        self.publish(settings);
        Ok(answer)
    }
}
