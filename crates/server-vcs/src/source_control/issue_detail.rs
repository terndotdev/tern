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
use url::Url;

use super::github::{Error, Host};
use super::issue_list::summary;
use super::pull_list::actor;
use super::repository::{Reads, Repository};
use super::workspace::{self, Listed, Scope};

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

const LINK_QUERY: &str = "query IssueLinkMetadata($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner name:$name){nameWithOwner issue(number:$number){number title url}}}";

/// A GitHub issue resolved against a configured project's selected remote.
pub struct ProjectIssue {
    binding: Listed,
    number: u64,
}

impl ProjectIssue {
    pub fn project_id(&self) -> &str {
        &self.binding.project.id
    }

    pub fn workspace_root(&self) -> &str {
        &self.binding.project.root
    }

    pub fn identity(&self) -> Value {
        json!({
            "projectId": self.project_id(),
            "tracker": "github",
            "host": self.binding.repository.host.as_str(),
            "scope": self.binding.name().to_ascii_lowercase(),
            "key": self.number.to_string(),
        })
    }

    pub fn same_binding(&self, other: &Self) -> bool {
        self.number == other.number
            && self.project_id() == other.project_id()
            && self.workspace_root() == other.workspace_root()
            && self.binding.repository.host == other.binding.repository.host
            && self
                .binding
                .name()
                .eq_ignore_ascii_case(&other.binding.name())
    }
}

pub struct IssueLinkMetadata {
    pub url: String,
    pub title: String,
}

pub(super) fn unavailable() -> Answer {
    failure("unavailable", "GitHub reads are unavailable.".to_owned())
}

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
        self.read_issue(&repo, project, title.as_deref(), scope, number, false)
            .await
    }

    /// Resolve an MCP target against configured project bindings before fetching it.
    pub(super) async fn read_project_issue(
        self: &Arc<Self>,
        db: &Arc<Database>,
        project: Option<&str>,
        preferred: Option<&str>,
        input: &Value,
    ) -> Answer {
        let issue = match self
            .resolve_project_issue(db, project, preferred, input)
            .await
        {
            Ok(issue) => issue,
            Err(answer) => return answer,
        };
        let binding = issue.binding;
        self.read_issue(
            &binding.repository,
            &binding.project.id,
            Some(&binding.project.title),
            &binding.name(),
            issue.number,
            true,
        )
        .await
    }

    pub(super) async fn resolve_project_issue(
        self: &Arc<Self>,
        db: &Arc<Database>,
        project: Option<&str>,
        preferred: Option<&str>,
        input: &Value,
    ) -> Result<ProjectIssue, Answer> {
        let (wanted, number) = if let Some(url) = input["url"].as_str() {
            let Some((repository, number)) = issue_url(url) else {
                return Err(failure(
                    "not-found",
                    "This is not a recognised GitHub issue URL.".to_owned(),
                ));
            };
            (Some(repository), number)
        } else {
            let Some(number) = input["key"]
                .as_str()
                .and_then(|key| issue_number(key.strip_prefix('#').unwrap_or(key)))
            else {
                return Err(failure(
                    "not-found",
                    "Pass a positive GitHub issue number as key.".to_owned(),
                ));
            };
            (None, number)
        };
        let project = if wanted.is_some() {
            project
        } else {
            let Some(project) = project.or(preferred) else {
                return Err(failure(
                    "unavailable",
                    "Pass a projectId to read an issue by key.".to_owned(),
                ));
            };
            Some(project)
        };
        let scope = Scope {
            project,
            ..Scope::default()
        };
        let Ok(listed) = self.repositories(db, &scope, wanted.as_ref()).await else {
            return Err(failure(
                "failed",
                "The project list could not be read.".to_owned(),
            ));
        };
        let Some(binding) = listed.into_iter().min_by(|a, b| {
            let priority = |id: &str| Some(id) != preferred;
            (
                priority(&a.project.id),
                a.project.title.to_lowercase(),
                &a.project.id,
            )
                .cmp(&(
                    priority(&b.project.id),
                    b.project.title.to_lowercase(),
                    &b.project.id,
                ))
        }) else {
            let message = if wanted.is_some() {
                "The issue URL does not match a configured GitHub repository for this request."
            } else {
                "The project was not found or has no GitHub repository."
            };
            return Err(failure("unavailable", message.to_owned()));
        };
        Ok(ProjectIssue { binding, number })
    }

    pub(super) async fn issue_link_metadata(
        &self,
        target: &ProjectIssue,
    ) -> Result<IssueLinkMetadata, Answer> {
        let repo = &target.binding.repository;
        let response = self
            .client
            .graphql(
                &repo.host,
                LINK_QUERY,
                json!({"owner": repo.owner, "name": repo.name, "number": target.number}),
            )
            .await
            .map_err(|error| failure(reason(&error), workspace::unreadable(&error)))?;
        let repository = &response.body["data"]["repository"];
        let issue = &repository["issue"];
        if issue.is_null() {
            return Err(failure(
                "not-found",
                "GitHub could not find the issue, or this account can't see it.".to_owned(),
            ));
        }
        let matches_scope = repository["nameWithOwner"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(&target.binding.name()));
        let url = issue["url"].as_str().unwrap_or_default();
        let matches_url = issue_url(url).is_some_and(|(found, number)| {
            number == target.number
                && found.host == repo.host
                && found.owner.eq_ignore_ascii_case(&repo.owner)
                && found.name.eq_ignore_ascii_case(&repo.name)
        });
        if !matches_scope || issue["number"].as_u64() != Some(target.number) || !matches_url {
            return Err(failure(
                "unavailable",
                "GitHub returned an issue outside the requested reference.".to_owned(),
            ));
        }
        let Some(title) = issue["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(failure(
                "failed",
                "GitHub returned an issue without a title.".to_owned(),
            ));
        };
        Ok(IssueLinkMetadata {
            url: url.to_owned(),
            title: title.to_owned(),
        })
    }

    async fn read_issue(
        &self,
        repo: &Repository,
        project: &str,
        title: Option<&str>,
        scope: &str,
        number: u64,
        require_matching_response: bool,
    ) -> Answer {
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
        if require_matching_response && !data["repository"]["issue"].is_null() {
            let scope_matches = data["repository"]["nameWithOwner"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(scope));
            if !scope_matches || data["repository"]["issue"]["number"].as_u64() != Some(number) {
                return failure(
                    "unavailable",
                    "GitHub returned an issue outside the requested reference.".to_owned(),
                );
            }
        }
        let scope = data["repository"]["nameWithOwner"]
            .as_str()
            .unwrap_or(scope);
        match detail(
            &data["repository"]["issue"],
            data["viewer"]["login"].as_str(),
            repo.host.as_str(),
            scope,
            project,
            title.unwrap_or(scope),
        ) {
            Some(detail) => Answer::Exit(Ok(detail)),
            None => failure(
                "not-found",
                "GitHub could not find the issue, or this account can't see it.".to_owned(),
            ),
        }
    }
}

pub(super) fn issue_url(input: &str) -> Option<(Repository, u64)> {
    let url = Url::parse(input).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let mut segments = url.path_segments()?;
    let owner = segments.next()?;
    let name = segments.next()?;
    if segments.next()? != "issues" {
        return None;
    }
    let number = issue_number(segments.next()?)?;
    let host = Host::parse(url.authority()).ok()?;
    Some((Repository::named(host, &format!("{owner}/{name}"))?, number))
}

pub(super) fn issue_number(value: &str) -> Option<u64> {
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value
        .parse()
        .ok()
        .filter(|number| (1..=i32::MAX as u64).contains(number))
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
