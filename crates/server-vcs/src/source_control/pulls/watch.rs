//! Lightweight watch fingerprints, whether a pull request changed since a copy of it, and native
//! GitHub stacks.

use serde_json::{Value, json};

use super::super::github::Error;
use super::super::repository::{Reads, Repository};
use super::detail::{rows, text};

const FINGERPRINT: &str = "query PullRequestWatchFingerprint($owner:String!,$name:String!,$number:Int!,$mergeQueue:Boolean!) {
    repository(owner:$owner name:$name) {
        pullRequest(number:$number) {
            state mergeable headRefOid
            comments(first:100 orderBy:{field:UPDATED_AT direction:DESC}){totalCount nodes{lastEditedAt}}
            reviews(last:100){totalCount nodes{lastEditedAt}}
            reviewThreads{totalCount}
            mergeQueueRemovals:timelineItems(itemTypes:[REMOVED_FROM_MERGE_QUEUE_EVENT])
                @include(if:$mergeQueue){filteredCount}
            commits(last:1){nodes{commit{statusCheckRollup{contexts{
                checkRunCountsByState{state count} statusContextCountsByState{state count}
            }}}}}
        }
    }
}";

impl Reads {
    pub(super) async fn watch_fingerprint(
        &self,
        repo: &Repository,
        number: u64,
    ) -> Result<Value, Error> {
        let result = self
            .client
            .graphql(
                &repo.host,
                FINGERPRINT,
                json!({
                    "owner": repo.owner, "name": repo.name, "number": number,
                    "mergeQueue": repo.host.as_str() == "github.com",
                }),
            )
            .await;
        let response = match result {
            Ok(response) => response,
            Err(Error::NotFound) => return Ok(Value::Null),
            Err(error) => return Err(error),
        };
        let pr = &response.body["data"]["repository"]["pullRequest"];
        if pr.is_null() {
            return Ok(Value::Null);
        }
        let mut answer = fingerprint(pr)?;
        if let Some((limit, remaining)) = response.quota() {
            answer["quota"] = json!({ "limit": limit, "remaining": remaining });
        }
        Ok(answer)
    }

    /// Whether the pull request changed since the copy with the entity tag `known`, and the tag
    /// of the one there is now. Asking costs none of the account's quota while it did not.
    ///
    /// It is asked for as an issue, which every GitHub pull request is too: that answer holds its
    /// state, its comment count and when it was last updated. The pull request's own answer also
    /// holds its whole repository, so its tag changes while the pull request does not. Neither
    /// tells of checks, so a watch reads its fingerprint sooner for this and never leaves one out
    /// for it.
    ///
    /// `null` when the host does not tell: a repository with issues turned off has none, and a
    /// token can be allowed pull requests alone.
    pub(super) async fn watch_changes(
        &self,
        repo: &Repository,
        number: u64,
        known: Option<&str>,
    ) -> Result<Value, Error> {
        let path = format!("/repos/{}/{}/issues/{number}", repo.owner, repo.name);
        let answer = self.client.get_if_changed(&repo.host, &path, known).await;
        Ok(match answer {
            Ok(None) => json!({ "changed": false }),
            Ok(Some(response)) => match response.entity_tag() {
                Some(tag) => json!({ "changed": true, "etag": tag }),
                None => Value::Null,
            },
            Err(Error::NotFound) => Value::Null,
            Err(Error::Response(status)) if !status.is_server_error() => Value::Null,
            Err(error) => return Err(error),
        })
    }

    pub(super) async fn stack(
        &self,
        repo: &Repository,
        number: u64,
        include_details: bool,
    ) -> Result<Value, Error> {
        let credential = self.client.authorize(&repo.host).await?;
        let path = format!("/repos/{}/{}/stacks", repo.owner, repo.name);
        let result = credential
            .rest(&format!("{path}?pull_request={number}"))
            .await;
        let list = match result {
            Ok(list) => list,
            Err(Error::NotFound) => return Ok(Value::Null),
            Err(error) => return Err(error),
        };
        let Some(first) = list.as_array().ok_or(Error::InvalidJson)?.first() else {
            return Ok(Value::Null);
        };
        if include_details {
            let stack = first["number"].as_u64().ok_or(Error::InvalidJson)?;
            return match credential.rest(&format!("{path}/{stack}")).await {
                Ok(detail) => decode_stack(&detail),
                Err(Error::NotFound) => Ok(Value::Null),
                Err(error) => Err(error),
            };
        }
        decode_stack(first)
    }
}

