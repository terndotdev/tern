//! `issues.detail` for a GitHub issue: the head a row shows, its body, its
//! latest comments and the pull requests that close it, for the Issues
//! page's detail panel.
//!
//! The part of upstream's `IssueDetail`
//! (`upstream/packages/contracts/src/issue.ts`) that tern reads. Nothing is
//! written through it, so it says the issue is read-only here and offers no
//! state to move it to.

use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_files::wire;
use tern_server_store::db::Database;
use tern_server_wire::Answer;

use super::github::Error;
use super::issue_list::summary;
use super::pull_list::actor;
use super::repository::Reads;
use super::workspace;

const METHOD: &str = "issues.detail";
/// The latest comments the detail carries.
const COMMENTS: u64 = 50;

const QUERY: &str = "query IssueDetail($owner:String!,$name:String!,$number:Int!,$comments:Int!){\
    viewer{login} \
    repository(owner:$owner name:$name){nameWithOwner issue(number:$number){\
    number title url state stateReason body createdAt updatedAt closedAt \
    author{login avatarUrl ... on User{name}} \
    assignees(first:10){nodes{login name avatarUrl}} \
    labels(first:20){nodes{name color description}} \
    milestone{number title dueOn} \
    comments(last:$comments){totalCount pageInfo{hasPreviousPage startCursor} \
    nodes{id body createdAt url author{login avatarUrl ... on User{name}}}} \
    closedByPullRequestsReferences(first:10 includeClosedPrs:true){\
    nodes{number title url state isDraft repository{nameWithOwner}}}}}}";

impl Reads {
    pub(super) async fn issue_detail(
        self: &Arc<Self>,
        db: Arc<Database>,
        input: Option<Value>,
    ) -> Answer {
        let Some((project, host, scope, number)) = input.as_ref().and_then(reference) else {
            return Answer::Defect(format!("{METHOD} payload does not match its schema"));
        };
        let Ok(repo) = self.route(&db, project, scope, host, false).await else {
            return failure(
                "unavailable",
                "The issue's repository is not one of this project's.".to_owned(),
            );
        };
        let title = workspace::project_title(&db, project).await;
        let response = self
            .client
            .graphql(
                &repo.host,
                QUERY,
                json!({
                    "owner": repo.owner, "name": repo.name,
                    "number": number, "comments": COMMENTS,
                }),
            )
            .await;
        let body = match response {
            Ok(response) => response.body,
            Err(error) => return failure(reason(&error), workspace::unreadable(&error)),
        };
        let data = &body["data"];
        let scope = data["repository"]["nameWithOwner"]
            .as_str()
            .unwrap_or(scope);
        match detail(
            &data["repository"]["issue"],
            data["viewer"]["login"].as_str(),
            repo.host.as_str(),
            scope,
            project,
            title.as_deref().unwrap_or(scope),
        ) {
            Some(detail) => Answer::Exit(Ok(detail)),
            None => failure(
                "not-found",
                "GitHub could not find the issue, or this account can't see it.".to_owned(),
            ),
        }
    }
}

/// `IssueRef`: the project whose credential reads it, the tracker, which is
/// GitHub here, the host, the repository and the issue's number.
fn reference(payload: &Value) -> Option<(&str, Option<&str>, &str, u64)> {
    let fields = wire::Fields::of(payload)?;
    let project = fields.trimmed_non_empty("projectId")?;
    if fields.trimmed_non_empty("tracker")? != "github" {
        return None;
    }
    let host = fields.optional_trimmed_non_empty("host")?;
    let scope = fields.trimmed_non_empty("scope")?;
    let number = fields
        .trimmed_non_empty("key")?
        .trim_start_matches('#')
        .parse::<u64>()
        .ok()
        .filter(|number| (1..=i32::MAX as u64).contains(number))?;
    Some((project, host, scope, number))
}

