//! Summary and detail for Rust's PR sync and watch consumers.

use std::sync::Arc;

use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use tern_server_store::db::Database;

use super::super::ReadFailure;
use super::super::github::Error;
use super::super::repository::{Reads, Repository};
use super::{checks::read_core, state};

const SUMMARY: &str =
    "query PullRequestSummary($owner:String!,$name:String!,$number:Int!,$stacks:Boolean!){
    repository(owner:$owner name:$name){
        pullRequest(number:$number){
            number title url state isDraft mergeable reviewDecision additions deletions changedFiles
            updatedAt mergedAt closedAt headRefName baseRefName autoMergeRequest{mergeMethod}
            author { __typename login avatarUrl ... on User { name } }
            latestReviews(first:20){nodes{state isMinimized author{login}}}
            commits(last:1){nodes{commit{statusCheckRollup{state}}}}
            stack @include(if:$stacks){number size baseRefName}
            stackEntry @include(if:$stacks){position}
        }
    }
}";

impl Reads {
    pub(in crate::source_control) async fn read_pull_request(
        &self,
        db: &Arc<Database>,
        method: &str,
        input: Value,
        options: Value,
    ) -> Result<Value, ReadFailure> {
        let project = input["projectId"].as_str().ok_or_else(invalid_ref)?;
        let repository = input["repository"].as_str().ok_or_else(invalid_ref)?;
        let number = input["number"]
            .as_u64()
            .filter(|number| (1..=i32::MAX as u64).contains(number))
            .ok_or_else(invalid_ref)?;
        let host = input["host"].as_str();
        let repo = self
            .route(db, project, repository, host, false)
            .await
            .map_err(|failure| ReadFailure {
                tag: failure["_tag"].as_str().unwrap_or_default().to_owned(),
                reason: failure["reason"].as_str().map(str::to_owned),
                message: failure["detail"]
                    .as_str()
                    .unwrap_or("The pull request's repository is not available.")
                    .to_owned(),
                ..ReadFailure::default()
            })?;
        let result = match method {
            "summary" => self.summary(project, &repo, number).await,
            "detail" => self.detail(db, project, &repo, number).await,
            "watchFingerprint" => self.watch_fingerprint(&repo, number).await,
            "watchChanges" => {
                self.watch_changes(&repo, number, input["etag"].as_str())
                    .await
            }
            "stack" => {
                self.stack(&repo, number, options["includeDetails"] != false)
                    .await
            }
            "activity" => self.activity(&repo, number).await,
            "threadComments" => self.thread_comments(&repo, number, &input).await,
            _ => Err(Error::InvalidRequest),
        };
        result.map_err(read_failure)
    }

    async fn summary(&self, project: &str, repo: &Repository, number: u64) -> Result<Value, Error> {
        let observed_at = jiff::Timestamp::now().as_millisecond();
        let response = self
            .client
            .graphql(
                &repo.host,
                SUMMARY,
                json!({
                    "owner": repo.owner, "name": repo.name, "number": number,
                    "stacks": repo.host.as_str() == "github.com",
                }),
            )
            .await?;
        let row = &response.body["data"]["repository"]["pullRequest"];
        if row.is_null() {
            return Err(Error::NotFound);
        }
        let mut summary = common(project, repo, row, observed_at)?;
        summary["mergeability"] = json!(mergeability(row));
        summary["reviewDecision"] = json!(review_decision(row));
        summary["checksState"] = json!(
            match row["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"].as_str() {
                Some("SUCCESS") => Some("passing"),
                Some("FAILURE" | "ERROR") => Some("failing"),
                Some("EXPECTED" | "PENDING") => Some("pending"),
                _ => None,
            }
        );
        if let Some(stack) = row.get("stack") {
            summary["stack"] = match (
                stack.get("number"),
                stack.get("size"),
                stack.get("baseRefName"),
                row["stackEntry"].get("position"),
            ) {
                (Some(number), Some(size), Some(base), Some(position)) => {
                    json!({"number": number, "size": size, "base": base, "position": position})
                }
                _ => Value::Null,
            };
        }
        Ok(summary)
    }

