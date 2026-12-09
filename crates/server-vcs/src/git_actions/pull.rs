use serde_json::{Value, json};
use tern_server_text_generation::{Error as TextError, Operation};

use crate::source_control::pull_write::PullWriter;
use crate::worktrees::project_setting;

use super::commit::prompt_context;
use super::policy::writing_policy;
use super::{Failure, GitActions, Progress, Result, Writer, command, limit, wire};

const PR: &str = "runPrStep";

pub(super) struct PullPlan {
    pub writer: PullWriter,
    pub base: String,
    base_ref: String,
}

impl GitActions {
    pub(super) async fn plan_pull(&self, cwd: &str, branch: &str, writer: PullWriter) -> PullPlan {
        let explicit = self
            .config(cwd, &format!("branch.{branch}.t3-merge-base-ref"))
            .await
            .filter(|reference| {
                reference.starts_with("refs/heads/") || reference.starts_with("refs/remotes/")
            });
        let named = self
            .config(cwd, &format!("branch.{branch}.t3-merge-base"))
            .await;
        let mut refs = Vec::new();
        refs.extend(explicit);
        if let Some(named) = named {
            if named.starts_with("refs/heads/") || named.starts_with("refs/remotes/") {
                refs.push(named);
            } else {
                refs.push(format!("refs/heads/{named}"));
                refs.push(format!("refs/remotes/{named}"));
            }
        }
        for reference in refs {
            if let Some(sha) = self.revision(cwd, &reference).await {
                let name = reference
                    .strip_prefix("refs/heads/")
                    .or_else(|| {
                        reference
                            .strip_prefix("refs/remotes/")?
                            .split_once('/')
                            .map(|(_, name)| name)
                    })
                    .unwrap_or(&reference);
                return PullPlan {
                    writer,
                    base: name.to_owned(),
                    base_ref: sha,
                };
            }
        }
        let primary = &writer.base_remote;
        let tracked = match self.tracked(cwd, branch).await {
            Some(up) if !writer.cross_repository() && up.branch != writer.branch => Some(up.branch),
            _ => None,
        };
        let base = match tracked {
            Some(branch) => branch,
            None => match writer.default_branch().await {
                Some(branch) => branch,
                None => self
                    .default_branch(cwd, primary)
                    .await
                    .unwrap_or_else(|| "main".into()),
            },
        };
        let remote_ref = format!("refs/remotes/{primary}/{base}");
        let base_ref = match self.revision(cwd, &remote_ref).await {
            Some(sha) => sha,
            None => self
                .revision(cwd, &format!("refs/heads/{base}"))
                .await
                .unwrap_or(remote_ref),
        };
        PullPlan {
            writer,
            base,
            base_ref,
        }
    }

