//! Threads copied with a database from another base dir, in a scratch legacy folder: the live
//! ones move to copies of their worktrees, and the legacy folder stays as it was.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::sync::Arc;

use serde_json::{Value, json};

use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn git(dir: &Path, args: &[&str]) -> TestResult<String> {
    let mut command = Command::new("git");
    for selector in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
    ] {
        command.env_remove(selector);
    }
    let output = command
        .arg("-C")
        .arg(dir)
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()?;
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

/// Every entry under `root`: its kind, its bytes or link, its mode and when it changed.
fn snapshot(root: &Path) -> TestResult<BTreeMap<PathBuf, String>> {
    let mut entries = BTreeMap::new();
    let mut stack = vec![root.to_owned()];
    while let Some(path) = stack.pop() {
        let metadata = std::fs::symlink_metadata(&path)?;
        let what = if metadata.is_symlink() {
            format!("link {:?}", std::fs::read_link(&path)?)
        } else if metadata.is_dir() {
            for entry in std::fs::read_dir(&path)? {
                stack.push(entry?.path());
            }
            "folder".to_owned()
        } else {
            format!("file {:?}", std::fs::read(&path)?)
        };
        let changed = metadata.modified()?;
        let mode = metadata.permissions().mode();
        entries.insert(path, format!("{what} {mode:o} {changed:?}"));
    }
    Ok(entries)
}

/// This base at `<dir>/base`, whose worktrees folder is `<dir>/base/worktrees`.
fn threads(dir: &Path) -> TestResult<Arc<Threads>> {
    let base = dir.join("base");
    let state = base.join("userdata");
    let db = Arc::new(tern_server_store::db::Database::open(&state)?);
    let settings = tern_server_store::settings::Settings::open(state.join("settings.json"));
    let legacy = tern_server_projection::legacy::Legacy::new(db.clone());
    let turns = crate::turns::Turns::new(db.clone(), settings, Arc::default());
    let assets = tern_server_assets::Assets::new(&base, &state);
    Ok(Threads::new(
        db,
        legacy,
        state,
        turns,
        assets,
        Arc::new(tern_server_vcs::worktrees::Worktrees::new(
            base.join("worktrees").display().to_string(),
            dir.display().to_string(),
        )),
    ))
}

fn insert_thread(threads: &Threads, id: &str, folder: &Path, deleted: bool) -> TestResult {
    let deleted_at = deleted.then_some("2026-12-01T00:00:00.000Z");
    let payload = json!({
        "createdBy": "user", "creationSource": "web", "id": id, "projectId": "p",
        "title": "Thread", "providerInstanceId": "codex",
        "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
        "runtimeMode": "full-access", "interactionMode": "default", "branch": "feature",
        "worktreePath": folder, "pullRequests": [], "activeProviderThreadId": null,
        "lineage": { "parentThreadId": null, "relationshipToParent": null, "rootThreadId": id },
        "forkedFrom": null, "createdAt": "2026-11-29T07:56:46.080Z",
        "updatedAt": "2026-11-29T07:56:46.080Z", "archivedAt": null, "settledOverride": null,
        "settledAt": null, "snoozedUntil": null, "snoozedAt": null, "lastVisitedAt": null,
        "deletedAt": deleted_at,
    })
    .to_string();
    threads.db.write::<_, rusqlite::Error>(|tx| {
        tx.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, \
                 title, default_provider, runtime_mode, interaction_mode, created_at, \
                 updated_at, deleted_at, payload_json) VALUES (?1, 'p', 'Thread', 'codex', \
                 'full-access', 'default', '2026-11-29T07:56:46.080Z', \
                 '2026-11-29T07:56:46.080Z', ?2, ?3)",
            rusqlite::params![id, deleted_at, payload],
        )
    })?;
    Ok(())
}

fn thread(threads: &Threads, id: &str) -> TestResult<Value> {
    let payload: String = threads.db.read::<_, rusqlite::Error>(|tx| {
        tx.query_row(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [id],
            |row| row.get(0),
        )
    })?;
    Ok(serde_json::from_str(&payload)?)
}

/// A repository at `<dir>/code/app` with one commit, and a worktree of it on `branch` at
/// `<legacy>/app/<name>`.
fn legacy_worktree(dir: &Path, legacy: &Path, name: &str, branch: &str) -> TestResult<PathBuf> {
    let repo = dir.join("code/app");
    if !repo.exists() {
        std::fs::create_dir_all(&repo)?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        std::fs::write(repo.join("README.md"), "app\n")?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-qm", "first"])?;
    }
    let path = legacy.join("app").join(name);
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            &path.to_string_lossy(),
        ],
    )?;
    Ok(path)
}