    async fn detail(
        &self,
        db: &Arc<Database>,
        project: &str,
        repo: &Repository,
        number: u64,
    ) -> Result<Value, Error> {
        let credential = self.client.authorize(&repo.host).await?;
        let (core, viewer, metadata) = tokio::join!(
            read_core(&credential, repo, number),
            credential.rest("/user"),
            project_meta(db.clone(), project.to_owned()),
        );
        let core = core?;
        let repo_data = &core.data;
        let row = &repo_data["pullRequest"];
        let observed = core.check_reply["observedAt"].as_i64().unwrap_or_default();
        let mut detail = common(project, repo, row, observed)?;
        let (title, workspace) = metadata.ok_or(Error::InvalidJson)?;
        detail["projectTitle"] = json!(title);
        detail["workspaceRoot"] = json!(workspace);
        detail["body"] = json!(row["body"].as_str().unwrap_or(""));
        detail["mergeability"] = json!(mergeability(row));
        detail["reviewDecision"] = json!(review_decision(row));
        detail["headRepositoryOwner"] = json!(text(&row["headRepositoryOwner"], "login"));
        detail["createdAt"] = json!(timestamp(&row["createdAt"]).ok_or(Error::InvalidJson)?);
        detail["checks"] = core.check_reply["checks"].clone();
        detail["labels"] = json!(rows(&row["labels"]).filter_map(|label| {
            Some(json!({"name": text(label, "name")?, "color": text(label, "color"), "description": text(label, "description")}))
        }).collect::<Vec<_>>());
        detail["reviewers"] = json!(
            rows(&row["reviewRequests"])
                .filter_map(|review| reviewer(&review["requestedReviewer"]))
                .collect::<Vec<_>>()
        );
        detail["capabilities"] = capabilities();
        detail["viewerPermissions"] = permissions(repo_data, row);
        detail["mergeCapabilities"] = json!({
            "merge": repo_data["mergeCommitAllowed"] == true,
            "squash": repo_data["squashMergeAllowed"] == true,
            "rebase": repo_data["rebaseMergeAllowed"] == true,
        });
        for (wire_name, field) in [
            (
                "headRepositoryNameWithOwner",
                &row["headRepository"]["nameWithOwner"],
            ),
            ("headSha", &row["headRefOid"]),
            ("mergeCommitSha", &row["mergeCommit"]["oid"]),
            ("isCrossRepository", &row["isCrossRepository"]),
            ("maintainerCanModify", &row["maintainerCanModify"]),
            (
                "workflowApprovalsRequired",
                &core.check_reply["workflowApprovalsRequired"],
            ),
        ] {
            if !field.is_null() {
                detail[wire_name] = field.clone();
            }
        }
        if let Ok(viewer) = viewer
            && let Some(login) = text(&viewer, "login")
        {
            detail["viewer"] = json!(login);
        }
        if let Some(merge_queue) = rows(&row["mergeQueueRemovals"]).last()
            && merge_queue["id"].is_string()
        {
            detail["mergeQueueRemoval"] = json!({
                "id": merge_queue["id"], "removedAt": merge_queue["createdAt"],
                "reason": text(merge_queue, "reason"),
            });
        }
        let behind = behind_by(row);
        detail["baseComparison"] = json!(match behind {
            Some(0) => "up-to-date",
            Some(_) => "behind",
            None => "unknown",
        });
        if let Some(behind) = behind {
            detail["behindBy"] = json!(behind);
        }
        let merged_by = actor(&row["mergedBy"]);
        if !merged_by.is_null() {
            detail["mergedBy"] = merged_by;
        }
        if let Some(method) = text(&row["autoMergeRequest"], "mergeMethod") {
            detail["autoMergeMethod"] = json!(method.to_ascii_lowercase());
        }
        Ok(detail)
    }
}

