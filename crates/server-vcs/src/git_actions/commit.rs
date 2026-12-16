use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};
use tern_server_files::wire;
use tern_server_text_generation::{Error as TextError, Operation, feature_branch_name};

use super::policy::writing_policy;
use super::staging::{Context, Stage};
use super::{Failure, GitActions, Progress, Request, Result, Writer, command, limit};

struct Message {
    subject: String,
    body: String,
    branch: Option<String>,
}

impl Message {
    fn custom(raw: &str) -> Self {
        let normalized = raw.replace("\r\n", "\n");
        let (subject, body) = normalized.split_once('\n').unwrap_or((&normalized, ""));
        Self {
            subject: wire::js_trim(subject).to_owned(),
            body: wire::js_trim(body).to_owned(),
            branch: None,
        }
    }
}

impl GitActions {
    pub(super) async fn run_commit(
        &self,
        request: &Request<'_>,
        writer: &Writer<'_>,
        progress: &mut Progress<'_, impl FnMut(Value) + Send>,
    ) -> Result<Value> {
        let stage = Stage::new(self, request).await;
        let message = request.message.map(Message::custom);

        if request.feature_branch {
            progress.phase("branch", "Preparing feature branch...");
        } else {
            let label = if message.is_some() {
                "Committing..."
            } else {
                "Generating commit message..."
            };
            progress.phase("commit", label);
        }
        // A no-op must keep the index even when the requested files are unrelated to staged changes.
        // The preview has no effect on either the user's index or their object store.
        let message = match stage.preview(self, message.is_none()).await? {
            Some(context) => match message {
                Some(message) => message,
                None => self.generate_message(request, writer, context).await?,
            },
            None if request.feature_branch => {
                return Err(Failure {
                    data: json!({
                        "_tag": "GitManagerError",
                        "operation": "runFeatureBranchStep",
                        "cwd": request.cwd,
                        "detail": "Cannot create a feature branch because there are no changes to commit.",
                    }),
                    message: "Git manager failed in runFeatureBranchStep: Cannot create a feature branch because there are no changes to commit.".into(),
                });
            }
            None => return Ok(result(None, None)),
        };

        if request.feature_branch {
            self.create_branch(request, &message, progress).await?;
        }
        if request.feature_branch || request.message.is_none() {
            progress.phase("commit", "Committing...");
        }
        let only = stage.stage_live(self).await?;
        if !stage.staged_changes(self, only).await? {
            return Ok(result(None, progress.branch.as_deref()));
        }

        let input = stage.commit_command(&message.subject, &message.body, only);
        let count = input.args.len();
        let out = self.run_git(input).await?;
        progress.output("stdout", &out.stdout);
        progress.output("stderr", &out.stderr);
        if out.exit_code != 0 {
            return Err(Failure::command(
                "GitVcsDriver.commit.commit",
                request.cwd,
                count,
                &out,
            ));
        }
        if only {
            stage.sync_selected(self).await?;
        }
        let sha = self
            .git(
                "GitVcsDriver.commit.revParseHead",
                request.cwd,
                &["rev-parse", "HEAD"],
            )
            .await?;
        let sha = wire::js_trim(&sha.stdout);
        Ok(result(
            Some((sha, &message.subject)),
            progress.branch.as_deref(),
        ))
    }

    async fn generate_message(
        &self,
        request: &Request<'_>,
        writer: &Writer<'_>,
        context: Context,
    ) -> Result<Message> {
        let mut input = command(
            "GitVcsDriver.readCurrentBranch",
            request.cwd,
            &["symbolic-ref", "--quiet", "--short", "HEAD"],
        );
        input.allow_non_zero_exit = true;
        let branch = self.run_git(input).await?;
        let branch = (branch.exit_code == 0).then(|| wire::js_trim(&branch.stdout));
        let policy = writing_policy(self, request.cwd, writer).await;
        let conventional = policy["kind"] == "conventional_commits";
        let mut input = json!({
            "cwd": request.cwd,
            "branch": branch,
            "projectId": writer.project_id,
            "stagedSummary": prompt_context(context.summary, 8_000),
            "stagedPatch": prompt_context(context.patch, 50_000),
            "policy": policy,
        });
        if request.feature_branch {
            input["includeBranch"] = json!(true);
        }
        let generated = writer
            .text
            .generate(Operation::CommitMessage, input)
            .await
            .map_err(|error| match error {
                TextError::Generation(error) => Failure {
                    message: format!(
                        "Text generation failed in {}: {}",
                        error.operation, error.detail
                    ),
                    data: error.encode(),
                },
                TextError::Other(detail) => Failure::git(
                    "GitManager.resolveCommitAndBranchSuggestion",
                    request.cwd,
                    detail,
                ),
            })?;
        let subject = generated["subject"]
            .as_str()
            .unwrap_or("Update project files");
        let subject = if conventional {
            conventional_subject(subject)
        } else {
            subject.to_owned()
        };
        Ok(Message {
            subject,
            body: wire::js_trim(generated["body"].as_str().unwrap_or_default()).to_owned(),
            branch: generated["branch"].as_str().map(str::to_owned),
        })
    }

