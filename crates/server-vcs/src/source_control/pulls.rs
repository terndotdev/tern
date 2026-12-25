//! Explicit pull request references and checks. Route checks through a
//! project before attaching its GitHub credential to the request.

mod activity;
mod awaited;
mod checks;
mod detail;
mod watch;

use std::sync::Arc;

use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use tern_server_files::wire;
use tern_server_store::db::Database;
use tern_server_wire::Answer;

use super::github::{Error, Host};
use super::repository::{PULL_REQUEST_FIELDS, Reads, Repository};

impl Reads {
    pub(super) async fn resolve_pr(&self, input: Option<Value>) -> Answer {
        let Some(input) = input.as_ref().and_then(wire::Fields::of) else {
            return invalid("git.resolvePullRequest");
        };
        let Some(cwd) = input.trimmed_non_empty("cwd") else {
            return invalid("git.resolvePullRequest");
        };
        let Some(reference) = input.trimmed_non_empty("reference") else {
            return invalid("git.resolvePullRequest");
        };
        if self.git(cwd, &["rev-parse", "--git-dir"]).await.is_none() {
            return Answer::Exit(Err(json!({
                "_tag": "GitManagerError", "operation": "GitWorkflowService.resolvePullRequest",
                "cwd": cwd, "detail": "Failed to resolve the VCS driver for this Git workflow.",
                "cause": { "name": "VcsUnsupportedOperationError",
                    "message": format!("VCS operation is unsupported for unknown in VcsDriverRegistry.resolve: No supported VCS repository was detected at {cwd}.") },
            })));
        }
        let Some(base) = self.repository(cwd).await else {
            return Answer::Exit(Err(json!({
                "_tag": "SourceControlProviderError", "provider": "unknown", "operation": "getChangeRequest",
                "cwd": cwd, "reference": reference, "detail": "No unknown source control provider is registered.",
            })));
        };
        let result = match reference_of(reference) {
            Reference::Number(number) => self.read_number(&base, number).await,
            Reference::Url { repository, number } => self.read_number(&repository, number).await,
            Reference::Branch(head) => self.read_branch_reference(&base, head).await,
        };
        match result {
            Ok(row) => Answer::Exit(Ok(json!({
                "pullRequest": {
                    "number": row["number"], "title": row["title"], "url": row["url"],
                    "baseBranch": row["baseRefName"], "headBranch": row["headRefName"],
                    "state": state(&row),
                },
            }))),
            Err(error) => Answer::Exit(Err(resolve_error(cwd, reference, &error))),
        }
    }

    pub(super) async fn read_number(&self, repo: &Repository, number: u64) -> Result<Value, Error> {
        let query = format!(
            "query PullRequestByNumber($owner:String!,$name:String!,$number:Int!){{\
             repository(owner:$owner name:$name){{pullRequest(number:$number){{{PULL_REQUEST_FIELDS}}}}}}}"
        );
        let result = self
            .client
            .graphql(
                &repo.host,
                &query,
                json!({
                    "owner": repo.owner, "name": repo.name, "number": number,
                }),
            )
            .await?;
        let row = &result.body["data"]["repository"]["pullRequest"];
        row.is_object().then(|| row.clone()).ok_or(Error::NotFound)
    }

    pub(super) async fn read_branch_reference(
        &self,
        repo: &Repository,
        head: &str,
    ) -> Result<Value, Error> {
        for open in [true, false] {
            if let Some(row) = self
                .read_head(repo, head, open)
                .await?
                .into_iter()
                .find(|row| repo.matches_pull_request_head(row))
            {
                return Ok(row);
            }
        }
        Err(Error::NotFound)
    }

    pub(super) async fn checks(&self, db: Arc<Database>, input: Option<Value>) -> Answer {
        let Some(input) = input.as_ref().and_then(wire::Fields::of) else {
            return invalid("pullRequests.checks");
        };
        let Some(project) = input.trimmed_non_empty("projectId") else {
            return invalid("pullRequests.checks");
        };
        let Some(repository) = input.trimmed_non_empty("repository") else {
            return invalid("pullRequests.checks");
        };
        let Some(number) = input
            .int("number", 1, i32::MAX.into())
            .map(|value| value as u64)
        else {
            return invalid("pullRequests.checks");
        };
        let Some(host) = input.optional_trimmed_non_empty("host") else {
            return invalid("pullRequests.checks");
        };
        if let Some(host) = host
            && Host::parse(host).is_err()
        {
            return Answer::Exit(Err(unavailable()));
        }
        let Some(expected) = input.optional_trimmed_non_empty("expectedAccountId") else {
            return invalid("pullRequests.checks");
        };
        let repo = match self
            .route(&db, project, repository, host, expected.is_some())
            .await
        {
            Ok(repo) => repo,
            Err(error) => return Answer::Exit(Err(error)),
        };
        let result = match expected {
            Some(id) => self.read_verified_checks(&repo, number, id).await,
            None => self.read_checks(&repo, number).await.map_err(check_error),
        };
        Answer::Exit(result)
    }