async fn project_meta(db: Arc<Database>, project: String) -> Option<(String, String)> {
    tokio::task::spawn_blocking(move || {
        db.read(|transaction| {
            transaction.query_row(
                "SELECT title, workspace_root FROM projection_projects WHERE project_id = ?1 AND deleted_at IS NULL",
                [&project], |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()
        })
    }).await.ok()?.ok()?
}

fn common(project: &str, repo: &Repository, row: &Value, observed_at: i64) -> Result<Value, Error> {
    let mut common = json!({
        "provider": "github", "projectId": project, "repository": format!("{}/{}", repo.owner, repo.name),
        "number": row["number"].as_u64().ok_or(Error::InvalidJson)?,
        "title": text(row,"title").ok_or(Error::InvalidJson)?,
        "url": text(row,"url").ok_or(Error::InvalidJson)?,
        "state": state(row), "isDraft": row["isDraft"] == true,
        "headBranch": text(row, "headRefName").ok_or(Error::InvalidJson)?,
        "baseBranch": text(row, "baseRefName").ok_or(Error::InvalidJson)?,
        "closedAt": timestamp(&row["closedAt"]), "mergedAt": timestamp(&row["mergedAt"]),
        "updatedAt": timestamp(&row["updatedAt"]).ok_or(Error::InvalidJson)?,
        "observedAt": observed_at,
        "author": actor(&row["author"]),
    });
    for field in ["additions", "deletions", "changedFiles"] {
        if let Some(value) = row[field].as_u64() {
            common[field] = json!(value);
        }
    }
    if let Some(request) = row.get("autoMergeRequest") {
        common["autoMergeEnabled"] = json!(!request.is_null());
    }
    Ok(common)
}

fn timestamp(value: &Value) -> Option<String> {
    let time = value.as_str()?.parse::<jiff::Timestamp>().ok()?;
    Some(format!("{time:.3}"))
}

pub(super) fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item.is_object())
}

pub(super) fn text<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value[name]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

pub(super) fn actor(value: &Value) -> Value {
    text(value, "login").map_or(Value::Null, |login| {
        let mut actor = json!({ "login": login, "name": text(value, "name"), "avatarUrl": text(value, "avatarUrl") });
        if value["__typename"] == "Bot" {
            actor["isBot"] = json!(true);
        }
        actor
    })
}

fn review_decision(row: &Value) -> Option<&'static str> {
    let decision = match text(row, "reviewDecision") {
        Some("CHANGES_REQUESTED") => return Some("changes-requested"),
        Some("APPROVED") => return Some("approved"),
        Some("REVIEW_REQUIRED") => Some("review-required"),
        _ => None,
    };
    let visible_reviews =
        || rows(&row["latestReviews"]).filter(|review| review["isMinimized"] != true);
    if visible_reviews().any(|review| review["state"] == "CHANGES_REQUESTED") {
        return Some("changes-requested");
    }
    if decision.is_none() && visible_reviews().any(|review| review["state"] == "APPROVED") {
        return Some("approved");
    }
    decision
}

fn mergeability(row: &Value) -> &'static str {
    match text(row, "mergeable") {
        Some("CONFLICTING") => "conflicting",
        Some("MERGEABLE") => "mergeable",
        _ => "unknown",
    }
}

fn behind_by(row: &Value) -> Option<u64> {
    (row["state"] == "OPEN").then_some(())?;
    row["baseRef"]["compare"]["behindBy"].as_u64()
}

/// A person, bot or team asked to review. Upstream's detail leaves the
/// picture out and fills it in from the activity read later; tern's detail
/// panel reads the detail alone, so it comes with it.
fn reviewer(value: &Value) -> Option<Value> {
    if value["__typename"] == "Team" {
        return Some(json!({
            "login": text(value, "combinedSlug")?,
            "name": text(value, "teamName"),
            "avatarUrl": text(value, "teamAvatarUrl"),
        }));
    }
    Some(actor(value)).filter(|actor| !actor.is_null())
}

fn capabilities() -> Value {
    json!({
        "diff": true, "comment": true, "deleteBranch": true, "search": true,
        "reactions": true, "mentions": true, "referenceSigils": ["#"], "viewedFiles": "host",
        "actions": ["merge", "ready", "draft", "close", "reopen", "delete-branch",
                    "update-branch", "enable-auto-merge", "disable-auto-merge", "revert", "approve-workflows"],
        "mergeMethods": ["merge", "squash", "rebase"], "updateMethods": ["merge", "rebase"],
        "review": {"inlineComment": true, "rangeComment": true, "reply": true, "resolve": true,
                   "verdicts": ["comment", "approve", "request-changes"]},
        "reviewers": {"request": true, "listCandidates": true, "searchCandidates": true},
        "edit": {"changeRequest": true, "comment": true, "maintainerEdits": true},
        "stacks": true, "stackActions": true, "stackAutoMerge": true, "labels": true,
        "checksAlwaysReport": true, "withheldFileDiff": true,
    })
}

