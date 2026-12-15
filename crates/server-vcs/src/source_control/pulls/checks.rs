//! The head commit's checks, with additional pages read against the same
//! head and credential before the caller publishes a snapshot.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::super::github::{Authorized, Error};
use super::super::repository::{Reads, Repository};
use super::{check_error, routing_error, state};

mod workflows;

const CHECK_FIELDS: &str = "__typename ... on CheckRun {
    name status conclusion startedAt completedAt detailsUrl
    isRequired(pullRequestNumber:$number) @include(if:$required)
    checkSuite { workflowRun { event runNumber workflow { id name } } }
  } ... on StatusContext {
    context state targetUrl createdAt description
    isRequired(pullRequestNumber:$number) @include(if:$required)
  }";
const MAX_PAGES: usize = 20;

impl Reads {
    pub(super) async fn read_checks(&self, repo: &Repository, number: u64) -> Result<Value, Error> {
        let credential = self.client.authorize(&repo.host).await?;
        checks(&credential, repo, number).await
    }

    pub(super) async fn read_verified_checks(
        &self,
        repo: &Repository,
        number: u64,
        expected_id: &str,
    ) -> Result<Value, Value> {
        let credential = self
            .client
            .authorize(&repo.host)
            .await
            .map_err(|_| routing_error())?;
        let user = credential
            .rest("/user")
            .await
            .map_err(|_| routing_error())?;
        if user["id"]
            .as_u64()
            .is_none_or(|id| id.to_string() != expected_id)
        {
            return Err(routing_error());
        }
        checks(&credential, repo, number).await.map_err(check_error)
    }
}

async fn checks(
    credential: &Authorized<'_>,
    repo: &Repository,
    number: u64,
) -> Result<Value, Error> {
    Ok(read_core(credential, repo, number).await?.check_reply)
}

pub(super) struct CoreRead {
    pub(super) data: Value,
    pub(super) check_reply: Value,
}

