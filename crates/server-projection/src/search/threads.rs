//! The agent's active thread search, with metadata hits ahead of message hits.

pub use tern_server_projection_model::search::threads::{Candidate, combine, metadata};

use rusqlite::Connection;
use serde_json::Value;
use tern_server_store::Source;

use super::{DEFAULT_LIMIT, Input, Matcher, Refusal, message_matches, query};

fn candidates(
    connection: &Connection,
    project: Option<&str>,
    step: Option<&str>,
) -> rusqlite::Result<Vec<Candidate>> {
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
            AND (?1 IS NULL OR t.project_id = ?1)
            AND (?2 IS NULL OR t.thread_id = ?2
                 OR json_extract(t.payload_json, '$.lineage.workflowStep') IS NOT 1)",
    )?;
    statement
        .query_map([project, step], |row| {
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

/// Find active top-level threads, with one result per thread and space for matching messages.
/// When the thread `step` asks, a workflow step's, the threads of other steps are left out.
pub fn search<S: Source>(
    store: &S,
    query: &str,
    limit: Option<usize>,
    project: Option<&str>,
    step: Option<&str>,
    now: f64,
) -> Result<Vec<Value>, Refusal> {
    let limit = limit.unwrap_or(DEFAULT_LIMIT);
    let folded = query::fold_search_query(query);
    if folded.is_empty() {
        return Ok(Vec::new());
    }
    let matcher = Matcher::new(query)?;
    let candidates = store.view(|snapshot| candidates(snapshot, project, step))?;
    let metadata = metadata(&candidates, &folded, &matcher);
    let excluded: Vec<_> = metadata.iter().map(|(row, _)| row.id.as_str()).collect();
    let input = Input {
        query: query.to_owned(),
        limit: Some(DEFAULT_LIMIT),
        project_ids: project.map(|id| vec![id.to_owned()]),
        titles_only: false,
    };
    let hits = message_matches(store, &input, now, &excluded, false)?;
    Ok(combine(&candidates, metadata, hits, limit))
}