    async fn revision(&self, cwd: &str, reference: &str) -> Option<String> {
        self.read(
            cwd,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &format!("{reference}^{{commit}}"),
            ],
        )
        .await
    }

    pub(super) async fn open_pull(
        &self,
        cwd: &str,
        plan: PullPlan,
        writer: &Writer<'_>,
        progress: &mut Progress<'_, impl FnMut(Value) + Send>,
    ) -> Result<Value> {
        progress.phase("pr", "Preparing PR...");
        let existing = plan
            .writer
            .existing()
            .await
            .map_err(|error| Failure::manager(PR, cwd, error.to_string()))?;
        if let Some(existing) = existing {
            return Ok(existing);
        }
        progress.phase("pr", "Generating PR content...");
        let range = format!("{}..HEAD", plan.base_ref);
        let diff = format!("{}...HEAD", plan.base_ref);
        let commits = [
            "log",
            "--oneline",
            "--no-color",
            "--no-decorate",
            "--no-show-signature",
            "--end-of-options",
            &range,
        ];
        let summary = [
            "-c",
            "diff.relative=false",
            "diff",
            "--stat",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--end-of-options",
            &diff,
        ];
        let patch = [
            "-c",
            "diff.relative=false",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--patch",
            "--minimal",
            "--end-of-options",
            &diff,
        ];
        let (commits, summary, patch, policy) = tokio::join!(
            self.git("GitVcsDriver.readRangeContext.log", cwd, &commits),
            self.git("GitVcsDriver.readRangeContext.diffStat", cwd, &summary),
            self.git("GitVcsDriver.readRangeContext.diffPatch", cwd, &patch),
            writing_policy(self, cwd, writer),
        );
        let mut input = json!({
            "cwd": cwd,
            "projectId": writer.project_id,
            "baseBranch": plan.base,
            "headBranch": plan.writer.branch,
            "commitSummary": prompt_context(commits?.stdout, 20_000),
            "diffSummary": prompt_context(summary?.stdout, 20_000),
            "diffPatch": prompt_context(patch?.stdout, 60_000),
            "policy": policy,
            "threadContext": writer.pull_context["threadContext"],
            "producedBy": writer.pull_context["producedBy"],
        });
        let settings = project_setting(
            writer.settings,
            writer.project_id.unwrap_or(""),
            "sourceControlWritingStyle",
        );
        if settings["followChangeRequestTemplates"] != false
            && let Some(template) = self.pull_template(cwd, &plan.base_ref).await
        {
            input["changeRequestTemplate"] = json!(template);
        }
        let generated = writer
            .text
            .generate(writer.bridge, Operation::PrContent, input)
            .await
            .map_err(|error| match error {
                TextError::Generation(error) => Failure {
                    message: format!(
                        "Text generation failed in {}: {}",
                        error.operation, error.detail
                    ),
                    data: error.encode(),
                },
                TextError::Other(detail) => Failure::manager(PR, cwd, detail),
            })?;
        progress.phase("pr", "Creating pull request...");
        match plan.writer.create(&plan.base, &generated).await {
            Ok(created) => Ok(created),
            Err(error) => {
                // A concurrent opener may create the same head between the lookup and POST.
                if let Ok(Some(existing)) = plan.writer.existing().await {
                    return Ok(existing);
                }
                Err(Failure::manager(PR, cwd, error.to_string()))
            }
        }
    }

    async fn pull_template(&self, cwd: &str, base: &str) -> Option<String> {
        let roots = [".github/", "", "docs/"];
        let names = [
            "pull_request_template.md",
            "PULL_REQUEST_TEMPLATE.md",
            "pull_request_template.txt",
            "PULL_REQUEST_TEMPLATE.txt",
        ];
        let tree = self
            .git(
                "GitVcsDriver.readPullTemplate",
                cwd,
                &["ls-tree", "-r", "-z", "--full-tree", base],
            )
            .await
            .ok()?;
        if tree.stdout_truncated {
            return None;
        }
        let files = tree
            .stdout
            .split('\0')
            .filter_map(|record| {
                let (meta, path) = record.split_once('\t')?;
                let (mode, oid) = meta.split_once(" blob ")?;
                matches!(mode, "100644" | "100755").then_some((path, oid))
            })
            .collect::<Vec<_>>();
        for root in roots {
            let candidates = names.map(|name| format!("{root}{name}"));
            for name in &candidates {
                if let Some((_, oid)) = files.iter().find(|(path, _)| *path == name)
                    && let Some(text) = self.template_blob(cwd, oid).await
                {
                    return Some(text);
                }
            }
            for (path, oid) in &files {
                if candidates
                    .iter()
                    .any(|name| !path.eq(&name.as_str()) && path.eq_ignore_ascii_case(name))
                    && let Some(text) = self.template_blob(cwd, oid).await
                {
                    return Some(text);
                }
            }
        }
        for root in roots {
            for dir in ["PULL_REQUEST_TEMPLATE/", "pull_request_template/"] {
                let prefix = format!("{root}{dir}");
                let mut template = None;
                for (path, oid) in &files {
                    if path.strip_prefix(&prefix).is_some_and(|name| {
                        !name.contains('/')
                            && name.rsplit_once('.').is_some_and(|(_, ext)| {
                                ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("txt")
                            })
                    }) && let Some(text) = self.template_blob(cwd, oid).await
                        && template.replace(text).is_some()
                    {
                        return None;
                    }
                }
                if template.is_some() {
                    return template;
                }
            }
        }
        None
    }

    async fn template_blob(&self, cwd: &str, oid: &str) -> Option<String> {
        let mut input = command(
            "GitVcsDriver.readPullTemplate",
            cwd,
            &["cat-file", "blob", oid],
        );
        input.max_output_bytes = 8_000;
        let output = self.run_git(input).await.ok()?;
        let text = wire::js_trim(&output.stdout);
        if text.is_empty() {
            return None;
        }
        Some(if output.stdout_truncated {
            format!("{text}\n\n[truncated]")
        } else {
            text.to_owned()
        })
    }
}

pub(super) fn pull_toast(pr: &Value) -> Value {
    let action = if pr["status"] == "created" {
        "Created"
    } else {
        "Opened"
    };
    let number = pr["number"]
        .as_u64()
        .map_or(String::new(), |number| format!(" #{number}"));
    let cta = pr["url"].as_str().map_or_else(
        || json!({"kind": "none"}),
        |url| json!({"kind": "open_pr", "label": "View PR", "url": url}),
    );
    let heading = format!("{action} PR{number}");
    match pr["title"].as_str().filter(|title| !title.is_empty()) {
        Some(title) => {
            let description = if limit(title, 72) == title {
                title.to_owned()
            } else {
                format!("{}...", wire::js_trim(limit(title, 69)))
            };
            json!({"title": heading, "description": description, "cta": cta})
        }
        None => json!({"title": heading, "cta": cta}),
    }
}
