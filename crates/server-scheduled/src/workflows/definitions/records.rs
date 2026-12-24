//! What the database keeps of definitions, in upstream's `workflow_store` under keys of tern's own:
//! who saved each draft, and every version a person approved, whole.
//!
//! - An approved version never changes, and its number is never used again, also once the
//!   definition was removed, so a schedule that names one starts what was approved or nothing.
//! - A version is read only while its content still has the hash that was approved.

use rusqlite::{OptionalExtension, Transaction, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{compiled, format, workflow_of};
use crate::workflows::engine::Template;
use crate::workflows::store::{Json, StoreError};

/// The format this version writes and reads, kept beside each record.
const FORMAT: u64 = 1;

/// What the keys of definitions start with; the name follows, then the version for one that was
/// approved.
const KEYS: &str = "tern/definitions/";

/// What is known of a definition besides its file and its approved versions.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    /// The draft tern saved last. The file can have been edited by hand since.
    pub draft: Option<Saved>,
    /// The number of the version approved last, however long ago it was removed.
    pub last_version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Saved {
    pub hash: String,
    /// Who saved it, as [`super::author`] writes them.
    pub by: Value,
    pub at: String,
}

/// A version a person approved.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approved {
    pub version: u32,
    pub hash: String,
    pub definition: Value,
    /// The person, as [`super::author`] writes them.
    pub by: Value,
    pub at: String,
}

impl Approved {
    pub fn template(&self, name: &str) -> Result<Template, StoreError> {
        let workflow = workflow_of(name);
        template(&workflow, self.version, &self.hash, &self.definition).map_err(|why| {
            StoreError::Unreadable(format!("version {} of {workflow} {why}", self.version))
        })
    }
}

/// The template of the `definition` that was approved as `hash`. `Err` says why it is none.
pub(super) fn template(
    workflow: &str,
    version: u32,
    hash: &str,
    definition: &Value,
) -> Result<Template, String> {
    if format::hash(definition) != hash {
        return Err("is not as it was approved".to_owned());
    }
    let read = format::read(definition.clone());
    let read = read.map_err(|why| format!("cannot be used: {why}"))?;
    Ok(compiled(workflow, version, read))
}

fn version_key(name: &str, version: u32) -> String {
    format!("{KEYS}{name}/{version}")
}

fn parsed<T: DeserializeOwned>(key: &str, Json(mut kept): Json) -> Result<T, StoreError> {
    if kept["format"].as_u64() != Some(FORMAT) {
        return Err(StoreError::Unreadable(format!(
            "{key} is in format {}",
            kept["format"]
        )));
    }
    serde_json::from_value(kept["kept"].take())
        .map_err(|error| StoreError::Unreadable(format!("{key} does not parse: {error}")))
}

fn read<T: DeserializeOwned>(
    transaction: &Transaction<'_>,
    key: &str,
) -> Result<Option<T>, StoreError> {
    let kept: Option<Json> = transaction
        .prepare_cached("SELECT value_json FROM workflow_store WHERE key = ?1")?
        .query_row([key], |row| row.get(0))
        .optional()?;
    kept.map(|kept| parsed(key, kept)).transpose()
}

fn write(
    transaction: &Transaction<'_>,
    key: &str,
    kept: &impl Serialize,
    at: &str,
) -> Result<(), StoreError> {
    transaction
        .prepare_cached(
            "INSERT INTO workflow_store (key, value_json, updated_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT (key) DO UPDATE \
             SET value_json = excluded.value_json, updated_at = excluded.updated_at",
        )?
        .execute(params![
            key,
            json!({ "format": FORMAT, "kept": kept }).to_string(),
            at
        ])?;
    Ok(())
}

pub fn record(transaction: &Transaction<'_>, name: &str) -> Result<Record, StoreError> {
    Ok(read(transaction, &format!("{KEYS}{name}"))?.unwrap_or_default())
}

pub fn set_record(
    transaction: &Transaction<'_>,
    name: &str,
    record: &Record,
    at: &str,
) -> Result<(), StoreError> {
    write(transaction, &format!("{KEYS}{name}"), record, at)
}

pub fn version(
    transaction: &Transaction<'_>,
    name: &str,
    version: u32,
) -> Result<Option<Approved>, StoreError> {
    read(transaction, &version_key(name, version))
}

pub fn add_version(
    transaction: &Transaction<'_>,
    name: &str,
    approved: &Approved,
) -> Result<(), StoreError> {
    let key = version_key(name, approved.version);
    write(transaction, &key, approved, &approved.at)
}

/// The name of a definition with a version of it, or why that cannot be read.
pub type Named = (String, Result<Approved, StoreError>);

/// Every approved version, by name and then by number.
pub fn versions(transaction: &Transaction<'_>) -> Result<Vec<Named>, StoreError> {
    let kept: Vec<(String, rusqlite::Result<Json>)> = transaction
        .prepare_cached(&format!(
            "SELECT key, value_json FROM workflow_store WHERE key GLOB '{KEYS}*/*'"
        ))?
        .query_map([], |row| Ok((row.get(0)?, row.get(1))))?
        .collect::<rusqlite::Result<_>>()?;
    let mut versions = Vec::new();
    for (key, kept) in kept {
        let rest = key.strip_prefix(KEYS).unwrap_or_default();
        let Some((name, version)) = rest.split_once('/') else {
            continue;
        };
        let approved = kept.map_err(StoreError::from);
        let approved = approved.and_then(|kept| parsed::<Approved>(&key, kept));
        let version: u32 = version.parse().unwrap_or_default();
        versions.push((name.to_owned(), version, approved));
    }
    versions.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    let versions = versions.into_iter();
    Ok(versions
        .map(|(name, _, approved)| (name, approved))
        .collect())
}

/// Takes back every approval of the definition, and forgets its draft.
pub fn forget(transaction: &Transaction<'_>, name: &str, at: &str) -> Result<(), StoreError> {
    let left = Record {
        draft: None,
        ..record(transaction, name)?
    };
    // Written also when nothing is left to keep, so the records' revision goes up and whoever
    // follows the definitions sees that the file is gone.
    set_record(transaction, name, &left, at)?;
    transaction
        .prepare_cached("DELETE FROM workflow_store WHERE key GLOB ?1 || '/*'")?
        .execute([format!("{KEYS}{name}")])?;
    if left.last_version == 0 {
        transaction
            .prepare_cached("DELETE FROM workflow_store WHERE key = ?1")?
            .execute([format!("{KEYS}{name}")])?;
    }
    Ok(())
}
