//! Each provider's last status on disk (`providerStatusCache.ts`), so a restarted server lists
//! what it last saw until its first check finishes: `<baseDir>/caches/<instanceId>.json`.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// The file of `instance_id`'s status under `dir`.
pub fn path(dir: &Path, instance_id: &str) -> PathBuf {
    dir.join(format!("{instance_id}.json"))
}

/// Whether `value` reads as a `ServerProvider` far enough to stand in for one.
fn is_provider(value: &Value) -> bool {
    let text = |key: &str| value.get(key).is_some_and(Value::is_string);
    let boolean = |key: &str| value.get(key).is_some_and(Value::is_boolean);
    text("instanceId")
        && text("driver")
        && text("status")
        && text("checkedAt")
        && boolean("enabled")
        && boolean("installed")
        && value["auth"]["status"].is_string()
        && value["models"].is_array()
}

/// The status saved for `instance_id`; none when there is no file, it is blank, or it is not a
/// provider status.
pub fn read(dir: &Path, instance_id: &str) -> Option<Value> {
    let file = path(dir, instance_id);
    let text = std::fs::read_to_string(&file).ok()?;
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value) if is_provider(&value) => Some(value),
        _ => {
            tracing::warn!(path = %file.display(), "failed to parse provider status cache, ignoring");
            None
        }
    }
}

/// Saves `provider`, without what only a running server knows (its update and its folder
/// snapshots), as indented JSON written whole.
pub fn write(dir: &Path, provider: &Value) {
    let Some(instance_id) = provider["instanceId"].as_str() else {
        return;
    };
    let mut saved = provider.clone();
    if let Some(object) = saved.as_object_mut() {
        for key in ["updateState", "workspaceSnapshots", "workspaceRescannedAt"] {
            object.shift_remove(key);
        }
    }
    let file = path(dir, instance_id);
    let written = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut temporary = tempfile_in(dir, instance_id)?;
        let mut text = serde_json::to_string_pretty(&saved).map_err(std::io::Error::other)?;
        text.push('\n');
        temporary.1.write_all(text.as_bytes())?;
        temporary.1.sync_all()?;
        std::fs::rename(&temporary.0, &file)
    })();
    if let Err(error) = written {
        tracing::warn!(path = %file.display(), %error, "could not save the provider status");
    }
}

/// A new file beside the cache file, named so two writers never share one.
fn tempfile_in(dir: &Path, instance_id: &str) -> std::io::Result<(PathBuf, std::fs::File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!(
        ".{instance_id}.json.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let path = dir.join(name);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok((path, file))
}

/// `hydrateCachedProvider`: the instance's placeholder with what its last check found, when the
/// saved status is the same instance's, enabled as it is now.
///
/// Custom models come only from the settings, so a saved one that was removed does not return.
pub fn hydrate(cached: &Value, fallback: &Value) -> Value {
    if cached["instanceId"] != fallback["instanceId"] || cached["driver"] != fallback["driver"] {
        tracing::warn!(
            instance_id = fallback["instanceId"].as_str().unwrap_or_default(),
            "provider status cache identity mismatch, ignoring"
        );
        return fallback.clone();
    }
    if fallback["enabled"] != true || cached["enabled"] != fallback["enabled"] {
        return fallback.clone();
    }
    let mut hydrated = fallback.clone();
    let Some(object) = hydrated.as_object_mut() else {
        return fallback.clone();
    };
    object.shift_remove("message");
    let mut models: Vec<Value> = fallback["models"].as_array().cloned().unwrap_or_default();
    for model in cached["models"].as_array().into_iter().flatten() {
        if model["isCustom"] != true && !models.iter().any(|known| known["slug"] == model["slug"]) {
            models.push(model.clone());
        }
    }
    object.insert("models".into(), Value::Array(models));
    for key in [
        "installed",
        "version",
        "status",
        "auth",
        "checkedAt",
        "slashCommands",
        "skills",
    ] {
        object.insert(key.into(), cached.get(key).cloned().unwrap_or(Value::Null));
    }
    if let Some(message) = cached["message"]
        .as_str()
        .filter(|message| !message.is_empty())
    {
        object.insert("message".into(), Value::String(message.to_owned()));
    }
    hydrated
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn provider(enabled: bool) -> Value {
        json!({
            "instanceId": "codex", "driver": "codex", "enabled": enabled, "installed": false,
            "version": null, "status": "warning", "auth": { "status": "unknown" },
            "checkedAt": "now", "message": "Not checked yet.",
            "models": [{ "slug": "custom", "isCustom": true }], "slashCommands": [], "skills": [],
        })
    }

    #[test]
    fn a_saved_status_stands_in_until_the_first_check() {
        let dir = tempfile::tempdir().unwrap();
        let mut checked = provider(true);
        checked["installed"] = json!(true);
        checked["status"] = json!("ready");
        checked["checkedAt"] = json!("before");
        checked["models"] = json!([{ "slug": "gpt-5" }, { "slug": "gone", "isCustom": true }]);
        checked["workspaceSnapshots"] = json!([{ "cwd": "/a" }]);
        checked.as_object_mut().unwrap().shift_remove("message");
        write(dir.path(), &checked);
        let saved = read(dir.path(), "codex").unwrap();
        assert!(saved.get("workspaceSnapshots").is_none());
        let hydrated = hydrate(&saved, &provider(true));
        assert_eq!(hydrated["status"], "ready");
        assert_eq!(hydrated["checkedAt"], "before");
        assert!(hydrated.get("message").is_none());
        assert_eq!(
            hydrated["models"],
            json!([{ "slug": "custom", "isCustom": true }, { "slug": "gpt-5" }])
        );
    }

    #[test]
    fn a_disabled_instance_or_another_instances_file_is_not_used() {
        let mut other = provider(true);
        other["driver"] = json!("claudeAgent");
        other["status"] = json!("ready");
        assert_eq!(hydrate(&other, &provider(true)), provider(true));
        assert_eq!(hydrate(&provider(true), &provider(false)), provider(false));
    }

    #[test]
    fn an_unreadable_file_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(path(dir.path(), "codex"), "{\"instanceId\": 1}").unwrap();
        assert_eq!(read(dir.path(), "codex"), None);
        std::fs::write(path(dir.path(), "codex"), "  \n").unwrap();
        assert_eq!(read(dir.path(), "codex"), None);
    }
}