    pub(super) async fn route(
        &self,
        db: &Arc<Database>,
        project: &str,
        repository: &str,
        host: Option<&str>,
        must_verify: bool,
    ) -> Result<Repository, Value> {
        let Some(cwd) = project_root(db, project).await else {
            return Err(if must_verify {
                routing_error()
            } else {
                unavailable()
            });
        };
        let direct = self.repository(&cwd).await;
        if let Some(direct) = &direct
            && format!("{}/{}", direct.owner, direct.name).eq_ignore_ascii_case(repository)
            && host.is_none_or(|host| direct.host.as_str().eq_ignore_ascii_case(host))
        {
            if must_verify && host.is_none() {
                return Err(routing_error());
            }
            return Ok(direct.clone());
        }
        if must_verify {
            return Err(routing_error());
        }
        if let Some(direct) = &direct
            && host.is_some_and(|host| host.eq_ignore_ascii_case(direct.host.as_str()))
            && let Some(repo) = Repository::named(direct.host.clone(), repository)
        {
            return Ok(repo);
        }
        if host.is_some_and(|host| host.eq_ignore_ascii_case("github.com"))
            && let Some(repo) = Repository::named(
                Host::parse("github.com").map_err(|_| unavailable())?,
                repository,
            )
        {
            return Ok(repo);
        }
        if host.is_none() && direct.is_some() {
            return Err(operation(
                "resolveRepository",
                "The change request does not belong to the selected project.",
            ));
        }
        Err(unavailable())
    }
}

impl Repository {
    pub(super) fn named(host: Host, full: &str) -> Option<Self> {
        let (owner, name) = full.split_once('/')?;
        let component = |value: &str| {
            !value.is_empty()
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                && !matches!(value, "." | "..")
        };
        (component(owner) && component(name)).then(|| Self {
            host,
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }
}

pub(super) enum Reference<'a> {
    Number(u64),
    Url { repository: Repository, number: u64 },
    Branch(&'a str),
}

pub(super) fn reference_of(reference: &str) -> Reference<'_> {
    if let Some(number) = reference
        .strip_prefix('#')
        .unwrap_or(reference)
        .parse()
        .ok()
        .filter(|number| *number > 0)
    {
        return Reference::Number(number);
    }
    if let Ok(url) = url::Url::parse(reference)
        && matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && let Ok(host) = Host::parse(url.authority())
        && let Some(mut segments) = url.path_segments()
        && let (Some(owner), Some(name), Some("pull"), Some(Some(number))) = (
            segments.next(),
            segments.next(),
            segments.next(),
            segments
                .next()
                .map(|part| part.parse::<u64>().ok().filter(|number| *number > 0)),
        )
        && let Some(repository) = Repository::named(host, &format!("{owner}/{name}"))
    {
        Reference::Url { repository, number }
    } else {
        Reference::Branch(reference)
    }
}

pub(super) fn state(row: &Value) -> &'static str {
    match row["state"].as_str() {
        Some("MERGED") => "merged",
        Some("CLOSED") => "closed",
        _ => "open",
    }
}

fn invalid(method: &str) -> Answer {
    Answer::Defect(format!("{method} payload does not match its schema"))
}

fn unavailable() -> Value {
    json!({"_tag": "PullRequestUnavailableError", "reason": "provider-unsupported"})
}

fn operation(operation: &str, detail: &str) -> Value {
    json!({"_tag": "PullRequestOperationError", "operation": operation, "detail": detail})
}

fn routing_error() -> Value {
    operation(
        "routeIdentity",
        "The signed-in account could not be verified before starting the operation.",
    )
}

pub(super) fn resolve_error(cwd: &str, reference: &str, error: &Error) -> Value {
    let detail = match error {
        Error::NotFound => {
            "Pull request not found. Check the PR number or URL and try again.".to_owned()
        }
        _ => error.to_string(),
    };
    let mut failure = json!({
        "_tag": "SourceControlProviderError", "provider": "github",
        "operation": "getChangeRequest", "cwd": cwd, "reference": reference, "detail": detail,
    });
    if matches!(error, Error::NotFound) {
        let message = match reference_of(reference) {
            Reference::Branch(_) => "No pull request has this head branch.",
            _ => "The pull request does not exist.",
        };
        failure["cause"] = json!({"name": "Error", "message": message});
    }
    failure
}

fn check_error(error: Error) -> Value {
    match error {
        Error::NotSignedIn(host) => {
            let detail =
                format!("No GitHub credential for {host}: run `gh auth login --hostname {host}`.");
            json!({
                "_tag": "PullRequestUnavailableError", "reason": "cli-unauthenticated", "provider": "github",
                "requirement": "GitHub has no working credential for this host. Run `gh auth login`, or check the account and hosts in Settings → Source control & issues.",
                "cause": provider_error("GitHubNotSignedInError", &detail),
            })
        }
        Error::NotFound => {
            let detail = error.to_string();
            json!({"_tag": "PullRequestOperationError", "operation": "checks",
                   "detail": detail, "reason": "not-found", "cause": provider_error("GitHubApiNotFoundError", &detail)})
        }
        other => operation("checks", &other.to_string()),
    }
}

fn provider_error(name: &str, detail: &str) -> Value {
    json!({
        "name": "PullRequestProviderError",
        "message": format!("github failed in getChangeRequestChecks: {detail}"),
        "cause": {"name": name, "message": detail},
    })
}

/// The folder of `project`, or `None` for a project the server does not
/// know or deleted.
pub(super) async fn project_root(db: &Arc<Database>, project: &str) -> Option<String> {
    let db = db.clone();
    let project = project.to_owned();
    tokio::task::spawn_blocking(move || {
        db.read(|transaction| {
            transaction
                .query_row(
                    "SELECT workspace_root FROM projection_projects WHERE project_id = ?1 AND deleted_at IS NULL",
                    [&project],
                    |row| row.get::<_, String>(0),
                )
                .optional()
        })
    })
    .await
    .ok()
    .and_then(Result::ok)
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_keeps_user_branch_input_separate_from_repository_selection() {
        assert!(matches!(reference_of("#12"), Reference::Number(12)));
        assert!(matches!(reference_of("work"), Reference::Branch("work")));
        let Reference::Url { repository, number } =
            reference_of("https://github.com/o/r/pull/5/files")
        else {
            panic!("expected URL")
        };
        assert_eq!(repository.name, "r");
        assert_eq!(repository.host.as_str(), "github.com");
        assert_eq!(number, 5);
    }
}
