//! What a workflow's step that waits for a pull request reads of it. When that ends the wait is
//! decided in `tern_server_workflow_model::pull_request`.

use serde_json::{Value, json};
use tern_server_workflow_model::github::Unread;
use tern_server_workflow_model::pull_request::{
    Awaits, Check, CheckState, Review, Seen, Stands, Watch,
};

use super::super::SourceControl;
use super::super::github::Error;
use super::super::items::unread;
use super::super::repository::{Reads, Repository};
use super::checks::read_core;
use super::detail::{rows, text};

/// The last approval or refusal of each reviewer who can write to the repository. Anyone can review
/// a public repository's pull request.
const REVIEWS: &str = "query AwaitedReviews($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner name:$name){pullRequest(number:$number){\
    latestOpinionatedReviews(first:100 writersOnly:true){nodes{\
    state submittedAt bodyText author{login}}}}}}";

impl SourceControl {
    pub(crate) async fn awaited(&self, watch: &Watch) -> Result<Seen, Unread> {
        let (reads, _) = self.github.get().ok_or_else(|| Unread {
            why: "This server does not read GitHub.".to_owned(),
            retry_at: None,
        })?;
        let repository = Repository::of_full(&watch.repository)?;
        let seen = reads.awaited(&repository, watch).await;
        seen.map_err(|error| match error {
            Error::NotFound => Unread {
                why: format!(
                    "GitHub has no pull request #{} in {}, or this account cannot see it.",
                    watch.number, watch.repository
                ),
                retry_at: None,
            },
            error => unread(&error),
        })
    }
}

impl Reads {
    async fn awaited(&self, repository: &Repository, watch: &Watch) -> Result<Seen, Error> {
        let credential = self.client.authorize(&repository.host).await?;
        let core = read_core(&credential, repository, watch.number).await?;
        let row = &core.data["pullRequest"];
        let reviews = match watch.awaits {
            Awaits::Checks => Vec::new(),
            Awaits::Review => {
                let Repository { owner, name, .. } = repository;
                let variables = json!({ "owner": owner, "name": name, "number": watch.number });
                let answer = credential.graphql(REVIEWS, variables).await?;
                let row = &answer.body["data"]["repository"]["pullRequest"];
                let reviews = rows(&row["latestOpinionatedReviews"]);
                reviews.filter_map(review).collect()
            }
        };
        let checks = core.check_reply["checks"].as_array();
        Ok(Seen {
            stands: match core.check_reply["state"].as_str() {
                Some("merged") => Stands::Merged,
                Some("closed") => Stands::Closed,
                _ => Stands::Open,
            },
            commit: text(row, "headRefOid")
                .ok_or(Error::InvalidJson)?
                .to_owned(),
            checks: checks.into_iter().flatten().map(check).collect(),
            reviews,
            lacks_approval: row["reviewDecision"] == "REVIEW_REQUIRED",
        })
    }
}

fn check(row: &Value) -> Check {
    Check {
        name: text(row, "name").unwrap_or("a check").to_owned(),
        // One whose run waits for a maintainer, or whose state could not be read, is not over.
        state: match row["status"].as_str() {
            _ if row["placeholder"] == true => CheckState::Open,
            Some("failure" | "cancelled") => CheckState::Failed,
            Some("success" | "skipped" | "neutral") => CheckState::Passed,
            _ => CheckState::Open,
        },
        required: row["required"] == true,
        url: text(row, "url").map(str::to_owned),
    }
}

/// `None` for one that was dismissed.
fn review(row: &Value) -> Option<Review> {
    Some(Review {
        by: text(&row["author"], "login")
            .unwrap_or("Someone")
            .to_owned(),
        approves: match row["state"].as_str()? {
            "APPROVED" => true,
            "CHANGES_REQUESTED" => false,
            _ => return None,
        },
        at: row["submittedAt"].as_str()?.parse().ok()?,
        text: text(row, "bodyText").unwrap_or_default().to_owned(),
    })
}
