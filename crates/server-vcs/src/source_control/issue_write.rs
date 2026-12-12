//! GitHub issue mutations on a verified project binding.

use std::sync::Arc;

use hyper::{Method, StatusCode};
use serde_json::{Value, json};
use tern_server_store::db::Database;
use tern_server_wire::Answer;
use url::Url;

use super::github::{Authorized, Error};
use super::issue_detail::{issue_number, issue_url};
use super::repository::{Reads, Repository};
use super::workspace::{self, Listed};

pub struct IssueWriteTarget {
    binding: Listed,
    number: Option<u64>,
}

impl IssueWriteTarget {
    pub fn workspace_root(&self) -> &str {
        &self.binding.project.root
    }

    pub fn same_binding(&self, other: &Self) -> bool {
        self.number == other.number
            && self.binding.project.id == other.binding.project.id
            && self.workspace_root() == other.workspace_root()
            && same_repository(&self.binding.repository, &other.binding.repository)
    }

    fn identity(&self, number: u64) -> Value {
        json!({
            "projectId": self.binding.project.id,
            "tracker": "github",
            "host": self.binding.repository.host.as_str(),
            "scope": self.binding.name().to_ascii_lowercase(),
            "key": number.to_string(),
        })
    }

    fn number_from_url(&self, url: &str) -> Option<u64> {
        let (repo, number) = target_url(url)?;
        same_repository(&self.binding.repository, &repo).then_some(number)
    }

    fn verified_issue(&self, body: &Value) -> Option<u64> {
        if body.get("pull_request").is_some() {
            return None;
        }
        let number = self.number_from_url(body["html_url"].as_str()?)?;
        (body["number"].as_u64() == Some(number)
            && self.number.is_none_or(|wanted| wanted == number))
        .then_some(number)
    }
}

pub enum IssueMutation {
    Create(Value),
    Comment(String),
    SetState(IssueState),
}

impl IssueMutation {
    fn operation(&self) -> &'static str {
        match self {
            Self::Create(_) => "create",
            Self::Comment(_) => "comment",
            Self::SetState(_) => "setState",
        }
    }

    fn error(&self, reason: &str, detail: &str) -> Answer {
        failure(self.operation(), reason, detail)
    }

    fn github_error(&self, error: Error, attempted: bool) -> Answer {
        if attempted
            && (matches!(
                error,
                Error::Transport | Error::Timeout | Error::InvalidJson | Error::ResponseTooLarge
            ) || matches!(error, Error::Response(status) if status.is_server_error()))
        {
            return self.unconfirmed();
        }
        let (reason, detail) = match error {
            Error::NotFound => (
                "not-found",
                "GitHub could not find the repository or issue.",
            ),
            Error::RateLimit { .. } => ("rate-limited", "GitHub's rate limit is spent."),
            Error::Response(StatusCode::FORBIDDEN) => (
                "failed",
                "The GitHub account cannot make this issue change.",
            ),
            Error::Response(status) if status.is_redirection() => (
                "unavailable",
                "GitHub redirected the request. Check the project's repository.",
            ),
            ref error if workspace::signed_out(error) => (
                "signed-out",
                "Sign in to GitHub with access to this repository.",
            ),
            _ => ("failed", "GitHub could not complete the issue request."),
        };
        self.error(reason, detail)
    }

    fn unconfirmed(&self) -> Answer {
        self.error(
            "failed",
            "GitHub did not confirm the change. Check the issue or repository before retrying.",
        )
    }
}

#[derive(Clone, Copy)]
pub enum IssueState {
    Open,
    Completed,
    NotPlanned,
    Duplicate,
}

impl IssueState {
    const ALL: [Self; 4] = [
        Self::Open,
        Self::Completed,
        Self::NotPlanned,
        Self::Duplicate,
    ];

    pub fn named(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.name() == value)
    }

    pub fn options() -> Value {
        Value::Array(
            Self::ALL
                .iter()
                .map(|state| {
                    let mut result = json!({"category": state.category(), "name": state.name()});
                    if let Some(reason) = state.reason() {
                        result["closeReason"] = json!(reason.replace('_', "-"));
                    }
                    result
                })
                .collect(),
        )
    }

    fn name(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Completed => "Completed",
            Self::NotPlanned => "Not planned",
            Self::Duplicate => "Duplicate",
        }
    }

    fn category(self) -> &'static str {
        match self {
            Self::Open => "open",
            _ => "closed",
        }
    }

    fn reason(self) -> Option<&'static str> {
        match self {
            Self::Open => None,
            Self::Completed => Some("completed"),
            Self::NotPlanned => Some("not_planned"),
            Self::Duplicate => Some("duplicate"),
        }
    }

    fn matches(self, issue: &Value) -> bool {
        issue["state"] == self.category()
            && self
                .reason()
                .is_none_or(|reason| issue["state_reason"] == reason)
    }

    fn payload(self) -> Value {
        let mut body = json!({"state": self.category()});
        if let Some(reason) = self.reason() {
            body["state_reason"] = json!(reason);
        }
        body
    }
}

