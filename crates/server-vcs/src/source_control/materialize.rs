//! Resolve a GitHub pull request and the configured remote that can serve its head.

use serde_json::{Value, json};

use super::SourceControl;
use super::github::Error;
use super::pulls::{Reference, reference_of, resolve_error, state};
use super::repository::Repository;

pub(crate) struct PullHead {
    pub summary: Value,
    pub remote: String,
    pub tracking: Option<String>,
    pub oid: String,
    pub fork: bool,
    pub fork_remote: Option<(String, String)>,
}

impl SourceControl {
    pub(crate) async fn pull_head(&self, cwd: &str, reference: &str) -> Result<PullHead, Value> {
        let provider = || {
            json!({
                "_tag": "SourceControlProviderError", "provider": "unknown", "operation": "getChangeRequest",
                "cwd": cwd, "reference": reference, "detail": "No unknown source control provider is registered.",
            })
        };
        let (reads, _) = self.github.get().ok_or_else(provider)?;
        let remotes = reads.remotes(cwd).await;
        let base = reads.target(cwd, &remotes).await.ok_or_else(provider)?;
        let (repo, row) = match reference_of(reference) {
            Reference::Number(number) => (base.clone(), reads.read_number(&base, number).await),
            Reference::Url { repository, number } => {
                // A checkout must be of the base or a known fork of the repository on disk.
                if !remotes.iter().any(|remote| remote.repository == repository) {
                    return Err(resolve_error(cwd, reference, &Error::NotFound));
                }
                let row = reads.read_number(&repository, number).await;
                (repository, row)
            }
            Reference::Branch(head) => {
                (base.clone(), reads.read_branch_reference(&base, head).await)
            }
        };
        let row = row.map_err(|error| resolve_error(cwd, reference, &error))?;
        let malformed = || resolve_error(cwd, reference, &Error::InvalidJson);
        let oid = row["headRefOid"]
            .as_str()
            .filter(|oid| {
                matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .ok_or_else(malformed)?
            .to_owned();
        let remote = remotes
            .iter()
            .find(|remote| remote.repository == repo)
            .ok_or_else(provider)?
            .name
            .clone();
        let fork = row["isCrossRepository"] == true;
        let fork_repository = fork
            .then(|| {
                Repository::named(
                    repo.host.clone(),
                    row["headRepository"]["nameWithOwner"].as_str()?,
                )
            })
            .flatten();
        let tracking = if fork {
            fork_repository
                .as_ref()
                .and_then(|head| remotes.iter().find(|remote| &remote.repository == head))
                .map(|remote| remote.name.clone())
        } else {
            Some(remote.clone())
        };
        let fork_remote = fork_repository
            .filter(|head| {
                tracking.is_none()
                    && [&head.owner, &head.name].iter().all(|part| {
                        !matches!(part.as_str(), "." | "..")
                            && part
                                .bytes()
                                .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
                    })
            })
            .map(|head| {
                let url = format!("https://{}/{}/{}.git", head.host, head.owner, head.name);
                (head.owner, url)
            });
        let summary = json!({
            "number": row["number"], "title": row["title"], "url": row["url"],
            "baseBranch": row["baseRefName"], "headBranch": row["headRefName"], "state": state(&row),
        });
        Ok(PullHead {
            summary,
            remote,
            tracking,
            oid,
            fork,
            fork_remote,
        })
    }
}
