//! GitHub repository selection, open-PR lookup, creation and update for the Git action and for
//! workflows.

use std::sync::Arc;

use hyper::Method;
use serde_json::{Value, json};
use tern_server_workflow_model::pull_request::Draft;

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
            .existing_or_draft()
            .await?
            .map(|(existing, _)| existing))
    }

    /// The branch's open pull request, and whether it is a draft.
    pub async fn existing_or_draft(&self) -> Result<Option<(Value, bool)>, Error> {
        Ok(self
            .reads
            .read_head(&self.target, &self.branch, true)
            .await?
            .into_iter()
            .find(|row| {
                self.head.matches_pull_request_head(row) && row["headRefName"] == self.branch
            })
            .map(|row| {
                let existing = json!({
                    "status": "opened_existing",
                    "url": row["url"],
                    "number": row["number"],
                    "baseBranch": row["baseRefName"],
                    "headBranch": row["headRefName"],
                    "title": row["title"],
                });
                (existing, row["isDraft"] == true)
            }))
    }

    pub async fn create(&self, base: &str, generated: &Value) -> Result<Value, Error> {
        let row = self
            .open(base, &generated["title"], &generated["body"], false)
            .await?;
        let mut result = json!({"status": "created"});
        if let (Some(number), Some(url)) = (row["number"].as_u64(), row["html_url"].as_str())
            && number > 0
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

    /// Opens the pull request, as a `draft` or not, and answers it as GitHub's REST API has it.
    async fn open(
        &self,
        base: &str,
        title: &Value,
        body: &Value,
        draft: bool,
    ) -> Result<Value, Error> {
        let head = if self.cross_repository() {
            format!("{}:{}", self.head.owner, self.branch)
        } else {
            self.branch.clone()
        };
        let mut request = json!({"base": base, "head": head, "title": title, "body": body, "maintainer_can_modify": true});
        if self.cross_repository() && self.head.owner.eq_ignore_ascii_case(&self.target.owner) {
            request["head_repo"] = json!(self.head.name);
        }
        if draft {
            request["draft"] = json!(true);
        }
        let response = self
            .reads
            .client
            .post(
                &self.target.host,
                &format!("{}/pulls", self.path()),
                request,
            )
            .await?;
        Ok(response.body)
    }

    /// The repository the pull request is in, and the one its branch is pushed to.
    pub fn repositories(&self) -> [String; 2] {
        [self.target.in_full(), self.head.in_full()]
    }

    /// Whether the pull request's repository has the branch `name`.
    pub async fn has_branch(&self, name: &str) -> Result<bool, Error> {
        let query = "query PullRequestBase($owner:String!,$name:String!,$branch:String!){\
            repository(owner:$owner name:$name){ref(qualifiedName:$branch){name}}}";
        let variables = json!({
            "owner": self.target.owner, "name": self.target.name,
            "branch": format!("refs/heads/{name}"),
        });
        let client = &self.reads.client;
        let answer = client.graphql(&self.target.host, query, variables).await?;
        Ok(!answer.body["data"]["repository"]["ref"].is_null())
    }

    /// Has the pull request of the branch say what the `draft` does, and answers it as GitHub's
    /// REST API has it. Updates the one that is `existing`, which stays a draft or not, and opens one
    /// otherwise.
    pub async fn save(&self, existing: Option<&Value>, draft: &Draft) -> Result<Value, Error> {
        let (base, title, body) = (&draft.route.base, json!(draft.title), json!(draft.body));
        let Some(existing) = existing else {
            return self.open(base, &title, &body, draft.route.draft).await;
        };
        let mut request = json!({ "title": title });
        if !draft.body.is_empty() {
            request["body"] = body;
        }
        if existing["baseBranch"] != *base {
            request["base"] = json!(base);
        }
        let path = format!("{}/pulls/{}", self.path(), existing["number"]);
        let client = self.reads.client.authorize(&self.target.host).await?;
        let response = client.write_issue(&path, Method::PATCH, request).await?;
        Ok(response.body)
    }
}
