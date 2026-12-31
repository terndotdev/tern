//! The folder a turn works in. A backup file leaves worktrees behind (`docs/backup.md`), and the
//! user may remove one here, so a thread can name a folder that is not there. No agent starts in
//! one, and each provider fails in its own words, which seldom name the folder.
//!
//! The folder of a whole project goes missing when the user moves or renames it. That failure
//! carries a code, so the app can offer to change the project's folder with it.

use std::io;

use serde_json::{Map, Value, json};
use tern_protocol::project::PROJECT_FOLDER_MISSING;

use super::start::NotStarted;

/// Why no turn can start in `cwd`, where `thread` works, or `None` when the folder is there. A
/// folder that cannot be looked at is left to the provider, which may still reach it.
pub(super) async fn missing(thread: &Map<String, Value>, cwd: &str) -> Option<NotStarted> {
    let folder = cwd.to_owned();
    let looked = tokio::task::spawn_blocking(move || std::fs::metadata(folder)).await;
    let is_there = match looked {
        Ok(Ok(metadata)) => metadata.is_dir(),
        Ok(Err(error)) => !matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        ),
        Err(_) => true,
    };
    (!is_there).then(|| advice(thread, cwd))
}

/// What the user can do about a folder that is not there. Only a worktree has a branch of its
/// own: a thread without a project works in a plain folder.
fn advice(thread: &Map<String, Value>, cwd: &str) -> NotStarted {
    let text = |key: &str| thread.get(key).and_then(Value::as_str);
    if text("worktreePath").is_none() {
        let message = format!(
            "The project's folder does not exist: {cwd}. If you moved it, choose Change Folder… in the project's menu and pick where it is now, then send the message again."
        );
        return NotStarted {
            failure: Some(json!({
                "class": "unknown", "message": message, "code": PROJECT_FOLDER_MISSING,
                "retryable": null,
            })),
            message,
        };
    }
    let message = match text("branch").filter(|_| text("worktreePath") == Some(cwd)) {
        Some(branch) => format!(
            "The worktree this thread works in does not exist: {cwd}. Add a Git worktree for the branch {branch} at this path, then send the message again."
        ),
        None => format!(
            "The folder this thread works in does not exist: {cwd}. Restore the folder at this path, then send the message again."
        ),
    };
    message.into()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn a_folder_that_is_not_there_is_named_with_what_to_do() {
        let scratch = tempfile::tempdir().unwrap();
        let at = |name: &str| scratch.path().join(name).display().to_string();
        let thread = |worktree: Option<&str>, branch: Option<&str>| {
            let thread = json!({ "worktreePath": worktree, "branch": branch });
            thread.as_object().unwrap().clone()
        };
        let here = scratch.path().display().to_string();
        assert!(missing(&thread(Some(&here), None), &here).await.is_none());

        let gone = at("trees/fix-login");
        let worktree = missing(&thread(Some(&gone), Some("fix/login")), &gone).await;
        let worktree = worktree.unwrap().message;
        assert!(worktree.contains(&gone), "{worktree}");
        assert!(
            worktree.contains("Git worktree for the branch fix/login"),
            "{worktree}"
        );
        // The project's own folder, on a branch, and a folder of a thread without a project.
        for (thread, code) in [
            (thread(None, Some("main")), Some(PROJECT_FOLDER_MISSING)),
            (thread(Some(&gone), None), None),
        ] {
            let folder = missing(&thread, &gone).await.unwrap();
            assert!(folder.message.contains(&gone), "{}", folder.message);
            assert!(!folder.message.contains("worktree"), "{}", folder.message);
            // Only a project can be pointed at another folder.
            let named = folder.failure.as_ref().and_then(|f| f["code"].as_str());
            assert_eq!(named, code);
        }

        std::fs::write(at("file"), "").unwrap();
        for file in [at("file"), at("file/below")] {
            assert!(missing(&thread(None, None), &file).await.is_some());
        }
    }
}
