//! The pull requests a run publishes from its worktrees, once a person confirmed each.

use serde_json::{Value, json};
use tern_server_workflow_model::pull_request::{Draft, PUBLISH, Planned, Published, PullRequests};

use super::Workspaces;
use super::changes::{REVISION, size};
use crate::workflows::engine::StepCall;

/// The input that says whether a new pull request is opened as a draft.
pub const AS_DRAFT: &str = "draft";
/// The field with what a person confirms, all of it, which an approval names.
pub const DRAFT: &str = "draft";
/// The input with the answer to the question that shows it.
pub const CONFIRMED: &str = "confirmed";

impl Workspaces {
    /// What would be published of the changes `call` was given, with the question that shows it.
    /// `Err` when they are not in the worktree as they were read, or no pull request could be made
    /// of them.
    pub(in crate::workflows) async fn prepared(
        &self,
        pull_requests: &dyn PullRequests,
        call: &StepCall,
    ) -> Result<Value, String> {
        let given = |name: &str| call.input.get(name).and_then(Value::as_str);
        let changes = &call.input["changes"];
        let revision = &changes[REVISION];
        self.unchanged(&call.run_id, revision).await?;
        let [name, commit, tree] =
            ["worktree", "commit", "tree"].map(|key| revision[key].as_str().unwrap_or_default());
        let path = self.usable(&call.run_id, name).await?.path;
        let base = given("base").map(str::trim).filter(|base| !base.is_empty());
        let as_draft = call.input.get(AS_DRAFT) == Some(&Value::Bool(true));
        let Planned {
            route,
            commits,
            uncommitted,
        } = pull_requests
            .plan(&path, [commit, tree], base, as_draft)
            .await?;
        let (title, body) = (given("title"), given("body"));
        let draft = Draft::new(
            [name, commit, tree],
            route,
            title.unwrap_or_default(),
            body.unwrap_or_default(),
        )?;
        Ok(json!({
            "title": draft.title(),
            "text": draft.text(&size(changes), &commits, uncommitted),
            DRAFT: draft,
        }))
    }

    /// Publishes what a person confirmed, and says what became of it. The plan leads here from
    /// nothing but that answer, and nothing is sent when it is none.
    pub(in crate::workflows) async fn published(
        &self,
        pull_requests: &dyn PullRequests,
        call: &StepCall,
    ) -> Result<Value, String> {
        let answer = &call.input[CONFIRMED];
        let is = |key: &str, expected: &str| answer[key] == expected;
        let by_a_person = answer["by"]["sessionId"].is_string();
        let confirmed = is("outcome", "answered") && is("choice", PUBLISH) && by_a_person;
        let draft = confirmed
            .then(|| serde_json::from_value::<Draft>(answer["approves"].clone()).ok())
            .flatten()
            .ok_or("no person confirmed the pull request, so nothing was published.")?;
        let path = self.usable(&call.run_id, &draft.worktree).await?.path;
        let Published {
            number,
            url,
            commit,
            at,
        } = pull_requests.publish(&path, &draft, false).await?;
        let route = draft.route;
        Ok(json!({
            "result": if route.number.is_some() { "updated" } else { "opened" },
            "url": url,
            "number": number,
            "repository": route.repository,
            "branch": route.branch,
            "base": route.base,
            "commit": commit,
            "title": draft.title,
            "publishedAt": at,
        }))
    }
}