pub(super) async fn read_core(
    credential: &Authorized<'_>,
    repo: &Repository,
    number: u64,
) -> Result<CoreRead, Error> {
    let query = format!(
        "query PullRequestCore($owner:String!,$name:String!,$number:Int!,$required:Boolean!,$after:String,$headRef:String!,$mergeQueue:Boolean!){{\
         repository(owner:$owner name:$name){{ mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed autoMergeAllowed viewerPermission pullRequest(number:$number){{\
         number title body url state isDraft mergeable mergeStateStatus reviewDecision additions deletions changedFiles createdAt updatedAt mergedAt closedAt \
         baseRefName headRefOid headRefName isCrossRepository maintainerCanModify viewerCanUpdate viewerDidAuthor viewerCanUpdateBranch \
         headRepository{{nameWithOwner viewerPermission}} headRef{{id}} autoMergeRequest{{mergeMethod}} headRepositoryOwner{{__typename login}} \
         mergeQueueRemovals:timelineItems(last:1 itemTypes:[REMOVED_FROM_MERGE_QUEUE_EVENT]) @include(if:$mergeQueue){{nodes{{__typename ... on RemovedFromMergeQueueEvent{{id createdAt reason}}}}}} \
         author{{__typename login avatarUrl ... on User{{name}}}} mergedBy{{__typename login avatarUrl ... on User{{name}}}} mergeCommit{{oid}} \
         labels(first:100){{nodes{{name color description}}}} baseRef{{compare(headRef:$headRef){{behindBy}}}} \
         reviewRequests(first:20){{nodes{{requestedReviewer{{__typename ... on User{{login name avatarUrl}} ... on Bot{{login avatarUrl}} ... on Team{{combinedSlug teamName:name teamAvatarUrl:avatarUrl}}}}}}}} commits(last:1){{nodes{{commit{{statusCheckRollup{{contexts(first:100 after:$after){{\
         nodes{{{CHECK_FIELDS}}} pageInfo{{hasNextPage endCursor}}\
         }}}}}}}}}}}}}}}}"
    );
    let observed_at = jiff::Timestamp::now().as_millisecond();
    let mut contexts = Vec::new();
    let mut after: Option<String> = None;
    let mut head = None;
    let mut pr_state = None;
    for _ in 0..MAX_PAGES {
        let page = credential
            .graphql(
                &query,
                json!({
                    "owner": repo.owner, "name": repo.name, "number": number,
                    "required": true, "after": after, "headRef": format!("refs/pull/{number}/head"),
                    "mergeQueue": repo.host.as_str() == "github.com",
                }),
            )
            .await?;
        let response_data = &page.body["data"]["repository"];
        let pr = &response_data["pullRequest"];
        if pr.is_null() {
            return Err(Error::NotFound);
        }
        let oid = pr["headRefOid"].as_str().ok_or(Error::InvalidJson)?;
        if head.as_deref().is_some_and(|before| before != oid) {
            return Err(Error::InvalidJson);
        }
        head = Some(oid.to_owned());
        pr_state.get_or_insert_with(|| state(pr));
        let page = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"];
        if let Some(nodes) = page["nodes"].as_array() {
            contexts.extend(nodes.iter().cloned());
        }
        if page["pageInfo"]["hasNextPage"] != true {
            let state = pr_state.unwrap_or("open");
            let mut checks = dedupe(&contexts);
            let approvals = if state == "open" {
                workflows::add_workflow_checks(credential, repo, number, pr, &mut checks).await?
            } else {
                Some(0)
            };
            let mut reply = json!({
                "observedAt": observed_at,
                "state": state,
                "checks": checks,
            });
            if let Some(approvals) = approvals {
                reply["workflowApprovalsRequired"] = json!(approvals);
            }
            return Ok(CoreRead {
                data: response_data.clone(),
                check_reply: reply,
            });
        }
        let cursor = page["pageInfo"]["endCursor"]
            .as_str()
            .ok_or(Error::InvalidJson)?;
        if after.as_deref() == Some(cursor) {
            return Err(Error::InvalidJson);
        }
        after = Some(cursor.to_owned());
    }
    Err(Error::ResponseTooLarge)
}

fn text<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row[key]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn status(row: &Value) -> &'static str {
    if text(row, "status").is_some_and(|status| status != "COMPLETED") {
        return "pending";
    }
    match text(row, "conclusion").or_else(|| text(row, "state")) {
        Some("SUCCESS") => "success",
        Some("ACTION_REQUIRED") => "action-required",
        Some("FAILURE" | "ERROR" | "TIMED_OUT" | "STARTUP_FAILURE") => "failure",
        Some("CANCELLED") => "cancelled",
        Some("SKIPPED") => "skipped",
        Some("PENDING" | "EXPECTED") => "pending",
        _ => "neutral",
    }
}

struct Entry<'a> {
    name: &'a str,
    workflow: &'a str,
    status: &'static str,
    date: &'a str,
    row: &'a Value,
}

fn run(row: &Value) -> Option<(&str, &str, u64)> {
    let run = &row["checkSuite"]["workflowRun"];
    Some((
        text(&run["workflow"], "id")?,
        text(run, "event")?,
        run["runNumber"].as_u64()?,
    ))
}

