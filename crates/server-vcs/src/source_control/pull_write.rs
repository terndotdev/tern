//! GitHub repository selection, open-PR lookup and creation for the Git action.

use std::sync::Arc;

use serde_json::{Value, json};

use super::github::Error;
use super::repository::{Reads, Repository};

pub(crate) struct PullWriter {
    reads: Arc<Reads>,
    target: Repository,
    head: Repository,
    pub branch: String,
    pub base_remote: String,
}

impl PullWriter {
    pub(super) async fn new(
        reads: Arc<Reads>,
        cwd: &str,
        remote: &str,
        branch: &str,
    ) -> Result<Self, Error> {
        let remotes = reads.remotes(cwd).await;
        let target = reads
            .target(cwd, &remotes)
            .await
            .ok_or(Error::InvalidRequest)?;
        let base_remote = remotes
            .iter()
            .find(|entry| entry.repository == target)
            .map(|entry| entry.name.clone())
            .ok_or(Error::InvalidRequest)?;
        let fetch = remotes
            .into_iter()
            .find(|entry| entry.name == remote)
            .map(|entry| entry.repository)
            .ok_or(Error::InvalidRequest)?;
        let urls = reads
            .git(
                cwd,
                &["config", "--get-all", &format!("remote.{remote}.pushurl")],
            )
            .await;
        let mut pushed = urls
            .as_deref()
            .unwrap_or_default()
            .lines()
            .map(Repository::parse);
        let head = match pushed.next() {
            Some(Some(head)) if pushed.all(|other| other.as_ref() == Some(&head)) => head,
            None => fetch,
            _ => return Err(Error::InvalidRequest),
        };
        if head.host != target.host {
            return Err(Error::InvalidRequest);
        }
        for part in [&target.owner, &target.name, &head.owner, &head.name] {
            if matches!(part.as_str(), "." | "..")
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            {
                return Err(Error::InvalidRequest);
            }
        }
        Ok(Self {
            reads,
            target,
            head,
            branch: branch.to_owned(),
            base_remote,
        })
    }

    pub fn cross_repository(&self) -> bool {
        !self.target.owner.eq_ignore_ascii_case(&self.head.owner)
            || !self.target.name.eq_ignore_ascii_case(&self.head.name)
    }

    fn path(&self) -> String {
        format!("/repos/{}/{}", self.target.owner, self.target.name)
    }

    pub async fn default_branch(&self) -> Option<String> {
        let response = self
            .reads
            .client
            .get(&self.target.host, &self.path())
            .await
            .ok()?;
        response.body["default_branch"].as_str().map(str::to_owned)
    }

    pub async fn existing(&self) -> Result<Option<Value>, Error> {
        Ok(self
            .reads
            .read_head(&self.target, &self.branch, true)
            .await?
            .into_iter()
            .find(|row| {
                self.head.matches_pull_request_head(row) && row["headRefName"] == self.branch
            })
            .map(|row| {
                json!({
                    "status": "opened_existing",
                    "url": row["url"],
                    "number": row["number"],
                    "baseBranch": row["baseRefName"],
                    "headBranch": row["headRefName"],
                    "title": row["title"],
                })
            }))
    }

    pub async fn create(&self, base: &str, generated: &Value) -> Result<Value, Error> {
        let head = if self.cross_repository() {
            format!("{}:{}", self.head.owner, self.branch)
        } else {
            self.branch.clone()
        };
        let mut body = json!({"base": base, "head": head, "title": generated["title"], "body": generated["body"], "maintainer_can_modify": true});
        if self.cross_repository() && self.head.owner.eq_ignore_ascii_case(&self.target.owner) {
            body["head_repo"] = json!(self.head.name);
        }
        let response = self
            .reads
            .client
            .post(&self.target.host, &format!("{}/pulls", self.path()), body)
            .await?;
        let mut result = json!({"status": "created"});
        if let (Some(number), Some(url)) = (
            response.body["number"].as_u64(),
            response.body["html_url"].as_str(),
        ) && number > 0
            && !url.is_empty()
        {
            result["url"] = json!(url);
            result["number"] = json!(number);
        }
        result["baseBranch"] = json!(base);
        result["headBranch"] = json!(self.branch);
        result["title"] = generated["title"].clone();
        Ok(result)
    }
}