fn same_repository(left: &Repository, right: &Repository) -> bool {
    left.host == right.host
        && left.owner.eq_ignore_ascii_case(&right.owner)
        && left.name.eq_ignore_ascii_case(&right.name)
}

fn target_url(value: &str) -> Option<(Repository, u64)> {
    let url = Url::parse(value).ok()?;
    (url.path_segments()?.count() == 4).then_some(())?;
    issue_url(value)
}

pub(super) async fn resolve(
    reads: &Reads,
    db: &Arc<Database>,
    project: &str,
    input: &Value,
    operation: &IssueMutation,
) -> Result<IssueWriteTarget, Answer> {
    let url = input["url"].as_str();
    let (wanted, number) = match operation {
        IssueMutation::Create(_) => (None, None),
        _ => {
            if let Some(url) = url {
                let (repo, number) = target_url(url).ok_or_else(|| {
                    operation.error("not-found", "Pass a valid GitHub issue URL.")
                })?;
                (Some(repo), Some(number))
            } else {
                let number = input["key"]
                    .as_str()
                    .and_then(|key| issue_number(key.strip_prefix('#').unwrap_or(key)))
                    .ok_or_else(|| {
                        operation.error("not-found", "Pass a positive GitHub issue number as key.")
                    })?;
                (None, Some(number))
            }
        }
    };
    let project = workspace::projects(db)
        .await
        .map_err(|()| operation.error("failed", "The project list could not be read."))?
        .into_iter()
        .find(|candidate| candidate.id == project)
        .ok_or_else(|| operation.error("unavailable", "The project was not found."))?;
    let repository = reads
        .issue_write_repository(&project.root)
        .await
        .ok_or_else(|| {
            operation.error(
                "unavailable",
                "The project has no supported GitHub repository.",
            )
        })?;
    let binding = Listed {
        project,
        repository,
    };
    if wanted
        .as_ref()
        .is_some_and(|wanted| !same_repository(wanted, &binding.repository))
        || input["scope"]
            .as_str()
            .is_some_and(|scope| !scope.eq_ignore_ascii_case(&binding.name()))
    {
        return Err(operation.error(
            "unavailable",
            "The requested issue scope does not match the project's GitHub repository.",
        ));
    }
    Ok(IssueWriteTarget { binding, number })
}

/// A credential acquired for the already validated local target.
pub struct IssueWriter<'a> {
    auth: Authorized<'a>,
    target: &'a IssueWriteTarget,
    operation: &'a IssueMutation,
}

impl<'a> IssueWriter<'a> {
    pub(super) async fn authorize(
        reads: &'a Reads,
        target: &'a IssueWriteTarget,
        operation: &'a IssueMutation,
    ) -> Result<Self, Answer> {
        let auth = reads
            .client
            .authorize(&target.binding.repository.host)
            .await
            .map_err(|error| operation.github_error(error, false))?;
        Ok(Self {
            auth,
            target,
            operation,
        })
    }

