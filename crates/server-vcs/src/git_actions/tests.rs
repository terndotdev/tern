use std::future::Future;
use std::pin::Pin;

use serde_json::{Value, json};
use tern_server_text_generation::Bridge;
use tern_server_wire::Answer;

use super::{GitActions, TextGeneration, Writer, wire};

struct Reject;

impl Bridge for Reject {
    fn prepare(
        &self,
        _: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + '_>> {
        Box::pin(async {
            Ok(json!({
                "exit": "failure",
                "error": {
                    "_tag": "TextGenerationError",
                    "operation": "generateCommitMessage",
                    "detail": "writer refused",
                },
            }))
        })
    }
}

async fn git(actions: &GitActions, cwd: &str, args: &[&str]) -> String {
    actions
        .git("test", cwd, args)
        .await
        .unwrap_or_else(|error| panic!("{args:?}: {}", error.message))
        .stdout
}

async fn repo(actions: &GitActions, cwd: &str) {
    git(actions, cwd, &["init", "--quiet", "--initial-branch=main"]).await;
    git(actions, cwd, &["config", "user.name", "tern"]).await;
    git(
        actions,
        cwd,
        &["config", "user.email", "tern@example.invalid"],
    )
    .await;
    git(actions, cwd, &["config", "commit.gpgsign", "false"]).await;
    std::fs::write(std::path::Path::new(cwd).join("tracked"), "base\n").unwrap();
    git(actions, cwd, &["add", "."]).await;
    git(actions, cwd, &["commit", "--quiet", "-m", "base"]).await;
}

#[tokio::test]
async fn generation_failure_preserves_the_index() {
    let workspace = tempfile::tempdir().unwrap();
    let cwd = workspace.path().to_str().unwrap();
    let actions = GitActions::default();
    repo(&actions, cwd).await;
    std::fs::write(workspace.path().join("tracked"), "staged\n").unwrap();
    git(&actions, cwd, &["add", "tracked"]).await;
    std::fs::write(workspace.path().join("tracked"), "unstaged\n").unwrap();
    let before = git(&actions, cwd, &["diff", "--cached"]).await;

    let result = actions
        .commit(
            &json!({"action": "commit", "actionId": "a", "cwd": cwd}),
            Writer {
                text: &TextGeneration::new(cwd),
                bridge: &Reject,
                settings: &json!({}),
                project_id: None,
            },
            |_| {},
        )
        .await;

    assert!(matches!(result, Answer::Exit(Err(error)) if error["_tag"] == "TextGenerationError"));
    assert_eq!(git(&actions, cwd, &["diff", "--cached"]).await, before);
    assert_eq!(
        wire::js_trim(&git(&actions, cwd, &["log", "-1", "--format=%s"]).await),
        "base"
    );
}

#[tokio::test]
async fn unresolved_merge_markers_are_never_staged() {
    let workspace = tempfile::tempdir().unwrap();
    let cwd = workspace.path().to_str().unwrap();
    let actions = GitActions::default();
    repo(&actions, cwd).await;
    git(&actions, cwd, &["switch", "-c", "topic"]).await;
    std::fs::write(workspace.path().join("tracked"), "topic\n").unwrap();
    git(&actions, cwd, &["commit", "-am", "topic"]).await;
    git(&actions, cwd, &["switch", "main"]).await;
    std::fs::write(workspace.path().join("tracked"), "main\n").unwrap();
    git(&actions, cwd, &["commit", "-am", "main"]).await;
    assert!(actions.git("test", cwd, &["merge", "topic"]).await.is_err());
    let before = git(&actions, cwd, &["ls-files", "--unmerged"]).await;
    assert!(!before.is_empty());

    let result = actions.commit(
        &json!({"action": "commit", "actionId": "a", "cwd": cwd, "commitMessage": "Merge topic"}),
        Writer { text: &TextGeneration::new(cwd), bridge: &Reject, settings: &json!({}), project_id: None },
        |_| {},
    ).await;

    assert!(
        matches!(result, Answer::Exit(Err(error)) if error["detail"].as_str().unwrap().contains("unresolved merge conflicts"))
    );
    assert_eq!(
        git(&actions, cwd, &["ls-files", "--unmerged"]).await,
        before
    );
}
