//! A new worktree's submodules, which `git worktree add` leaves empty
//! (`GitVcsDriverCore.createWorktree`'s submodule step).

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use super::run::{Call, Result};
use super::{Worktrees, project_setting};
use tern_server_files::node;

impl Worktrees {
    /// `worktree add` leaves submodules empty. They are initialized as the project's
    /// `worktreeSubmodules` setting says, else `tern.json` on the new `HEAD`, else recursively;
    /// a failure leaves them as far as they got.
    pub(super) async fn init_submodules(
        &self,
        project_id: &str,
        path: &str,
        settings: &Value,
        timeout: Duration,
    ) {
        let has_submodules = self
            .git(Call::new(
                "GitVcsDriver.createWorktree.findSubmodules",
                path,
                &["cat-file", "-e", "HEAD:.gitmodules"],
            ))
            .await
            .is_ok();
        if !has_submodules {
            return;
        }
        let mode = match project_setting(settings, project_id, "worktreeSubmodules").as_str() {
            Some(mode) => mode.to_owned(),
            None => {
                let file = self.project_file(path, "HEAD").await.ok().flatten();
                file.and_then(|(_, file)| file.submodules)
                    .unwrap_or_else(|| "recursive".to_owned())
            }
        };
        if mode == "none" {
            return;
        }
        let recursive = mode == "recursive";
        let initialized = async {
            {
                let _guard = self.config_lock(path).await?;
                self.git(Call::new(
                    "GitVcsDriver.createWorktree.initSubmodules",
                    path,
                    &["submodule", "init"],
                ))
                .await?;
            }
            self.update_submodules(path, recursive, &[], timeout).await
        }
        .await;
        let Err(error) = initialized else {
            return;
        };
        tracing::warn!(path, error = %error.message, "worktree submodule checkout failed; submodules may be incomplete");
        // One failed clone stops Git before it checks out any submodule; check out the ones
        // that did clone on their own.
        if let Err(error) = self
            .check_out_cloned_submodules(path, recursive, timeout)
            .await
        {
            tracing::warn!(path, error = %error.message, "could not check out the submodules that did clone");
        }
    }

    async fn update_submodules(
        &self,
        path: &str,
        recursive: bool,
        paths: &[String],
        timeout: Duration,
    ) -> Result<()> {
        let mut args = vec!["submodule", "update", "--init"];
        if recursive {
            args.push("--recursive");
        }
        if !paths.is_empty() {
            args.extend(["--force", "--"]);
            args.extend(paths.iter().map(String::as_str));
        }
        self.git(
            Call::new("GitVcsDriver.createWorktree.updateSubmodules", path, &args).timeout(timeout),
        )
        .await
        .map(drop)
    }

    async fn check_out_cloned_submodules(
        &self,
        path: &str,
        recursive: bool,
        timeout: Duration,
    ) -> Result<()> {
        // Records are `submodule.<name>.path\n<path>`, read from HEAD as sparse patterns can
        // leave `.gitmodules` out of the working tree.
        let records = self
            .stdout(Call::new(
                "GitVcsDriver.createWorktree.listSubmodules",
                path,
                &[
                    "config",
                    "-z",
                    "--blob",
                    "HEAD:.gitmodules",
                    "--get-regexp",
                    "^submodule\\..*\\.path$",
                ],
            ))
            .await?;
        let cloned: Vec<String> = records
            .split('\0')
            .filter_map(|record| record.split_once('\n').map(|(_, path)| path.to_owned()))
            .filter(|submodule| Path::new(&node::join(&[path, submodule, ".git"])).exists())
            .collect();
        if cloned.is_empty() {
            return Ok(());
        }
        self.update_submodules(path, recursive, &cloned, timeout)
            .await
    }
}