#[tokio::test]
async fn live_threads_move_to_copies_of_their_legacy_worktrees() -> TestResult {
    let scratch = tempfile::tempdir().unwrap();
    // macOS's temp folder is a link; Git answers real paths.
    let dir = tern_server_paths::canonicalize(scratch.path()).unwrap();
    let legacy = dir.join("home/.t3/worktrees");
    let feature = legacy_worktree(&dir, &legacy, "feature-1234", "feature")?;
    std::fs::write(feature.join("work.txt"), "work\n").unwrap();
    let removed = legacy_worktree(&dir, &legacy, "removed-5678", "removed")?;
    let threads = threads(&dir)?;
    insert_thread(&threads, "t-feature", &feature, false)?;
    insert_thread(&threads, "t-feature-fork", &feature, false)?;
    insert_thread(&threads, "t-gone", &legacy.join("app/gone-9abc"), false)?;
    insert_thread(&threads, "t-deleted", &removed, true)?;
    insert_thread(&threads, "t-root", &dir.join("code/app"), false)?;
    let before = snapshot(&dir.join("home"))?;

    let moved = threads.copy_legacy_worktrees(&legacy, "");

    assert_eq!(
        snapshot(&dir.join("home"))?,
        before,
        "the legacy folder is only read"
    );
    let trees = dir.join("base/worktrees/app");
    let copy = trees.join("feature-1234");
    let summary: Vec<_> = moved
        .iter()
        .map(|moved| {
            (
                moved.thread_id.as_str(),
                moved.to.clone(),
                moved.copied.clone(),
            )
        })
        .collect();
    let to = |path: &Path| path.to_string_lossy().into_owned();
    assert_eq!(
        summary,
        [
            ("t-feature", to(&copy), Copied::Registered),
            ("t-feature-fork", to(&copy), Copied::Kept),
            ("t-gone", to(&trees.join("gone-9abc")), Copied::Missing),
        ]
    );
    for id in ["t-feature", "t-feature-fork"] {
        let thread = thread(&threads, id)?;
        assert_eq!(thread["worktreePath"], json!(copy), "{id}");
        // Nobody worked in it, so it keeps its place.
        assert_eq!(thread["updatedAt"], "2026-11-29T07:56:46.080Z", "{id}");
    }
    assert_eq!(
        thread(&threads, "t-gone")?["worktreePath"],
        json!(trees.join("gone-9abc"))
    );
    assert!(!trees.join("gone-9abc").exists());
    assert_eq!(
        thread(&threads, "t-deleted")?["worktreePath"],
        json!(removed)
    );
    assert_eq!(
        thread(&threads, "t-root")?["worktreePath"],
        json!(dir.join("code/app"))
    );
    // The copy is a worktree of the repository on the thread's branch, with its files.
    assert_eq!(
        git(&copy, &["rev-parse", "--abbrev-ref", "HEAD"])?,
        "feature"
    );
    assert_eq!(git(&copy, &["status", "--porcelain"])?, "?? work.txt");
    // Only the copy is left beside it, and a second start finds nothing to copy.
    let beside: Vec<_> = std::fs::read_dir(&trees)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(beside, ["feature-1234"]);
    assert_eq!(threads.copy_legacy_worktrees(&legacy, ""), []);
    // The moves are events, as a server dispatches them.
    let events: i64 = threads
        .db
        .read(|tx| {
            tx.query_row(
                "SELECT COUNT(*) FROM orchestration_events \
                 WHERE command_id LIKE 'server:legacy-worktree:%' \
                 AND event_type = 'thread.metadata-updated'",
                [],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(events, 3);
    Ok(())
}

#[tokio::test]
async fn a_worktrees_setting_inside_the_legacy_folder_gives_way_to_this_servers_own() -> TestResult
{
    let scratch = tempfile::tempdir().unwrap();
    let dir = tern_server_paths::canonicalize(scratch.path()).unwrap();
    let legacy = dir.join("home/.t3/worktrees");
    let feature = legacy_worktree(&dir, &legacy, "feature-1234", "feature")?;
    let threads = threads(&dir)?;
    insert_thread(&threads, "t-feature", &feature, false)?;
    let before = snapshot(&dir.join("home"))?;

    let moved = threads.copy_legacy_worktrees(&legacy, &legacy.to_string_lossy());

    assert_eq!(snapshot(&dir.join("home"))?, before);
    let copy = dir.join("base/worktrees/app/feature-1234");
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].to, copy.to_string_lossy());
    assert_eq!(thread(&threads, "t-feature")?["worktreePath"], json!(copy));
    Ok(())
}

#[tokio::test]
async fn a_worktrees_setting_elsewhere_takes_the_copies() -> TestResult {
    let scratch = tempfile::tempdir().unwrap();
    let dir = tern_server_paths::canonicalize(scratch.path()).unwrap();
    let legacy = dir.join("home/.t3/worktrees");
    let feature = legacy_worktree(&dir, &legacy, "feature-1234", "feature")?;
    let threads = threads(&dir)?;
    insert_thread(&threads, "t-feature", &feature, false)?;

    let moved = threads.copy_legacy_worktrees(&legacy, "~/trees");

    let copy = dir.join("trees/app/feature-1234");
    assert_eq!(moved.len(), 1);
    assert_eq!(thread(&threads, "t-feature")?["worktreePath"], json!(copy));
    assert_eq!(
        git(&copy, &["rev-parse", "--abbrev-ref", "HEAD"])?,
        "feature"
    );
    Ok(())
}
