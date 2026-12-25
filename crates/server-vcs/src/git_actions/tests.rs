use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_text_generation::{Error, Operation, Routed, Router};
use tern_server_wire::Answer;

use super::{GitActions, TextGeneration, Writer, wire};

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A router that finds no writer.
struct Reject;

impl Router for Reject {
    fn route<'a>(
        &'a self,
        operation: Operation,
        _: &'a Value,
    ) -> BoxFuture<'a, Result<Routed, Error>> {
        Box::pin(async move { Err(Error::Generation(operation.error("writer refused"))) })
    }
}

/// Text generation that every request fails in.
fn text(cwd: &str) -> TextGeneration {
    let text = TextGeneration::new(cwd);
    text.route_with(Arc::new(Reject));
    text
}

pub(super) async fn git(actions: &GitActions, cwd: &str, args: &[&str]) -> String {
    actions
        .git("test", cwd, args)
        .await
        .unwrap_or_else(|error| panic!("{args:?}: {}", error.message))
        .stdout
}

pub(super) async fn repo(actions: &GitActions, cwd: &str) {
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
        .run(
            &json!({"action": "commit", "actionId": "a", "cwd": cwd}),
            Writer {
                text: &text(cwd),
                settings: &json!({}),
                project_id: None,
                pull_context: &Value::Null,
            },
            &crate::source_control::SourceControl::default(),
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

    let result = actions.run(
        &json!({"action": "commit", "actionId": "a", "cwd": cwd, "commitMessage": "Merge topic"}),
        Writer { text: &text(cwd), settings: &json!({}), project_id: None, pull_context: &Value::Null },
        &crate::source_control::SourceControl::default(),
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

#[tokio::test]
async fn pushing_publishes_a_branch_and_keeps_tracking_on_a_separate_push_remote() {
    let workspace = tempfile::tempdir().unwrap();
    let cwd = workspace.path().to_str().unwrap();
    let origin = tempfile::tempdir().unwrap();
    let fork = tempfile::tempdir().unwrap();
    let origin = origin.path().to_str().unwrap().to_owned();
    let fork = fork.path().to_str().unwrap().to_owned();
    let actions = GitActions::default();
    repo(&actions, cwd).await;
    for (remote, path) in [("origin", &origin), ("fork", &fork)] {
        git(
            &actions,
            path,
            &["init", "--quiet", "--bare", "--initial-branch=main"],
        )
        .await;
        git(&actions, cwd, &["remote", "add", remote, path]).await;
    }
    git(&actions, cwd, &["push", "--set-upstream", "origin", "main"]).await;
    git(
        &actions,
        cwd,
        &["switch", "-c", "topic", "--track", "origin/main"],
    )
    .await;
    git(&actions, cwd, &["commit", "--allow-empty", "-m", "topic"]).await;
    let source_control = crate::source_control::SourceControl::default();
    let text = text(cwd);
    let push = || async {
        let mut items = Vec::new();
        let answer = actions
            .run(
                &json!({"action": "push", "actionId": "push-topic", "cwd": cwd}),
                Writer {
                    text: &text,
                    settings: &Value::Null,
                    project_id: None,
                    pull_context: &Value::Null,
                },
                &source_control,
                |item| items.push(item),
            )
            .await;
        (answer, items)
    };
    let (answer, items) = push().await;
    assert!(matches!(answer, Answer::Exit(Ok(_))), "{items:?}");
    assert_eq!(items[0]["phases"], json!(["push"]));
    assert_eq!(items[1]["phase"], "push");
    assert_eq!(items[2]["result"]["push"]["setUpstream"], true);
    assert_eq!(
        git(
            &actions,
            cwd,
            &["config", "branch.topic.tern-merge-base-ref"]
        )
        .await
        .trim(),
        "refs/remotes/origin/main"
    );
    assert_eq!(
        push().await.1[2]["result"]["push"]["status"],
        "skipped_up_to_date"
    );
    git(
        &actions,
        cwd,
        &["config", "branch.topic.pushRemote", "fork"],
    )
    .await;
    git(&actions, cwd, &["commit", "--allow-empty", "-m", "next"]).await;
    assert_eq!(
        push().await.1[2]["result"]["push"]["upstreamBranch"],
        "fork/topic"
    );
    assert_eq!(
        git(&actions, cwd, &["config", "branch.topic.remote"])
            .await
            .trim(),
        "origin"
    );

    // A remote branch that rewinds or diverges must be checked even when the local tracking ref
    // still says the previous push is current.
    git(
        &actions,
        &fork,
        &[
            "--git-dir",
            &fork,
            "update-ref",
            "refs/heads/topic",
            "refs/heads/topic^",
        ],
    )
    .await;
    assert_eq!(push().await.1[2]["result"]["push"]["status"], "pushed");
    git(&actions, cwd, &["reset", "--hard", "HEAD^"]).await;
    let (answer, events) = push().await;
    assert!(
        matches!(answer, Answer::Exit(Err(error)) if error["reason"] == "push_rejected_non_fast_forward"),
        "{events:?}"
    );
    assert_eq!(events[2]["kind"], "action_failed");
}

/// What a repository holds from before #910 is still read, and today's name goes first.
#[tokio::test]
async fn branches_recorded_under_the_former_names_are_kept() {
    let workspace = tempfile::tempdir().unwrap();
    let cwd = workspace.path().to_str().unwrap();
    let actions = GitActions::default();
    repo(&actions, cwd).await;
    let base = || actions.branch_config(cwd, "main", "merge-base");
    assert_eq!(base().await, None);
    git(
        &actions,
        cwd,
        &["config", "branch.main.t3-merge-base", "old"],
    )
    .await;
    assert_eq!(base().await.as_deref(), Some("old"));
    git(
        &actions,
        cwd,
        &["config", "branch.main.tern-merge-base", "new"],
    )
    .await;
    assert_eq!(base().await.as_deref(), Some("new"));

    let branch = async || {
        actions
            .fork_branch(cwd, 7, "fix/a")
            .await
            .unwrap_or_else(|error| panic!("{}", error.message))
    };
    assert_eq!(branch().await, "tern/pr-7/fix/a");
    git(&actions, cwd, &["branch", "t3code/pr-7/fix/a"]).await;
    assert_eq!(branch().await, "t3code/pr-7/fix/a");
}
#[tokio::test]
async fn poisoned_action_table_preserves_the_index() {
    let workspace = tempfile::tempdir().unwrap();
    let cwd = workspace.path().to_str().unwrap();
    let actions = GitActions::default();
    repo(&actions, cwd).await;
    std::fs::write(workspace.path().join("tracked"), "staged\n").unwrap();
    git(&actions, cwd, &["add", "tracked"]).await;
    std::fs::write(workspace.path().join("tracked"), "unstaged\n").unwrap();
    let before = git(&actions, cwd, &["diff", "--cached"]).await;

    let _ = std::panic::catch_unwind(|| {
        let _guard = actions.checkouts.lock().unwrap();
        panic!("stopped action");
    });
    let result = actions
        .run(
            &json!({"action": "commit", "actionId": "a", "cwd": cwd}),
            Writer {
                text: &text(cwd),
                settings: &json!({}),
                project_id: None,
                pull_context: &Value::Null,
            },
            &crate::source_control::SourceControl::default(),
            |_| {},
        )
        .await;

    assert!(
        matches!(result, Answer::Exit(Err(error)) if error["operation"] == "checkout" && error["detail"].as_str().unwrap().contains("Restart the server"))
    );
    assert_eq!(git(&actions, cwd, &["diff", "--cached"]).await, before);
    assert_eq!(
        wire::js_trim(&git(&actions, cwd, &["log", "-1", "--format=%s"]).await),
        "base"
    );
}
