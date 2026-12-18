//! The agent's active thread search: how well a thread's title, branch, pull requests and
//! project match, the order of those matches, and how the message hits share the answer with
//! them. `tern-server-projection`'s `search::threads` reads the candidates and the message hits
//! and hands them in.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::matcher::Matcher;
use super::{query, text};

/// A thread the search may name, as its row reads.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub branch: Option<String>,
    pub project_title: String,
    /// The `pullRequests` entries, then the linked and the branch's pull request, each `null`
    /// where it is missing or unreadable.
    pub pull_requests: Vec<Value>,
    pub updated_at: String,
}

impl Candidate {
    /// The best of its fields' matches for the folded `query`, branches and pull requests
    /// counting less and the project least, or `None` when none matches.
    pub fn score(&self, query: &str, matcher: &Matcher) -> Option<f64> {
        let quality = |field: &str| {
            if field.is_empty() {
                return None;
            }
            if query::fold_search_query(field) == query {
                return Some(2.0);
            }
            matcher
                .grade(field, &text::units(field))
                .ok()
                .flatten()
                .map(|matched| matched.quality)
        };
        let branch = self.branch.as_deref().unwrap_or_default();
        let pr_score = self
            .pull_requests
            .iter()
            .filter(|pr| pr["source"] != "stack-dismissed")
            .filter_map(|pr| {
                let number = pr["number"].as_u64()?;
                let repository = pr["repository"].as_str().unwrap_or_default();
                let title = pr["snapshot"]["title"].as_str().unwrap_or_default();
                let url = pr["url"].as_str().unwrap_or_default();
                if url.eq_ignore_ascii_case(query)
                    || format!("{repository}#{number}").eq_ignore_ascii_case(query)
                {
                    return Some(2.0);
                }
                quality(&format!("#{number} {title}"))
            })
            .max_by(f64::total_cmp);
        [
            quality(&self.title),
            quality(branch).map(|score| score * 0.65),
            pr_score.map(|score| score * 0.65),
            quality(&self.project_title).map(|score| score * 0.35),
        ]
        .into_iter()
        .flatten()
        .max_by(f64::total_cmp)
    }
}

/// The candidates that match the folded `query`, best first, then the most recently updated,
/// then by id.
pub fn metadata<'a>(
    candidates: &'a [Candidate],
    folded: &str,
    matcher: &Matcher,
) -> Vec<(&'a Candidate, f64)> {
    let mut metadata: Vec<_> = candidates
        .iter()
        .filter_map(|row| row.score(folded, matcher).map(|score| (row, score)))
        .collect();
    metadata.sort_by(|(left, left_score), (right, right_score)| {
        right_score
            .total_cmp(left_score)
            .then_with(|| right.updated_at.cmp(&left.updated_at))
            .then_with(|| left.id.cmp(&right.id))
    });
    metadata
}

/// The answer: the metadata matches, then the message hits of candidates, which keep up to a
/// fifth of `limit` for themselves, all cut to `limit`.
pub fn combine(
    candidates: &[Candidate],
    metadata: Vec<(&Candidate, f64)>,
    hits: Vec<Value>,
    limit: usize,
) -> Vec<Value> {
    let by_id: HashMap<_, _> = candidates
        .iter()
        .map(|row| (row.id.as_str(), row))
        .collect();
    let messages: Vec<_> = hits
        .into_iter()
        .filter_map(|hit| {
            let row = by_id.get(hit["threadId"].as_str()?)?;
            Some(json!({
                "threadId": row.id, "projectId": row.project_id, "title": row.title,
                "source": hit["source"], "snippet": hit["snippet"],
                "messageCreatedAt": hit["messageCreatedAt"],
            }))
        })
        .collect();
    let reserved = messages.len().min(limit / 5);
    metadata
        .into_iter()
        .take(limit - reserved)
        .map(|(row, _)| json!({
            "threadId": row.id, "projectId": row.project_id, "title": row.title, "source": "title",
        }))
        .chain(messages)
        .take(limit)
        .collect()
}
