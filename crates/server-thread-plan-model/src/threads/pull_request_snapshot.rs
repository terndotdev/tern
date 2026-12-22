//! How a linked pull request's snapshot follows its host (`PullRequestSyncReactor.ts`): the
//! fields a summary read gives the snapshot, when two snapshots and two stacks are the same, and
//! when a link is due for another read.

use serde_json::{Map, Value, json};

use tern_server_wire::time::parse_millis;

/// `Date.parse` of an ISO time, NaN when it does not read.
pub(super) fn date_parse(text: &str) -> f64 {
    parse_millis(text).map_or(f64::NAN, |millis| millis as f64)
}

/// `SLOW_SYNC_INTERVAL_MS`.
pub const SLOW_SYNC_INTERVAL_MS: f64 = 15.0 * 60.0 * 1_000.0;
/// `QUIET_AFTER_MS`: an open pull request nobody updated this long is read on the quiet cadence.
pub const QUIET_AFTER_MS: f64 = 30.0 * 60.0 * 1_000.0;
/// `QUIET_SYNC_INTERVAL_MS`.
pub const QUIET_SYNC_INTERVAL_MS: f64 = 5.0 * 60.0 * 1_000.0;
/// `CLOSED_FINAL_AFTER_MS`: a pull request closed this long ago is no longer swept.
pub const CLOSED_FINAL_AFTER_MS: f64 = 24.0 * 60.0 * 60.0 * 1_000.0;
/// `FAILED_READ_BACKOFF_MS`.
pub const FAILED_READ_BACKOFF_MS: f64 = 60.0 * 1_000.0;

/// `snapshotFieldsOf`: a snapshot's fields from a summary, without `syncedAt`, in
/// `ThreadPullRequestSnapshot`'s order.
pub fn snapshot_fields(summary: &Value) -> Map<String, Value> {
    let mut fields = Map::new();
    for key in ["state", "title", "headBranch", "baseBranch"] {
        fields.insert(key.into(), summary[key].clone());
    }
    fields.insert(
        "isDraft".into(),
        json!(summary["isDraft"].as_bool().unwrap_or(false)),
    );
    fields.insert("updatedAt".into(), summary["updatedAt"].clone());
    for key in ["closedAt", "mergedAt"] {
        fields.insert(key.into(), summary.get(key).cloned().unwrap_or(Value::Null));
    }
    for key in [
        "author",
        "additions",
        "deletions",
        "changedFiles",
        "reviewDecision",
        "checksState",
        "autoMergeEnabled",
        "mergeability",
        "rebaseRequired",
    ] {
        if let Some(value) = summary.get(key) {
            fields.insert(key.into(), value.clone());
        }
    }
    fields
}

/// `withKnownMergeability`: GitHub briefly answers `unknown` after a push to the base, so an open
/// pull request that has not changed since keeps the mergeability it had.
pub fn with_known_mergeability(
    previous: Option<&Value>,
    mut fields: Map<String, Value>,
    provider: &str,
) -> Map<String, Value> {
    if provider != "github"
        || fields.get("state") != Some(&json!("open"))
        || fields.get("mergeability") != Some(&json!("unknown"))
        || previous.and_then(|p| p.get("updatedAt")) != fields.get("updatedAt")
    {
        return fields;
    }
    let known = previous
        .filter(|previous| previous["state"] == "open")
        .and_then(|previous| previous.get("mergeability"))
        .filter(|known| *known != "unknown");
    if let Some(known) = known {
        fields.insert("mergeability".into(), known.clone());
    }
    fields
}

/// `avatarIdentity`: ghe.com's avatar URLs rotate a token that says nothing about the avatar.
fn avatar_identity(avatar: Option<&Value>) -> Option<String> {
    let avatar = avatar?.as_str()?;
    let Ok(mut url) = url::Url::parse(avatar) else {
        return Some(avatar.to_owned());
    };
    let host = url.host_str().unwrap_or_default().to_owned();
    if host != "ghe.com" && !host.ends_with(".ghe.com") {
        return Some(avatar.to_owned());
    }
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| key != "token")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    if kept.is_empty() {
        url.set_query(None);
    } else {
        url.query_pairs_mut().clear().extend_pairs(kept);
    }
    Some(url.to_string())
}

/// `x ?? null` on a field.
fn or_null(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

/// `snapshotFieldsEqual`.
pub fn snapshot_fields_equal(left: &Value, right: &Value) -> bool {
    let same = |key: &str| left.get(key) == right.get(key);
    [
        "state",
        "title",
        "headBranch",
        "baseBranch",
        "isDraft",
        "updatedAt",
    ]
    .iter()
    .all(|key| same(key))
        && ["closedAt", "mergedAt", "reviewDecision", "checksState"]
            .iter()
            .all(|key| or_null(left, key) == or_null(right, key))
        && or_null(&left["author"], "login") == or_null(&right["author"], "login")
        && avatar_identity(left["author"].get("avatarUrl"))
            == avatar_identity(right["author"].get("avatarUrl"))
        && [
            "additions",
            "deletions",
            "changedFiles",
            "autoMergeEnabled",
            "mergeability",
            "rebaseRequired",
        ]
        .iter()
        .all(|key| same(key))
}

/// `stacksEqual`.
pub fn stacks_equal(left: &Value, right: &Value) -> bool {
    if left.is_null() || right.is_null() {
        return left.is_null() && right.is_null();
    }
    let same = |key: &str| left.get(key) == right.get(key);
    let layers = |stack: &Value| stack["layers"].as_array().cloned().unwrap_or_default();
    let (left_layers, right_layers) = (layers(left), layers(right));
    ["kind", "id", "number", "url", "base"]
        .iter()
        .all(|key| same(key))
        && left_layers.len() == right_layers.len()
        && left_layers.iter().zip(&right_layers).all(|(a, b)| {
            a["number"] == b["number"]
                && a["headBranch"] == b["headBranch"]
                && a["state"] == b["state"]
        })
}

/// `sameLayerNumbers`.
pub fn same_layer_numbers(left: &Value, right: &Value) -> bool {
    let numbers = |stack: &Value| -> Vec<Value> {
        stack["layers"]
            .as_array()
            .map(|layers| layers.iter().map(|layer| layer["number"].clone()).collect())
            .unwrap_or_default()
    };
    numbers(left) == numbers(right)
}

/// A link in a sweep's group: its snapshot and whether its thread is unsettled.
pub struct Entry<'a> {
    pub snapshot: &'a Value,
    pub unsettled: bool,
}

