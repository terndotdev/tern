//! A thread's projection payload, `OrchestrationV2AppThreadJson`, as the decider reads and changes
//! it.
//!
//! Commands change a thread as upstream's decider does, by copying the decoded thread and setting
//! fields, and upstream encodes the result with its schema. So Rust keeps the stored payload as a
//! map, changes keys in it, and writes the schema's fields back in the schema's order: optional
//! fields only when set, defaulted ones always. Nested values are kept as stored, which is how
//! upstream's encoder wrote them under the pinned ledger. `tern-server-projection` reads and
//! writes the row it sits in.

use serde_json::{Map, Value};

use crate::shell::schemas::opens;
use crate::shell::thread::exact_json;
use tern_server_wire::time::parse_millis;

#[derive(Clone, Copy)]
enum Presence {
    Required,
    /// `withDecodingDefault(null)`: a missing key reads as `null`.
    Defaulted,
    Optional,
}

use Presence::{Defaulted, Optional, Required};

/// `OrchestrationV2AppThread`'s fields in order (`OrchestrationV2CreationFields` first).
const FIELDS: &[(&str, Presence)] = &[
    ("createdBy", Required),
    ("creationSource", Required),
    ("id", Required),
    ("projectId", Required),
    ("title", Required),
    ("providerInstanceId", Required),
    ("modelSelection", Required),
    ("runtimeMode", Required),
    ("interactionMode", Required),
    ("branch", Required),
    ("worktreePath", Required),
    ("linkedPullRequest", Optional),
    ("pullRequests", Optional),
    ("branchPullRequest", Optional),
    ("issues", Optional),
    ("activeProviderThreadId", Required),
    ("historyOrigin", Optional),
    ("linkOrigin", Optional),
    ("delegatedFrom", Optional),
    ("workflowRun", Optional),
    ("lineage", Required),
    ("forkedFrom", Required),
    ("createdAt", Required),
    ("updatedAt", Required),
    ("archivedAt", Required),
    ("settledOverride", Defaulted),
    ("settledAt", Defaulted),
    ("unsettledAt", Optional),
    ("snoozedUntil", Optional),
    ("snoozedAt", Optional),
    ("lastSnoozeWakeAt", Optional),
    ("limitRecovery", Optional),
    ("guestShare", Optional),
    ("pinnedAt", Optional),
    ("autoSettleDisabledAt", Optional),
    ("pinOrderKey", Optional),
    ("activeOrderKey", Optional),
    ("tags", Optional),
    ("toolOverrides", Optional),
    ("lastVisitedAt", Defaulted),
    ("opens", Optional),
    ("titleRegeneration", Optional),
    ("lastTitleRegeneration", Optional),
    ("titleRenamed", Optional),
    ("rollbackRequestId", Optional),
    ("rollbackFailure", Optional),
    ("rollbackUnrestored", Optional),
    ("deletedAt", Required),
];

/// `OrchestrationV2AppThread`'s field names in order.
pub fn field_order() -> impl Iterator<Item = &'static str> {
    FIELDS.iter().map(|(key, _)| *key)
}

/// A decoded thread: its fields by key, as the decider reads and sets them.
#[derive(Debug, Clone, PartialEq)]
pub struct Thread(pub Map<String, Value>);

/// Why a stored thread is not changed in Rust: its payload is not one upstream's encoder wrote
/// under the pinned ledger, so Rust could not write it back the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable;

impl Thread {
    /// Decodes a stored payload, as `decodeThreadPayload` does with what Rust ports.
    pub fn decode(payload: &str) -> Result<Self, Unreadable> {
        let value = exact_json(payload).map_err(|_| Unreadable)?;
        let Value::Object(object) = value else {
            return Err(Unreadable);
        };
        let thread = Self(object);
        // Every required field is there, so encoding cannot fail later.
        thread.encode()?;
        Ok(thread)
    }

    /// The payload upstream's encoder writes for this thread.
    pub fn encode(&self) -> Result<Map<String, Value>, Unreadable> {
        let mut out = Map::new();
        for (key, presence) in FIELDS {
            match (self.0.get(*key), presence) {
                (Some(value), _) if *key == "opens" => {
                    out.insert((*key).to_owned(), opens(value));
                }
                (Some(value), _) => {
                    out.insert((*key).to_owned(), value.clone());
                }
                (None, Defaulted) => {
                    out.insert((*key).to_owned(), Value::Null);
                }
                (None, Optional) => {}
                (None, Required) => return Err(Unreadable),
            }
        }
        Ok(out)
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str)
    }

    /// `thread.key != null`: set and not `null`.
    pub fn has(&self, key: &str) -> bool {
        self.0.get(key).is_some_and(|value| !value.is_null())
    }

    pub fn id(&self) -> &str {
        self.text("id").unwrap_or_default()
    }

    pub fn provider_instance_id(&self) -> Option<&str> {
        self.text("providerInstanceId")
    }

    pub fn set(&mut self, key: &str, value: Value) {
        self.0.insert(key.to_owned(), value);
    }

    pub fn remove(&mut self, key: &str) {
        self.0.shift_remove(key);
    }

    /// A time field as milliseconds, when set.
    pub fn millis(&self, key: &str) -> Option<i64> {
        self.text(key).and_then(parse_millis)
    }

    pub fn deleted(&self) -> bool {
        self.has("deletedAt")
    }

    pub fn archived(&self) -> bool {
        self.has("archivedAt")
    }

    pub fn settled_override(&self) -> Option<&str> {
        self.text("settledOverride")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;

    #[test]
    fn fields_set_by_a_command_go_where_the_schema_puts_them() {
        let mut thread = Thread::decode(STORED).unwrap();
        // Set last, as a decider's spread would.
        thread.set("titleRegeneration", Value::Null);
        thread.set("guestShare", Value::Null);
        thread.set(
            "archivedAt",
            Value::String("2026-12-02T08:00:00.000Z".into()),
        );
        let encoded = Value::Object(thread.encode().unwrap()).to_string();
        let keys: Vec<&str> = encoded
            .split("\"")
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|pair| pair[1].starts_with(':'))
            .map(|pair| pair[0])
            .collect();
        let at = |key: &str| keys.iter().position(|candidate| *candidate == key).unwrap();
        assert!(at("snoozedAt") < at("guestShare"));
        assert!(at("guestShare") < at("lastVisitedAt"));
        assert!(at("lastVisitedAt") < at("titleRegeneration"));
        assert!(at("titleRegeneration") < at("deletedAt"));
    }

    #[test]
    fn missing_defaulted_fields_are_written_as_null() {
        let stored = STORED.replace(r#""settledOverride":null,"settledAt":null,"#, "");
        let encoded = Thread::decode(&stored).unwrap().encode().unwrap();
        assert_eq!(encoded["settledOverride"], Value::Null);
        assert_eq!(encoded["settledAt"], Value::Null);
    }

    #[test]
    fn a_payload_serde_would_print_otherwise_is_not_changed() {
        let stored = STORED.replace(r#""title":"One""#, r#""title":"\u004fne""#);
        assert_eq!(Thread::decode(&stored), Err(Unreadable));
    }
}
