//! The agent's active thread search, with metadata hits ahead of message hits.

use std::collections::HashMap;

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server_store::Source;

use super::{DEFAULT_LIMIT, Input, Matcher, Refusal, message_matches, query, text};

struct Candidate {
    id: String,
    project_id: String,
    title: String,
    branch: Option<String>,
    project_title: String,
    pull_requests: Vec<Value>,
    updated_at: String,
}

fn candidates(connection: &Connection, project: Option<&str>) -> rusqlite::Result<Vec<Candidate>> {
    let mut statement = connection.prepare_cached(
        "SELECT t.thread_id, t.project_id, t.title,
                json_extract(t.payload_json, '$.branch'), p.title, t.updated_at,
                json_extract(t.payload_json, '$.pullRequests'),
                json_extract(t.payload_json, '$.linkedPullRequest'),
                json_extract(t.payload_json, '$.branchPullRequest')
           FROM orchestration_v2_projection_threads t
           JOIN projection_projects p ON p.project_id = t.project_id
          WHERE t.deleted_at IS NULL AND t.archived_at IS NULL AND p.deleted_at IS NULL
            AND json_extract(t.payload_json, '$.lineage.relationshipToParent') IS NOT 'subagent'
            AND json_extract(t.payload_json, '$.lineage.sideChat') IS NOT 1
            AND (?1 IS NULL OR t.project_id = ?1)",
    )?;
    statement
        .query_map([project], |row| {
            let pull_requests = |column| -> rusqlite::Result<Value> {
                Ok(row
                    .get::<_, Option<String>>(column)?
                    .and_then(|value| serde_json::from_str(&value).ok())
                    .unwrap_or(Value::Null))
            };
            let mut links = pull_requests(6)?.as_array().cloned().unwrap_or_default();
            links.extend([pull_requests(7)?, pull_requests(8)?]);
            Ok(Candidate {
                id: row.get(0)?,
                project_id: row.get(1)?,
                title: row.get(2)?,
                branch: row.get(3)?,
                project_title: row.get(4)?,
                updated_at: row.get(5)?,
                pull_requests: links,
            })
        })?
        .collect()
}

impl Candidate {
    fn score(&self, query: &str, matcher: &Matcher) -> Option<f64> {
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

/// Find active top-level threads, with one result per thread and space for matching messages.
pub fn search<S: Source>(
    store: &S,
    query: &str,
    limit: Option<usize>,
    project: Option<&str>,
    now: f64,
) -> Result<Vec<Value>, Refusal> {
    let limit = limit.unwrap_or(DEFAULT_LIMIT);
    let folded = query::fold_search_query(query);
    if folded.is_empty() {
        return Ok(Vec::new());
    }
    let matcher = Matcher::new(query)?;
    let candidates = store.view(|snapshot| candidates(snapshot, project))?;
    let by_id: HashMap<_, _> = candidates
        .iter()
        .map(|row| (row.id.as_str(), row))
        .collect();
    let mut metadata: Vec<_> = candidates
        .iter()
        .filter_map(|row| row.score(&folded, &matcher).map(|score| (row, score)))
        .collect();
    metadata.sort_by(|(left, left_score), (right, right_score)| {
        right_score
            .total_cmp(left_score)
            .then_with(|| right.updated_at.cmp(&left.updated_at))
            .then_with(|| left.id.cmp(&right.id))
    });
    let excluded: Vec<_> = metadata.iter().map(|(row, _)| row.id.as_str()).collect();
    let input = Input {
        query: query.to_owned(),
        limit: Some(DEFAULT_LIMIT),
        project_ids: project.map(|id| vec![id.to_owned()]),
        titles_only: false,
    };
    let messages: Vec<_> = message_matches(store, &input, now, &excluded, false)?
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
    Ok(metadata
        .into_iter()
        .take(limit - reserved)
        .map(|(row, _)| json!({
            "threadId": row.id, "projectId": row.project_id, "title": row.title, "source": "title",
        }))
        .chain(messages)
        .take(limit)
        .collect())
}