/// What the reactor remembers of a group between sweeps.
#[derive(Debug, Default, Clone)]
pub struct Memory {
    pub last_synced_at: Option<f64>,
    pub requested: bool,
    pub missing: bool,
    pub retry_stack: bool,
    /// When a failed read may be tried again, and the backoff it waited.
    pub failed: Option<(f64, f64)>,
}

/// `isDue`: whether a group of links to one pull request is read this sweep.
pub fn is_due(memory: &Memory, entries: &[Entry<'_>], now: f64) -> bool {
    if memory.failed.is_some_and(|(retry_at, _)| retry_at > now) {
        return false;
    }
    if memory.requested {
        return true;
    }
    let active: Vec<&Entry<'_>> = entries.iter().filter(|entry| entry.unsettled).collect();
    if active.is_empty() {
        return false;
    }
    let since_last = memory
        .last_synced_at
        .map_or(f64::INFINITY, |last| now - last);
    if memory.missing {
        return since_last >= SLOW_SYNC_INTERVAL_MS;
    }
    if memory.retry_stack || active.iter().any(|entry| entry.snapshot.is_null()) {
        return true;
    }
    // A merged snapshot without `mergedAt` cannot settle its thread; reread it slowly.
    let is_final = |entry: &&Entry<'_>| match entry.snapshot["state"].as_str() {
        Some("merged") => !or_null(entry.snapshot, "mergedAt").is_null(),
        Some("closed") => {
            now - date_parse(entry.snapshot["closedAt"].as_str().unwrap_or_default())
                >= CLOSED_FINAL_AFTER_MS
        }
        _ => false,
    };
    if active.iter().all(is_final) {
        return false;
    }
    let open: Vec<&&Entry<'_>> = active
        .iter()
        .filter(|entry| entry.snapshot["state"] == "open")
        .collect();
    if !open.is_empty() {
        let quiet = open.iter().all(|entry| {
            entry.snapshot["updatedAt"]
                .as_str()
                .is_some_and(|updated| now - date_parse(updated) >= QUIET_AFTER_MS)
        });
        return !quiet || since_last >= QUIET_SYNC_INTERVAL_MS;
    }
    since_last >= SLOW_SYNC_INTERVAL_MS
}

/// The backoff after a failed read: a sweep, then twice as long each time up to the slow cadence.
pub fn next_backoff(previous: Option<f64>) -> f64 {
    previous.map_or(FAILED_READ_BACKOFF_MS, |backoff| {
        (backoff * 2.0).min(SLOW_SYNC_INTERVAL_MS)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quiet_open_pull_request_waits_for_the_quiet_cadence() {
        let now = date_parse("2026-12-06T12:00:00Z");
        let snapshot = json!({ "state": "open", "updatedAt": "2026-12-06T10:00:00Z" });
        let entries = [Entry {
            snapshot: &snapshot,
            unsettled: true,
        }];
        let read_a_minute_ago = Memory {
            last_synced_at: Some(now - 60_000.0),
            ..Memory::default()
        };
        assert!(!is_due(&read_a_minute_ago, &entries, now));
        let read_long_ago = Memory {
            last_synced_at: Some(now - QUIET_SYNC_INTERVAL_MS),
            ..Memory::default()
        };
        assert!(is_due(&read_long_ago, &entries, now));
    }

    #[test]
    fn a_merged_snapshot_is_final_once_it_has_its_merge_time() {
        let now = date_parse("2026-12-06T12:00:00Z");
        let merged = json!({ "state": "merged", "mergedAt": "2026-12-06T11:00:00Z" });
        let entries = [Entry {
            snapshot: &merged,
            unsettled: true,
        }];
        assert!(!is_due(&Memory::default(), &entries, now));
    }

    #[test]
    fn an_auto_merge_change_updates_the_snapshot() {
        let enabled = Value::Object(snapshot_fields(&json!({"autoMergeEnabled": true})));
        let disabled = Value::Object(snapshot_fields(&json!({"autoMergeEnabled": false})));
        let unknown = Value::Object(snapshot_fields(&json!({})));
        assert_eq!(enabled["autoMergeEnabled"], true);
        assert_eq!(disabled["autoMergeEnabled"], false);
        assert!(!snapshot_fields_equal(&enabled, &disabled));
        assert!(!snapshot_fields_equal(&enabled, &unknown));
    }

    #[test]
    fn rotating_ghe_avatar_tokens_change_nothing() {
        let left =
            json!({ "author": { "login": "o", "avatarUrl": "https://a.ghe.com/u/1?token=x&s=2" } });
        let right =
            json!({ "author": { "login": "o", "avatarUrl": "https://a.ghe.com/u/1?token=y&s=2" } });
        assert!(snapshot_fields_equal(&left, &right));
    }
}