fn dedupe(rows: &[Value]) -> Vec<Value> {
    let mut workflows = HashMap::new();
    let mut runs = HashMap::new();
    for row in rows {
        if let Some((workflow, event @ ("pull_request" | "pull_request_target"), number)) = run(row)
        {
            let entry = workflows.entry((workflow, event)).or_insert(0_u64);
            *entry = (*entry).max(number);
            let entry = runs
                .entry((workflow, event, text(row, "name").unwrap_or("")))
                .or_insert(0_u64);
            *entry = (*entry).max(number);
        }
    }
    let mut entries: Vec<Entry<'_>> = Vec::new();
    let mut positions = HashMap::new();
    for row in rows {
        let Some(name) = text(row, "name").or_else(|| text(row, "context")) else {
            continue;
        };
        let status = status(row);
        if status == "cancelled"
            && let Some((workflow, event, number)) = run(row)
        {
            let newer = if row["isRequired"] == true {
                runs.get(&(workflow, event, name))
            } else {
                workflows.get(&(workflow, event))
            };
            if newer.is_some_and(|newer| number < *newer) {
                continue;
            }
        }
        let workflow = &row["checkSuite"]["workflowRun"]["workflow"];
        let workflow_name = text(workflow, "name").unwrap_or("");
        let workflow_id = text(workflow, "id");
        let key = (
            workflow_id,
            workflow_id.is_none().then_some(workflow_name),
            name,
        );
        let date = if status == "pending" {
            "9999-12-31T23:59:59Z"
        } else {
            ["completedAt", "startedAt"]
                .iter()
                .find_map(|key| text(row, key).filter(|value| *value != "0001-01-01T00:00:00Z"))
                .unwrap_or("")
        };
        let entry = Entry {
            name,
            workflow: workflow_name,
            status,
            date,
            row,
        };
        match positions.get(&key).copied() {
            Some(index) => {
                let kept: &mut Entry<'_> = &mut entries[index];
                if chronological(date, kept.date) {
                    *kept = entry;
                }
            }
            None => {
                positions.insert(key, entries.len());
                entries.push(entry);
            }
        }
    }
    let mut names = HashMap::new();
    for entry in &entries {
        *names.entry(entry.name).or_insert(0) += 1;
    }
    entries.sort_by_key(|entry| !matches!(entry.status, "failure" | "cancelled"));
    entries
        .into_iter()
        .map(|entry| {
            let name = if !entry.workflow.is_empty() && names[entry.name] > 1 {
                format!("{} / {}", entry.workflow, entry.name)
            } else {
                entry.name.to_owned()
            };
            let mut check = json!({
                "name": name, "status": entry.status,
                "description": text(entry.row, "description"),
                "url": text(entry.row, "detailsUrl").or_else(|| text(entry.row, "targetUrl")),
            });
            if let Some(required) = entry.row["isRequired"].as_bool() {
                check["required"] = json!(required);
            }
            check
        })
        .collect()
}

fn chronological(candidate: &str, kept: &str) -> bool {
    match (
        candidate.parse::<jiff::Timestamp>(),
        kept.parse::<jiff::Timestamp>(),
    ) {
        (Ok(candidate), Ok(kept)) => candidate >= kept,
        _ => candidate >= kept,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_rerun_replaces_the_outdated_result() {
        let rows = [
            json!({ "name": "test", "status": "COMPLETED", "conclusion": "FAILURE", "completedAt": "2026-01-01T00:01:00Z" }),
            json!({ "name": "test", "status": "IN_PROGRESS" }),
            json!({ "name": "lint", "status": "COMPLETED", "conclusion": "FAILURE" }),
        ];
        let kept = dedupe(&rows);
        assert_eq!(kept[0]["name"], "lint");
        assert_eq!(kept[1]["status"], "pending");
    }

    #[test]
    fn equal_workflow_and_job_names_do_not_hide_a_failure_from_another_workflow() {
        let row = |id: &str, conclusion: &str, completed_at: &str| {
            json!({
                "name": "test", "status": "COMPLETED", "conclusion": conclusion,
                "completedAt": completed_at,
                "checkSuite": {"workflowRun": {"workflow": {"id": id, "name": "CI"}}},
            })
        };
        let kept = dedupe(&[
            row("workflow-1", "FAILURE", "2026-01-01T00:01:00Z"),
            row("workflow-2", "FAILURE", "2026-01-01T00:02:00Z"),
            row("workflow-2", "SUCCESS", "2026-01-01T00:03:00Z"),
        ]);
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert_eq!(kept[0]["name"], "CI / test");
        assert_eq!(kept[0]["status"], "failure");
        assert_eq!(kept[1]["status"], "success");
    }
}