fn detail(
    node: &Value,
    viewer: Option<&str>,
    host: &str,
    scope: &str,
    project: &str,
    project_title: &str,
) -> Option<Value> {
    let mut detail = summary(node, host, scope, project, project_title)?;
    let comments = &node["comments"];
    detail["body"] = json!(node["body"].as_str().unwrap_or(""));
    detail["viewer"] = json!(viewer);
    detail["writable"] = json!(false);
    detail["states"] = json!([]);
    detail["events"] = json!([]);
    detail["comments"] = json!(
        comments["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|comment| Some(json!({
                "id": comment["id"].as_str()?,
                "author": actor(&comment["author"]),
                "body": comment["body"].as_str().unwrap_or(""),
                "createdAt": comment["createdAt"].as_str()?,
                "url": comment["url"].as_str(),
            })))
            .collect::<Vec<_>>()
    );
    detail["commentsCursor"] = match comments["pageInfo"]["hasPreviousPage"] == true {
        true => json!(comments["pageInfo"]["startCursor"].as_str()),
        false => Value::Null,
    };
    detail["linkedPullRequests"] = json!(
        node["closedByPullRequestsReferences"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|pr| {
                let state = match pr["state"].as_str()? {
                    "OPEN" => "open",
                    "MERGED" => "merged",
                    "CLOSED" => "closed",
                    _ => return None,
                };
                Some(json!({
                    "repository": pr["repository"]["nameWithOwner"].as_str()?,
                    "number": pr["number"].as_u64()?,
                    "title": pr["title"].as_str()?,
                    "url": pr["url"].as_str()?,
                    "state": state,
                    "isDraft": pr["isDraft"] == true,
                }))
            })
            .collect::<Vec<_>>()
    );
    Some(detail)
}

fn reason(error: &Error) -> &'static str {
    if workspace::signed_out(error) {
        "signed-out"
    } else if matches!(error, Error::NotFound) {
        "not-found"
    } else if matches!(error, Error::RateLimit { .. }) {
        "rate-limited"
    } else {
        "failed"
    }
}

fn failure(reason: &str, detail: String) -> Answer {
    Answer::Exit(Err(json!({
        "_tag": "IssueOperationError", "operation": "detail",
        "reason": reason, "detail": detail,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_reads_only_a_github_issue_by_its_number() {
        let payload = json!({"projectId": "p1", "tracker": "github", "scope": "a/b", "key": "#12"});
        assert_eq!(reference(&payload), Some(("p1", None, "a/b", 12)));
        let linear = json!({"projectId": "p1", "tracker": "linear", "scope": "ENG", "key": "12"});
        assert_eq!(reference(&linear), None);
        let word = json!({"projectId": "p1", "tracker": "github", "scope": "a/b", "key": "ENG-1"});
        assert_eq!(reference(&word), None);
    }

    #[test]
    fn a_detail_keeps_its_comments_and_says_where_older_ones_carry_on() {
        let node = json!({
            "number": 12, "title": "Crash", "url": "u", "state": "OPEN", "body": "It crashes.",
            "createdAt": "2026-12-01T00:00:00Z", "updatedAt": "2026-12-02T00:00:00Z",
            "comments": {
                "totalCount": 60,
                "pageInfo": {"hasPreviousPage": true, "startCursor": "Y3Vy"},
                "nodes": [{"id": "c1", "body": "Same here", "createdAt": "2026-12-02T00:00:00Z",
                    "author": {"login": "octocat"}}],
            },
            "closedByPullRequestsReferences": {"nodes": [
                {"number": 3, "title": "Fix", "url": "p", "state": "MERGED",
                 "repository": {"nameWithOwner": "a/b"}},
            ]},
        });
        let read = detail(&node, Some("octocat"), "github.com", "a/b", "p1", "Tern")
            .expect("an issue GitHub found");
        assert_eq!(read["body"], "It crashes.");
        assert_eq!(read["commentCount"], 60);
        assert_eq!(read["comments"][0]["author"]["login"], "octocat");
        assert_eq!(read["commentsCursor"], "Y3Vy");
        assert_eq!(read["linkedPullRequests"][0]["state"], "merged");
        assert_eq!(read["writable"], false);
        assert!(detail(&Value::Null, None, "github.com", "a/b", "p1", "Tern").is_none());
    }
}
