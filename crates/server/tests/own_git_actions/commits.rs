//! Commit-only cases compare the index and tree as well as the streamed answer.

use serde_json::{Value, json};
use std::path::Path;

use super::{RUN, call_stream, open, run_git};

pub(super) async fn run(address: &str, root: &Path) -> Vec<Value> {
    let repo = root.join("commit-only");
    std::fs::create_dir(&repo).unwrap();
    run_git(&repo, &["init", "--quiet"]);
    run_git(&repo, &["config", "user.name", "tern"]);
    run_git(&repo, &["config", "user.email", "tern@example.invalid"]);
    run_git(&repo, &["config", "core.abbrev", "7"]);
    std::fs::write(repo.join("readme"), "initial").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "Initial commit"]);

    let nested = repo.join("nested");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(repo.join("-[a].txt"), "selected").unwrap();
    std::fs::write(repo.join("unrelated"), "already staged").unwrap();
    run_git(&repo, &["add", "unrelated"]);

    let mut socket = open(address).await;
    let mut snapshots = Vec::new();
    for (id, mut payload) in [
        json!({"commitMessage": "Skip unchanged selection", "filePaths": ["readme"]}),
        json!({"commitMessage": "Select one file\r\n\r\nA body line", "filePaths": ["-[a].txt"]}),
        json!({"featureBranch": true}),
    ]
    .into_iter()
    .enumerate()
    {
        payload["actionId"] = json!(format!("commit-{id}"));
        payload["cwd"] = json!(nested);
        payload["action"] = json!("commit");
        let (items, exit) = call_stream(&mut socket, id as u64 + 1, RUN, &payload).await;
        let sha = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
        let normalize = |value: Value| -> Value {
            let json = value
                .to_string()
                .replace(&sha, "<commit>")
                .replace(&sha[..7], "<short>")
                .replace(&*nested.to_string_lossy(), "<cwd>");
            serde_json::from_str(&json).unwrap()
        };
        let result = items.last().expect("a streamed commit result");
        assert_eq!(result["kind"], "action_finished", "{items:?} {exit}");
        let status = run_git(&repo, &["status", "--porcelain"]);
        let contents = run_git(&repo, &["ls-tree", "-r", "--name-only", "HEAD"]);
        let subject = run_git(&repo, &["log", "-1", "--format=%s"]);
        match id {
            0 => {
                assert_eq!(result["result"]["commit"]["status"], "skipped_no_changes");
                assert!(status.contains("A  unrelated"));
            }
            1 => {
                assert_eq!(result["result"]["commit"]["status"], "created");
                assert!(contents.contains("-[a].txt"));
                assert!(!contents.contains("unrelated"));
            }
            _ => {
                assert_eq!(result["result"]["branch"]["status"], "created");
                assert_eq!(subject.trim(), "Add the harness change");
                assert!(contents.contains("unrelated"));
            }
        }
        snapshots.push(json!({
            "items": normalize(json!(items)),
            "exit": normalize(exit),
            "status": status,
            "contents": contents,
            "message": run_git(&repo, &["log", "-1", "--format=%B"]),
        }));
    }
    snapshots
}