    pub async fn prepare(self) -> Result<PreparedIssueWrite<'a>, Answer> {
        let Self {
            auth,
            target,
            operation,
        } = self;
        let repo_path = format!("/repos/{}", target.binding.name());
        let mut already_in_state = false;
        let path = if let Some(number) = target.number {
            let issue_path = format!("{repo_path}/issues/{number}");
            let issue = auth
                .rest(&issue_path)
                .await
                .map_err(|error| operation.github_error(error, false))?;
            if target.verified_issue(&issue).is_none() {
                return Err(operation.error(
                    "not-found",
                    "GitHub did not return an issue matching this repository and number.",
                ));
            }
            match operation {
                IssueMutation::Comment(_) => format!("{issue_path}/comments"),
                IssueMutation::SetState(state) => {
                    already_in_state = state.matches(&issue);
                    if !already_in_state && state.reason().is_some() && issue["state"] == "closed" {
                        return Err(operation.error(
                            "failed",
                            "Reopen the issue before closing it for a different reason.",
                        ));
                    }
                    if !matches!(issue["state"].as_str(), Some("open" | "closed")) {
                        return Err(operation
                            .error("failed", "GitHub did not return a recognised issue state."));
                    }
                    issue_path
                }
                IssueMutation::Create(_) => {
                    return Err(
                        operation.error("failed", "An issue creation cannot target a number.")
                    );
                }
            }
        } else {
            let repo = auth
                .rest(&repo_path)
                .await
                .map_err(|error| operation.github_error(error, false))?;
            if repo["has_issues"] != true
                || !repo["full_name"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(&target.binding.name()))
            {
                return Err(operation.error(
                    "unavailable",
                    "GitHub did not confirm the requested repository has issues enabled.",
                ));
            }
            format!("{repo_path}/issues")
        };
        Ok(PreparedIssueWrite {
            auth,
            target,
            path,
            operation,
            already_in_state,
        })
    }
}

/// GitHub confirmed the target in a preflight read. The caller revalidates
/// local access before sending the mutation.
pub struct PreparedIssueWrite<'a> {
    auth: Authorized<'a>,
    target: &'a IssueWriteTarget,
    path: String,
    operation: &'a IssueMutation,
    already_in_state: bool,
}

impl PreparedIssueWrite<'_> {
    pub async fn send(self, requested_url: Option<&str>) -> Result<Value, Answer> {
        let (method, payload, expected) = match self.operation {
            IssueMutation::Create(body) => (Method::POST, body.clone(), StatusCode::CREATED),
            IssueMutation::Comment(body) => {
                (Method::POST, json!({"body": body}), StatusCode::CREATED)
            }
            IssueMutation::SetState(state) if !self.already_in_state => {
                (Method::PATCH, state.payload(), StatusCode::OK)
            }
            IssueMutation::SetState(_) => return Ok(self.issue_result(requested_url)),
        };
        let response = self
            .auth
            .write_issue(&self.path, method, payload)
            .await
            .map_err(|error| self.operation.github_error(error, true))?;
        if response.status != expected {
            return Err(self.operation.unconfirmed());
        }
        let body = &response.body;

        match self.operation {
            IssueMutation::Create(request) => {
                let number = self
                    .target
                    .verified_issue(body)
                    .ok_or_else(|| self.operation.unconfirmed())?;
                if !applied(request, body, "labels", "name")
                    || !applied(request, body, "assignees", "login")
                {
                    return Err(self.operation.error(
                        "failed",
                        &format!("GitHub created issue #{number} but did not apply all requested labels or assignees."),
                    ));
                }
                let mut result = self.target.identity(number);
                result["url"] = body["html_url"].clone();
                result["displayKey"] = json!(format!("#{number}"));
                Ok(result)
            }
            IssueMutation::Comment(_) => {
                let valid_comment = body["id"]
                    .as_u64()
                    .filter(|id| *id > 0)
                    .zip(body["html_url"].as_str())
                    .is_some_and(|(id, url)| {
                        self.target.number_from_url(url) == self.target.number
                            && url.rsplit_once('#').is_some_and(|(_, fragment)| {
                                fragment == format!("issuecomment-{id}")
                            })
                    });
                if !valid_comment {
                    return Err(self.operation.unconfirmed());
                }
                Ok(self.issue_result(requested_url))
            }
            IssueMutation::SetState(state) => {
                if self.target.verified_issue(body).is_none() || !state.matches(body) {
                    return Err(self.operation.unconfirmed());
                }
                Ok(self.issue_result(requested_url))
            }
        }
    }

    fn issue_result(&self, url: Option<&str>) -> Value {
        let mut result = self
            .target
            .identity(self.target.number.expect("existing issue target"));
        if let Some(url) = url {
            result["url"] = json!(url);
        }
        result
    }
}

fn applied(request: &Value, response: &Value, field: &str, name: &str) -> bool {
    request[field]
        .as_array()
        .into_iter()
        .flatten()
        .all(|requested| {
            requested.as_str().is_some_and(|requested| {
                response[field]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|item| {
                        item[name]
                            .as_str()
                            .is_some_and(|actual| actual.eq_ignore_ascii_case(requested))
                    })
            })
        })
}

pub(super) fn failure(operation: &str, reason: &str, detail: &str) -> Answer {
    Answer::Exit(Err(json!({
        "_tag": "IssueOperationError", "operation": operation, "reason": reason, "detail": detail,
    })))
}