fn permissions(repo: &Value, row: &Value) -> Value {
    let can_write = |permission: Option<&Value>| {
        permission.is_some_and(|permission| {
            permission.is_null()
                || matches!(permission.as_str(), Some("ADMIN" | "MAINTAIN" | "WRITE"))
        })
    };
    let write = can_write(repo.get("viewerPermission"));
    let author = row["viewerDidAuthor"] == true;
    let can_update_branch = behind_by(row).is_some() && row["viewerCanUpdateBranch"] == true;
    let mut actions = Vec::new();
    if row["headRef"].is_object() && can_write(row["headRepository"].get("viewerPermission")) {
        actions.push("delete-branch");
    }
    if write {
        actions.push("merge");
        if repo["autoMergeAllowed"] == true
            && !matches!(
                text(row, "mergeStateStatus"),
                Some("CLEAN" | "HAS_HOOKS" | "UNSTABLE")
            )
        {
            actions.push("enable-auto-merge");
        }
        actions.extend(["disable-auto-merge", "revert", "approve-workflows"]);
    }
    if row["viewerCanUpdate"] != false {
        actions.extend(["ready", "draft", "close", "reopen"]);
    }
    if can_update_branch {
        actions.push("update-branch");
    }
    let mut permissions = json!({
        "actions": actions, "comment": true, "resolve": write || author,
        "verdicts": if author { json!(["comment"]) } else { json!(["comment", "approve", "request-changes"]) },
        "requestReviewers": write, "labels": write || repo["viewerPermission"] == "TRIAGE",
        "maintainerEdits": row["state"] == "OPEN" && row["isCrossRepository"] == true && author
            && row["headRepositoryOwner"]["__typename"] == "User" && row["headRepository"].is_object()
            && row["headRef"].is_object(),
    });
    if write {
        permissions["stackRebase"] = json!(true);
    }
    if can_update_branch {
        permissions["updateMethods"] = json!(["merge", "rebase"]);
    }
    permissions
}

fn invalid_ref() -> ReadFailure {
    ReadFailure {
        tag: "PullRequestOperationError".to_owned(),
        provider_reason: Some("failed".to_owned()),
        message: "invalid pull request reference".to_owned(),
        ..ReadFailure::default()
    }
}

fn read_failure(error: Error) -> ReadFailure {
    let mut failure = ReadFailure {
        message: error.to_string(),
        ..ReadFailure::default()
    };
    match error {
        Error::NotFound => {
            failure.tag = "PullRequestOperationError".to_owned();
            failure.reason = Some("not-found".to_owned());
            failure.provider_reason = Some("not-found".to_owned());
        }
        Error::NotSignedIn(_) | Error::Authentication(_) => {
            failure.tag = "PullRequestUnavailableError".to_owned();
            failure.reason = Some("cli-unauthenticated".to_owned());
        }
        Error::RateLimit { retry_at } => {
            failure.tag = "PullRequestOperationError".to_owned();
            failure.provider_reason = Some("rate-limited".to_owned());
            failure.retry_at = retry_at.map(|at| at as f64);
        }
        _ => {
            failure.tag = "PullRequestOperationError".to_owned();
            failure.provider_reason = Some("failed".to_owned());
        }
    }
    failure
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reviewer_comes_with_their_picture() {
        let picture = "https://avatars.githubusercontent.com/u/583231?v=4";
        let user = reviewer(&json!({
            "__typename": "User", "login": "octocat", "name": "The Octocat", "avatarUrl": picture,
        }))
        .unwrap();
        assert_eq!(
            user,
            json!({"login": "octocat", "name": "The Octocat", "avatarUrl": picture})
        );
        let team = reviewer(&json!({
            "__typename": "Team", "combinedSlug": "acme/core", "teamName": "Core",
            "teamAvatarUrl": picture,
        }))
        .unwrap();
        assert_eq!(
            team,
            json!({"login": "acme/core", "name": "Core", "avatarUrl": picture})
        );
    }

    #[test]
    fn a_reviewer_github_does_not_name_is_left_out() {
        assert_eq!(reviewer(&Value::Null), None);
        assert_eq!(reviewer(&json!({"__typename": "Mannequin"})), None);
    }
}
