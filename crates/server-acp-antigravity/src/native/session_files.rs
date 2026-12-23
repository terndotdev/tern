//! Removing the conversation a throwaway runtime left in a managed profile
//! (`removeAntigravitySessionFiles` in upstream's `AntigravitySessionFiles.ts`). A model refresh,
//! a sign-in or a version check opens a session in a temporary folder; once its process is gone,
//! the conversation's files go too, but only when they prove they belong to that folder.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use super::paths::{EntryKind, managed_path, profile_root};
use super::proto::proto_fields;

/// Field numbers of the runtime's `TrajectoryMetadata` in `trajectory_metadata_blob`.
const TRAJECTORY_WORKSPACES: u64 = 1;
const WORKSPACE_URI: u64 = 1;
const TRAJECTORY_SESSION_ID: u64 = 6;
const TRAJECTORY_WORKSPACE_URIS: u64 = 7;
const MAX_METADATA_BLOB_BYTES: i64 = 1024 * 1024;

/// A UUID v4, as `Schema.isUUID(4)` reads one.
fn is_uuid_v4(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.get_version_num() == 4) && id.len() == 36
}

fn text(bytes: &[u8]) -> Option<String> {
    std::str::from_utf8(bytes)
        .ok()
        .map(|text| text.trim().to_owned())
}

/// The session id and workspace URIs the metadata names; none when it does not decode.
fn trajectory_ownership(blob: &[u8]) -> Option<(Option<String>, Vec<String>)> {
    let mut session_id = None;
    let mut uris = Vec::new();
    for (field, value) in proto_fields(blob).ok()? {
        match field {
            TRAJECTORY_SESSION_ID if session_id.is_none() => {
                session_id = Some(text(value)?).filter(|id| !id.is_empty());
            }
            TRAJECTORY_WORKSPACES => {
                for (nested, value) in proto_fields(value).ok()? {
                    if nested == WORKSPACE_URI {
                        uris.extend(Some(text(value)?).filter(|uri| !uri.is_empty()));
                    }
                }
            }
            TRAJECTORY_WORKSPACE_URIS => uris.extend(Some(text(value)?).filter(|u| !u.is_empty())),
            _ => {}
        }
    }
    Some((session_id, uris))
}

/// `readDatabaseWorkspacePaths`: the workspace folders the session's database names.
fn database_workspace_paths(profile: &Path, session_id: &str) -> Option<Vec<PathBuf>> {
    let root = profile_root(profile)?;
    let file = format!("{session_id}.db");
    let database = managed_path(
        &root,
        &["antigravity-acp", "conversations", &file],
        EntryKind::File,
    )?;
    let connection =
        Connection::open_with_flags(&database.path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    connection
        .busy_timeout(std::time::Duration::from_millis(100))
        .ok()?;
    let mut statement = connection
        .prepare("SELECT data FROM trajectory_metadata_blob WHERE length(data) <= ?1 LIMIT 2")
        .ok()?;
    let rows: Vec<Vec<u8>> = statement
        .query_map([MAX_METADATA_BLOB_BYTES], |row| row.get(0))
        .ok()?
        .collect::<Result<_, _>>()
        .ok()?;
    let [blob] = rows.as_slice() else {
        return None;
    };
    let (owner, uris) = trajectory_ownership(blob)?;
    if uris.is_empty() || owner.is_some_and(|owner| owner != session_id) {
        return None;
    }
    uris.iter()
        .map(|uri| url::Url::parse(uri).ok()?.to_file_path().ok())
        .collect()
}

/// A path as the runtime may have stored it (`/var` as `/private/var`).
fn path_key(path: &Path) -> PathBuf {
    tern_server_paths::canonicalize(path)
        .unwrap_or_else(|_| std::path::absolute(path).unwrap_or(path.into()))
}

/// Removes the files of `session_id` under `profile` when the conversation ran in `cwd`. Call it
/// after the process is gone; failures only warn.
pub fn remove_session_files(profile: &Path, session_id: Option<&str>, cwd: &Path) {
    let Some(session_id) = session_id.filter(|id| is_uuid_v4(id)) else {
        return;
    };
    let acp = profile.join("antigravity-acp");
    let base = acp.join("conversations").join(session_id);
    let with = |suffix: &str| PathBuf::from(format!("{}{suffix}", base.display()));
    let owned = if with(".meta").exists() {
        fs::read_to_string(with(".meta"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .is_some_and(|meta| meta["cwd"].as_str() == cwd.to_str())
    } else {
        // Antigravity CLI 1.5+ writes no `.meta` sidecar; the workspace is in the session DB.
        database_workspace_paths(profile, session_id).is_some_and(|paths| {
            let key = path_key(cwd);
            !paths.is_empty() && paths.iter().all(|path| path_key(path) == key)
        })
    };
    if !owned {
        return;
    }
    let mut failed = false;
    for suffix in [".db", ".db-wal", ".db-shm", ".db-journal", ".meta"] {
        failed |= remove(&with(suffix)).is_err();
    }
    failed |= remove(&acp.join("brain").join(session_id)).is_err();
    failed |= remove(&acp.join("annotations").join(format!("{session_id}.pbtxt"))).is_err();
    if failed {
        tracing::warn!("Could not remove temporary Antigravity session files.");
    }
}

fn remove(path: &Path) -> std::io::Result<()> {
    let removed = match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) => Err(error),
    };
    match removed {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_conversation_of_the_folder_goes() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        let conversations = profile.join("antigravity-acp/conversations");
        fs::create_dir_all(&conversations).unwrap();
        let cwd = dir.path().join("setup");
        let id = "0b0c3f6e-2f6d-4c7e-9d63-3d3f6d7a1b2c";
        let meta = conversations.join(format!("{id}.meta"));
        let db = conversations.join(format!("{id}.db"));
        fs::write(&db, "x").unwrap();
        fs::write(&meta, r#"{"cwd":"/elsewhere"}"#).unwrap();
        remove_session_files(&profile, Some(id), &cwd);
        assert!(db.exists(), "another folder's conversation stays");
        fs::write(&meta, serde_json::json!({ "cwd": cwd }).to_string()).unwrap();
        remove_session_files(&profile, Some("not-a-uuid"), &cwd);
        assert!(db.exists());
        remove_session_files(&profile, Some(id), &cwd);
        assert!(!db.exists() && !meta.exists());
    }
}
