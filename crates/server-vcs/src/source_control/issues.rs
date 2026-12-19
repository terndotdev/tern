//! The open issues of a project's GitHub repository, with the pull
//! requests that close each one. tern's own method, `workBoard.issues`,
//! named for the work board tern had, which upstream never had. The app
//! no longer reads it; it stays so an older app still gets its answer.

use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_files::wire;
use tern_server_store::db::Database;
use tern_server_wire::Answer;

use super::github::Error;
use super::pulls::project_root;
use super::repository::Reads;

const METHOD: &str = "workBoard.issues";
/// Issues GitHub sends in one page, its most.
const PAGE: u64 = 100;
/// Pages read at most, so a repository with thousands of open issues costs
/// a bounded read; the answer says when it stopped short.
const MAX_PAGES: usize = 5;

const QUERY: &str = "query WorkBoardIssues($owner:String!,$name:String!,$first:Int!,$after:String){\
    viewer{login} \
    repository(owner:$owner name:$name){nameWithOwner url \
    issues(first:$first after:$after states:OPEN orderBy:{field:CREATED_AT direction:ASC}){\
    pageInfo{hasNextPage endCursor} \
    nodes{number title url updatedAt \
    labels(first:20){nodes{name color}} \
    milestone{number title dueOn openIssues:issues(states:OPEN){totalCount} closedIssues:issues(states:CLOSED){totalCount}} \
    assignees(first:10){nodes{login}} \
    closedByPullRequestsReferences(first:10 includeClosedPrs:true){nodes{number url state}}}}}}";

impl Reads {
    pub(super) async fn work_board_issues(
        &self,
        db: Arc<Database>,
        input: Option<Value>,
    ) -> Answer {
        let Some(project) = input
            .as_ref()
            .and_then(wire::Fields::of)
            .and_then(|input| input.trimmed_non_empty("projectId").map(str::to_owned))
        else {
            return Answer::Defect(format!("{METHOD} payload does not match its schema"));
        };
        let Some(cwd) = project_root(&db, &project).await else {
            return failure(
                "no-repository",
                "The server does not know this project.".to_owned(),
            );
        };
        let Some(repo) = self.repository(&cwd).await else {
            return failure("no-repository", format!("{cwd} has no GitHub remote."));
        };
        let mut pages = Vec::new();
        let mut after: Option<String> = None;
        let mut truncated = false;
        for page in 0..MAX_PAGES {
            let result = self
                .client
                .graphql(
                    &repo.host,
                    QUERY,
                    json!({
                        "owner": repo.owner, "name": repo.name,
                        "first": PAGE, "after": after,
                    }),
                )
                .await;
            let body = match result {
                Ok(response) => response.body,
                Err(error) => return failed(&error),
            };
            let data = &body["data"];
            if data["repository"].is_null() {
                return failed(&Error::NotFound);
            }
            let info = &data["repository"]["issues"]["pageInfo"];
            let more = info["hasNextPage"] == true;
            after = info["endCursor"].as_str().map(str::to_owned);
            pages.push(body["data"].clone());
            if !more || after.is_none() {
                break;
            }
            truncated = page + 1 == MAX_PAGES;
        }
        Answer::Exit(Ok(issues(&pages, truncated)))
    }
}

/// The answer, from the pages GitHub sent: each open issue that is not a
/// pull request, once, in the order GitHub listed them.
fn issues(pages: &[Value], truncated: bool) -> Value {
    let Some(first) = pages.first() else {
        return json!({"repository": "", "url": "", "issues": [], "truncated": truncated});
    };
    let mut seen = std::collections::HashSet::new();
    let mut issues = Vec::new();
    for page in pages {
        let nodes = page["repository"]["issues"]["nodes"].as_array();
        for node in nodes.into_iter().flatten() {
            let (Some(number), Some(title), Some(url)) = (
                node["number"].as_u64(),
                node["title"].as_str(),
                node["url"].as_str(),
            ) else {
                continue;
            };
            if !seen.insert(number) {
                continue;
            }
            let names = |list: &Value, field: &str| -> Vec<Value> {
                list["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|node| node[field].as_str().map(|text| json!(text)))
                    .collect()
            };
            let labels: Vec<Value> = node["labels"]["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|label| {
                    let name = label["name"].as_str()?;
                    Some(json!({"name": name, "color": label["color"].as_str()}))
                })
                .collect();
            let milestone = node["milestone"]["number"].as_u64().and_then(|number| {
                let title = node["milestone"]["title"].as_str()?;
                Some(json!({
                    "number": number, "title": title,
                    "dueOn": node["milestone"]["dueOn"].as_str(),
                    "openIssues": node["milestone"]["openIssues"]["totalCount"].as_u64(),
                    "closedIssues": node["milestone"]["closedIssues"]["totalCount"].as_u64(),
                }))
            });
            let pull_requests: Vec<Value> = node["closedByPullRequestsReferences"]["nodes"]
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
                        "number": pr["number"].as_u64()?,
                        "url": pr["url"].as_str()?,
                        "state": state,
                    }))
                })
                .collect();
            issues.push(json!({
                "number": number, "title": title, "url": url,
                "labels": labels, "milestone": milestone,
                "assignees": names(&node["assignees"], "login"),
                "updatedAt": node["updatedAt"].as_str(),
                "pullRequests": pull_requests,
            }));
        }
    }
    json!({
        "repository": first["repository"]["nameWithOwner"],
        "url": first["repository"]["url"],
        "viewer": first["viewer"]["login"].as_str(),
        "issues": issues,
        "truncated": truncated,
    })
}

fn failure(reason: &str, message: String) -> Answer {
    Answer::Exit(Err(json!({
        "_tag": "WorkBoardIssuesError", "reason": reason, "message": message,
    })))
}

fn failed(error: &Error) -> Answer {
    let reason = match error {
        Error::NotSignedIn(_)
        | Error::CredentialLookup(_)
        | Error::CredentialTimeout(_)
        | Error::SecretUnresolved(_)
        | Error::Authentication(_) => "signed-out",
        Error::NotFound => "not-found",
        Error::RateLimit { .. } => "rate-limited",
        _ => "failed",
    };
    failure(reason, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(issues: Value) -> Value {
        json!({
            "viewer": {"login": "opficdev"},
            "repository": {
                "nameWithOwner": "terndotdev/tern",
                "url": "https://github.com/terndotdev/tern",
                "issues": {"nodes": issues},
            },
        })
    }

    #[test]
    fn an_issue_read_on_two_pages_lists_once_and_unknown_pull_request_states_drop() {
        let issue = json!({
            "number": 543, "title": "Live issues", "url": "https://github.com/terndotdev/tern/issues/543",
            "closedByPullRequestsReferences": {"nodes": [
                {"number": 600, "url": "u", "state": "OPEN"},
                {"number": 601, "url": "u", "state": "DRAFTY"},
            ]},
        });
        let answer = issues(&[page(json!([issue])), page(json!([issue]))], true);
        assert_eq!(answer["issues"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            answer["issues"][0]["pullRequests"],
            json!([{"number": 600, "url": "u", "state": "open"}])
        );
        assert_eq!(answer["truncated"], true);
        assert_eq!(answer["viewer"], "opficdev");
    }
}
