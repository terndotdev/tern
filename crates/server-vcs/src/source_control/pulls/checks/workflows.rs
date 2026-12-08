//! Workflow approvals are scoped to an unambiguous PR head and its runs.

use serde_json::{Value, json};

use super::{Authorized, Error, Repository, text};

const WORKFLOW_LIMIT: usize = 200;
const HEADS: &str =
    "query PullRequestHeads($owner:String!,$name:String!,$head:String!,$after:String) {
    repository(owner:$owner name:$name) {
        pullRequests(first:100 after:$after states:[OPEN] headRefName:$head) {
            pageInfo { hasNextPage endCursor }
            nodes { number headRefOid isCrossRepository headRepositoryOwner { login } }
        }
    }
}";

pub(super) async fn add_workflow_checks(
    client: &Authorized<'_>,
    repo: &Repository,
    number: u64,
    pr: &Value,
    checks: &mut Vec<Value>,
) -> Result<Option<usize>, Error> {
    let Some(sha) = text(pr, "headRefOid") else {
        approval_unavailable(checks);
        return Ok(None);
    };
    let sha = url::form_urlencoded::byte_serialize(sha.as_bytes()).collect::<String>();
    let path = format!(
        "/repos/{}/{}/actions/runs?head_sha={sha}",
        repo.owner, repo.name
    );
    let unfinished_path = format!("{path}&per_page=100");
    let (approvals, unfinished) = tokio::join!(
        requiring_approval(client, &path, repo, number, pr),
        client.rest(&unfinished_path)
    );
    match unfinished {
        Ok(value) => append_unfinished(checks, &value),
        Err(error @ Error::RateLimit { .. }) => return Err(error),
        Err(_) => {}
    }
    match approvals {
        Ok(runs) => {
            let count = runs.len();
            for run in runs {
                if !represented(checks, &run, &["action-required"]) {
                    checks.push(check(
                        &run,
                        "action-required",
                        "A maintainer must approve this workflow before it can run.",
                    ));
                }
            }
            Ok(Some(count))
        }
        Err(error @ Error::RateLimit { .. }) => Err(error),
        Err(_) => {
            approval_unavailable(checks);
            Ok(None)
        }
    }
}

fn approval_unavailable(checks: &mut Vec<Value>) {
    checks.push(json!({
        "name": "Workflow approval status",
        "status": "action-required",
        "description": "GitHub could not determine whether workflows are awaiting approval.",
        "url": null,
        "placeholder": true,
    }));
}

async fn requiring_approval(
    client: &Authorized<'_>,
    path: &str,
    repo: &Repository,
    number: u64,
    pr: &Value,
) -> Result<Vec<Value>, Error> {
    let branch = text(pr, "headRefName").ok_or(Error::InvalidJson)?;
    let owner = text(&pr["headRepositoryOwner"], "login").ok_or(Error::InvalidJson)?;
    let fork = pr["isCrossRepository"] == true;
    let mut heads = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let page = client
            .graphql(
                HEADS,
                json!({
                    "owner": repo.owner, "name": repo.name, "head": branch, "after": after,
                }),
            )
            .await?;
        let connection = &page.body["data"]["repository"]["pullRequests"];
        let nodes = connection["nodes"].as_array().ok_or(Error::InvalidJson)?;
        let more = connection["pageInfo"]["hasNextPage"]
            .as_bool()
            .ok_or(Error::InvalidJson)?;
        heads.extend(nodes.iter().cloned());
        if heads.len() > WORKFLOW_LIMIT {
            return Err(Error::ResponseTooLarge);
        }
        if !more {
            break;
        }
        let next = text(&connection["pageInfo"], "endCursor").ok_or(Error::InvalidJson)?;
        if Some(next) == after.as_deref() || nodes.is_empty() {
            return Err(Error::InvalidJson);
        }
        after = Some(next.to_owned());
    }
    let mut exact = heads.iter().filter(|head| {
        head["headRefOid"] == pr["headRefOid"]
            && (head["isCrossRepository"] == true) == fork
            && text(&head["headRepositoryOwner"], "login")
                .is_some_and(|login| login.eq_ignore_ascii_case(owner))
    });
    if exact.next().is_none_or(|head| head["number"] != number) || exact.next().is_some() {
        return Err(Error::InvalidJson);
    }
    let branch = url::form_urlencoded::byte_serialize(branch.as_bytes()).collect::<String>();
    let mut matched = Vec::new();
    for page in 1..=WORKFLOW_LIMIT / 100 + 1 {
        let runs = client.rest(&format!(
            "{path}&branch={branch}&event=pull_request&status=action_required&per_page=100&page={page}"
        )).await?;
        let runs = runs["workflow_runs"].as_array().ok_or(Error::InvalidJson)?;
        if (page - 1) * 100 + runs.len() > WORKFLOW_LIMIT {
            return Err(Error::ResponseTooLarge);
        }
        for run in runs {
            let associates = run["pull_requests"].as_array();
            if associates.is_none_or(Vec::is_empty) && !fork {
                return Err(Error::InvalidJson);
            }
            if associates.is_none_or(Vec::is_empty)
                || associates.is_some_and(|items| items.iter().any(|pr| pr["number"] == number))
            {
                matched.push(run.clone());
            }
        }
        if runs.len() < 100 {
            return Ok(matched);
        }
    }
    Err(Error::ResponseTooLarge)
}

fn represented(checks: &[Value], run: &Value, states: &[&str]) -> bool {
    let Some(id) = run["id"].as_u64() else {
        return false;
    };
    checks.iter().any(|check| {
        text(check, "status").is_some_and(|status| states.contains(&status))
            && text(check, "url")
                .and_then(|url| url.split_once("/actions/runs/"))
                .and_then(|(_, rest)| rest.split('/').next())
                .and_then(|id| id.parse::<u64>().ok())
                == Some(id)
    })
}

fn append_unfinished(checks: &mut Vec<Value>, value: &Value) {
    let Some(runs) = value["workflow_runs"].as_array() else {
        return;
    };
    for run in runs {
        if matches!(
            text(run, "status"),
            Some("queued" | "in_progress" | "pending" | "waiting" | "requested")
        ) && !represented(checks, run, &["pending", "action-required"])
        {
            checks.push(check(run, "pending", "This workflow run has not finished."));
        }
    }
}

fn check(run: &Value, status: &str, description: &str) -> Value {
    let name =
        text(run, "name").map_or_else(|| format!("Workflow run {}", run["id"]), str::to_owned);
    json!({"name": name, "status": status, "description": description, "url": text(run, "html_url")})
}