    async fn create_branch(
        &self,
        request: &Request<'_>,
        message: &Message,
        progress: &mut Progress<'_, impl FnMut(Value) + Send>,
    ) -> Result<()> {
        let refs = self
            .git(
                "GitVcsDriver.listLocalBranchNames",
                request.cwd,
                &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads/"],
            )
            .await?;
        let preferred = feature_branch_name(message.branch.as_deref().unwrap_or(&message.subject));
        let branch = available_feature_branch(&refs.stdout, &preferred).ok_or_else(|| {
            Failure::manager(
                "runFeatureBranchStep",
                request.cwd,
                "No feature branch name is free. Choose a different branch name and retry.",
            )
        })?;
        self.git(
            "GitVcsDriver.createRef",
            request.cwd,
            &["branch", "--", &branch],
        )
        .await?;
        if let Err(error) = self
            .git(
                "GitVcsDriver.switchRef",
                request.cwd,
                &["switch", "--", &branch],
            )
            .await
        {
            // A failing post-checkout hook can leave HEAD on the new branch.
            if let Ok(head) = self
                .git(
                    "GitVcsDriver.readCurrentBranch",
                    request.cwd,
                    &["symbolic-ref", "--quiet", "--short", "HEAD"],
                )
                .await
                && wire::js_trim(&head.stdout) == branch
            {
                progress.branch = Some(branch);
            }
            return Err(error);
        }
        progress.branch = Some(branch);
        Ok(())
    }
}

fn available_feature_branch(refs: &str, preferred: &str) -> Option<String> {
    let names: HashSet<String> = refs.lines().map(str::to_lowercase).collect();
    let mut prefix = String::new();
    let mut parts = preferred.split('/').peekable();
    while let Some(part) = parts.next() {
        let base = if prefix.is_empty() {
            part.to_owned()
        } else {
            format!("{prefix}/{part}")
        };
        let mut candidates = std::iter::once(base.clone())
            .chain((2..=usize::MAX).map(|suffix| format!("{base}-{suffix}")));
        let last = parts.peek().is_none();
        prefix = candidates.find(|candidate| {
            !names.contains(candidate)
                && (!last
                    || !names
                        .iter()
                        .any(|name| name.starts_with(&format!("{candidate}/"))))
        })?;
    }
    Some(prefix)
}

fn conventional_subject(subject: &str) -> String {
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern uses balanced groups, escaped scope delimiters, and valid character ranges and anchors"
    )]
    static CAPITALIZED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([a-z]+(?:\([^)\n]*\))?!?: )([A-Z][a-z]*)([A-Z0-9a-z]|$|[^A-Za-z0-9])")
            .expect("a valid Conventional Commits pattern")
    });
    let Some(found) = CAPITALIZED.captures(subject) else {
        return subject.to_owned();
    };
    // Group 3 participates in every match, capturing an empty string at the end.
    if found[3].bytes().any(|byte| byte.is_ascii_alphanumeric()) {
        return subject.to_owned();
    }
    #[expect(
        clippy::expect_used,
        reason = "group 2 is the required description word and always starts with an ASCII capital"
    )]
    let word = found.get(2).expect("the required description word");
    let mut rewritten = subject.to_owned();
    rewritten.replace_range(word.range(), &word.as_str().to_ascii_lowercase());
    rewritten
}

pub(super) fn prompt_context(text: String, size: usize) -> String {
    let clipped = limit(&text, size);
    if clipped.len() == text.len() {
        text
    } else {
        format!("{clipped}\n\n[truncated]")
    }
}

pub(super) fn result(commit: Option<(&str, &str)>, branch: Option<&str>) -> Value {
    let (commit, toast) = match commit {
        Some((sha, subject)) => {
            let description = limit(subject, 72);
            let description = if subject == description {
                subject.to_owned()
            } else {
                format!("{}...", wire::js_trim(limit(subject, 69)))
            };
            (
                json!({"status": "created", "commitSha": sha, "subject": subject}),
                json!({
                    "title": format!("Committed {}", limit(sha, 7)),
                    "description": description,
                    "cta": {"kind": "run_action", "label": "Push", "action": {"kind": "push"}},
                }),
            )
        }
        None => (
            json!({"status": "skipped_no_changes"}),
            json!({"title": "Done", "cta": {"kind": "none"}}),
        ),
    };
    json!({
        "action": "commit",
        "branch": branch.map_or_else(|| json!({"status": "skipped_not_requested"}), |name| json!({"status": "created", "name": name})),
        "commit": commit,
        "push": {"status": "skipped_not_requested"},
        "pr": {"status": "skipped_not_requested"},
        "toast": toast,
    })
}

#[cfg(test)]
mod tests {
    use super::conventional_subject;

    #[test]
    fn conventional_subject_lowercases_at_description_boundaries() {
        for (subject, expected) in [
            ("feat: Add files", "feat: add files"),
            ("fix(core): Add", "fix(core): add"),
            ("fix!: Add", "fix!: add"),
            ("fix(core)!: Add", "fix(core)!: add"),
            ("fix(): Add", "fix(): add"),
            ("fix(한글): Add", "fix(한글): add"),
            ("feat: A", "feat: a"),
            ("feat: Add.", "feat: add."),
            ("feat: Add_more", "feat: add_more"),
            ("feat: Café", "feat: café"),
            ("feat: A🌱", "feat: a🌱"),
            ("feat: Add\n", "feat: add\n"),
        ] {
            assert_eq!(conventional_subject(subject), expected, "{subject:?}");
        }
    }

    #[test]
    fn conventional_subject_preserves_other_inputs() {
        for subject in [
            "",
            "Add files",
            "Feat: Add files",
            "feat:Add files",
            "feat:  Add files",
            "feat: ",
            "fix(core: Add",
            "fix(co\nre): Add",
            "fix(core)!!: Add",
            "feat: add files",
            "feat: API",
            "feat: GitHub",
            "feat: Add2",
            "feat: 2FA",
            "feat: Éclair",
            "feat: 한글",
        ] {
            assert_eq!(conventional_subject(subject), subject, "{subject:?}");
        }
    }
}