fn fingerprint(pr: &Value) -> Result<Value, Error> {
    let contexts = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"];
    let count = |connection: &str| pr[connection]["totalCount"].as_u64();
    let newest_edit = |connection: &str| {
        rows(&pr[connection])
            .filter_map(|node| text(node, "lastEditedAt"))
            .max()
            .unwrap_or("")
    };
    let status = format!(
        "{} {} {} {} {} {}",
        text(pr, "state").ok_or(Error::InvalidJson)?,
        text(pr, "mergeable").ok_or(Error::InvalidJson)?,
        text(pr, "headRefOid").ok_or(Error::InvalidJson)?,
        state_counts(&contexts["checkRunCountsByState"]),
        state_counts(&contexts["statusContextCountsByState"]),
        pr["mergeQueueRemovals"]["filteredCount"]
            .as_u64()
            .unwrap_or(0),
    );
    let remarks = format!(
        "{} {} {} {} {}",
        count("comments").ok_or(Error::InvalidJson)?,
        newest_edit("comments"),
        count("reviews").unwrap_or(0),
        newest_edit("reviews"),
        count("reviewThreads").ok_or(Error::InvalidJson)?,
    );
    Ok(json!({"status": status, "remarks": remarks}))
}

fn state_counts(counts: &Value) -> String {
    let mut counts = counts
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let count = item["count"].as_u64().filter(|count| *count > 0)?;
            Some(format!("{}:{count}", text(item, "state")?))
        })
        .collect::<Vec<_>>();
    counts.sort_unstable();
    counts.join(",")
}

fn decode_stack(stack: &Value) -> Result<Value, Error> {
    let number = stack["number"].as_u64().ok_or(Error::InvalidJson)?;
    let id = stack["id"]
        .as_i64()
        .map(|id| id.to_string())
        .or_else(|| {
            text(stack, "id")
                .or_else(|| text(stack, "node_id"))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| number.to_string());
    let url = text(stack, "html_url")
        .or_else(|| text(stack, "url"))
        .ok_or(Error::InvalidJson)?;
    let base = text(stack, "base")
        .or_else(|| text(&stack["base"], "ref"))
        .ok_or(Error::InvalidJson)?;
    let mut layers = Vec::new();
    for layer in stack["pull_requests"]
        .as_array()
        .ok_or(Error::InvalidJson)?
    {
        let number = layer["number"].as_u64().ok_or(Error::InvalidJson)?;
        let head = text(&layer["head"], "ref").ok_or(Error::InvalidJson)?;
        let state = if layer["merged_at"].is_string() {
            "merged"
        } else {
            match text(layer, "state") {
                Some("MERGED" | "merged") => "merged",
                Some("CLOSED" | "closed") => "closed",
                _ => "open",
            }
        };
        let mut summary = json!({"number": number, "headBranch": head, "state": state});
        for (name, value) in [
            ("title", &layer["title"]),
            ("isDraft", &layer["draft"]),
            ("headSha", &layer["head"]["sha"]),
        ] {
            if !value.is_null() {
                summary[name] = value.clone();
            }
        }
        layers.push(summary);
    }
    Ok(json!({"id": id, "number": number, "url": url, "base": base, "layers": layers}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_detect_check_changes_and_comment_edits_independently() {
        let mut pull = json!({
            "state": "OPEN", "mergeable": "MERGEABLE", "headRefOid": "abc",
            "comments": {"totalCount": 2, "nodes": [{"lastEditedAt": "2026-06-21T00:00:00Z"}]},
            "reviews": {"totalCount": 0, "nodes": []}, "reviewThreads": {"totalCount": 1},
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {
                "checkRunCountsByState": [
                    {"state": "SUCCESS", "count": 2}, {"state": "FAILURE", "count": 1},
                    {"state": "PENDING", "count": 0}
                ]
            }}}}]}
        });
        let before = fingerprint(&pull).unwrap();
        assert_eq!(
            before["status"],
            "OPEN MERGEABLE abc FAILURE:1,SUCCESS:2  0"
        );
        pull["comments"]["nodes"][0]["lastEditedAt"] = json!("2026-06-22T00:00:00Z");
        let after = fingerprint(&pull).unwrap();
        assert_eq!(before["status"], after["status"]);
        assert_ne!(before["remarks"], after["remarks"]);
    }
}
