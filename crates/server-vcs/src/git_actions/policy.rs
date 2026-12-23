//! The input policy for the existing commit message text generator.

use std::path::Path;

use serde_json::{Value, json};

use super::{GitActions, Writer};
use crate::worktrees::project_setting;

pub(super) async fn writing_policy(actions: &GitActions, cwd: &str, writer: &Writer<'_>) -> Value {
    let style = project_setting(
        writer.settings,
        writer.project_id.unwrap_or(""),
        "sourceControlWritingStyle",
    );
    match style["mode"].as_str() {
        Some("conventional_commits") => json!({
            "kind": "conventional_commits",
            "commitInstructions": "Use Conventional Commits when generating commit subjects. Prefer the narrowest accurate type and include a scope only when it is obvious from the diff. Start the description after the colon with a lowercase word, never a proper noun or acronym, because commitlint rejects a capitalized description.",
            "changeRequestInstructions": "Keep the change request title concise. When the listed commits use Conventional Commits, write the title as a Conventional Commit subject too, for example 'feat(web): add a recorder', with the narrowest accurate type, a scope only when obvious, and a lowercase description. Otherwise do not force Conventional Commit syntax into the title.",
            "inferRepositoryConventions": false,
        }),
        Some("custom") => json!({
            "kind": "custom",
            "commitInstructions": style["customInstructions"].as_str().unwrap_or_default(),
            "changeRequestInstructions": style["customInstructions"].as_str().unwrap_or_default(),
            "inferRepositoryConventions": false,
        }),
        _ => {
            let mut instructions = String::new();
            if let Ok(log) = actions
                .git(
                    "GitManager.readRecentCommitSubjects",
                    cwd,
                    &[
                        "log",
                        "-n",
                        "20",
                        "--no-merges",
                        "--no-show-signature",
                        "--pretty=format:%s",
                    ],
                )
                .await
            {
                let subjects = log
                    .stdout
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .collect::<Vec<_>>();
                if !subjects.is_empty() {
                    instructions.push_str("\n\nRecent commit subjects from this repository:\n");
                    instructions.push_str(&subjects.join("\n"));
                }
            }
            let agents = repository_instructions(cwd, "AGENTS.md").await;
            if let Some(agents) = &agents {
                instructions.push_str("\n\nLocal AGENTS.md:\n");
                instructions.push_str(agents);
            }

            let selection = project_setting(
                writer.settings,
                writer.project_id.unwrap_or(""),
                "sourceControlWriterModelSelection",
            );
            let fallback = project_setting(
                writer.settings,
                writer.project_id.unwrap_or(""),
                "textGenerationModelSelection",
            );
            let instance = selection["instanceId"]
                .as_str()
                .or_else(|| fallback["instanceId"].as_str());
            let claude = instance.is_some_and(|id| {
                id == "claudeAgent"
                    || writer.settings["providerInstances"][id]["driver"] == "claudeAgent"
            });
            if claude
                && let Some(instructions_file) = repository_instructions(cwd, "CLAUDE.md").await
                && agents.as_ref() != Some(&instructions_file)
            {
                instructions.push_str("\n\nLocal CLAUDE.md:\n");
                instructions.push_str(&instructions_file);
            }
            json!({
                "kind": "repo_conventions",
                "commitInstructions": format!("Follow the repository's established commit message style when examples are available.{instructions}"),
                "changeRequestInstructions": format!("Follow the repository's established change request title and body style when examples are available.{instructions}"),
                "inferRepositoryConventions": true,
            })
        }
    }
}

async fn repository_instructions(cwd: &str, name: &str) -> Option<String> {
    use tokio::io::AsyncReadExt;
    let root = tokio::fs::canonicalize(Path::new(cwd))
        .await
        .map(tern_server_files::plain)
        .ok()?;
    let path = tokio::fs::canonicalize(root.join(name))
        .await
        .map(tern_server_files::plain)
        .ok()?;
    if path == root || !path.starts_with(&root) {
        return None;
    }
    let metadata = tokio::fs::metadata(&path).await.ok()?;
    if !metadata.is_file() || metadata.len() > 20_000 {
        return None;
    }
    let file = tokio::fs::File::open(path).await.ok()?;
    let mut text = String::new();
    file.take(20_001).read_to_string(&mut text).await.ok()?;
    let trimmed = tern_server_files::wire::js_trim(&text);
    (text.len() <= 20_000 && !trimmed.is_empty()).then(|| trimmed.to_owned())
}
