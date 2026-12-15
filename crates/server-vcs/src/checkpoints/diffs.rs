//! Checkpoint diff summary parsing and `orchestration.getTurnDiff` /
//! `orchestration.getFullThreadDiff`, ported from upstream's `checkpointing/Diffs.ts`,
//! `checkpointing/CheckpointDiffQuery.ts`, and `checkpointing/Errors.ts`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tern_server_files::collation::SortKey;
use tern_server_files::node;
use tern_server_provider::ids;
use tern_server_wire::{Answer, schema::is_js_whitespace};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::driver::{
    CHECKPOINT_DIFF_MAX_OUTPUT_BYTES, DiffCheckpointsInput, DiffFormat, GitCheckpointDriver,
};
use super::folders::nested_scope_paths;

pub const CHECKPOINT_DIFF_TRUNCATED_MARKER: &str = "\n\n[truncated]";
const MAX_PATHSPEC_CHARS: usize = 24_000;
const REPOSITORY_DIFF_CONCURRENCY: usize = 6;

/// One file entry parsed from `git diff --numstat -z`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnDiffFileSummary {
    pub path: String,
    pub previous_path: Option<String>,
    pub additions: u64,
    pub deletions: u64,
}

/// `parseTurnDiffFilesFromNumstat` (`checkpointing/Diffs.ts`).
pub fn parse_turn_diff_files_from_numstat(numstat: &str) -> Vec<TurnDiffFileSummary> {
    let records: Vec<&str> = numstat.split('\0').collect();
    let mut files = Vec::new();
    let mut index = 0;
    while index < records.len() {
        let record = records[index];
        let Some((add_str, rest)) = record.split_once('\t') else {
            index += 1;
            continue;
        };
        let Some((del_str, path_part)) = rest.split_once('\t') else {
            index += 1;
            continue;
        };
        let valid_count =
            |s: &str| s == "-" || (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        if !valid_count(add_str) || !valid_count(del_str) {
            index += 1;
            continue;
        }
        let additions = if add_str == "-" {
            0
        } else {
            add_str.parse::<u64>().unwrap_or(0)
        };
        let deletions = if del_str == "-" {
            0
        } else {
            del_str.parse::<u64>().unwrap_or(0)
        };
        let (path, previous_path) = if path_part.is_empty() {
            let prev = records.get(index + 1).map(|s| (*s).to_owned());
            let next = records.get(index + 2).copied().unwrap_or("");
            index += 2;
            (next.to_owned(), prev)
        } else {
            (path_part.to_owned(), None)
        };
        index += 1;
        if path.is_empty() {
            continue;
        }
        files.push(TurnDiffFileSummary {
            path,
            previous_path,
            additions,
            deletions,
        });
    }
    files.sort_by_cached_key(|file| SortKey::new(&file.path, false));
    files
}

/// `isGitImport` (`checkpointing/Diffs.ts`).
pub fn is_git_import(file: &TurnDiffFileSummary, authored_paths: Option<&HashSet<String>>) -> bool {
    let Some(authored) = authored_paths else {
        return false;
    };
    !authored.contains(&file.path)
        && file
            .previous_path
            .as_ref()
            .is_none_or(|prev| !authored.contains(prev))
}

fn batch_file_paths(files: &[TurnDiffFileSummary]) -> Vec<Vec<String>> {
    let mut batches = Vec::new();
    let mut batch = Vec::new();
    let mut length = 0usize;
    for file in files {
        let mut size = file.path.len() + 16;
        if let Some(ref prev) = file.previous_path {
            size += prev.len() + 16;
        }
        if !batch.is_empty() && length + size > MAX_PATHSPEC_CHARS {
            batches.push(std::mem::take(&mut batch));
            length = 0;
        }
        if let Some(ref prev) = file.previous_path {
            batch.push(prev.clone());
        }
        batch.push(file.path.clone());
        length += size;
    }
    if !batch.is_empty() {
        batches.push(batch);
    }
    batches
}

#[derive(Debug, Clone)]
struct ContextRun {
    id: String,
    status: String,
}

#[derive(Debug, Clone)]
struct ContextScope {
    id: String,
    kind: String,
    cwd: String,
    label: Option<String>,
    repository_path: Option<String>,
}

#[derive(Debug, Clone)]
struct ContextCheckpoint {
    scope_id: String,
    run_id: Option<String>,
    ordinal_within_scope: i64,
    app_run_ordinal: Option<i64>,
    status: String,
    checkpoint_ref: String,
}

struct CheckpointContext {
    runs: Vec<ContextRun>,
    scopes: Vec<ContextScope>,
    checkpoints: Vec<ContextCheckpoint>,
}

impl CheckpointContext {
    fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let runs = obj
            .get("runs")?
            .as_array()?
            .iter()
            .filter_map(|run| {
                Some(ContextRun {
                    id: run.get("id")?.as_str()?.to_owned(),
                    status: run.get("status")?.as_str()?.to_owned(),
                })
            })
            .collect();
        let scopes = obj
            .get("checkpointScopes")?
            .as_array()?
            .iter()
            .filter_map(|scope| {
                Some(ContextScope {
                    id: scope.get("id")?.as_str()?.to_owned(),
                    kind: scope.get("kind")?.as_str()?.to_owned(),
                    cwd: scope.get("cwd")?.as_str()?.to_owned(),
                    label: scope
                        .get("label")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    repository_path: scope
                        .get("repositoryPath")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
            })
            .collect();
        let checkpoints = obj
            .get("checkpoints")?
            .as_array()?
            .iter()
            .filter_map(|cp| {
                Some(ContextCheckpoint {
                    scope_id: cp.get("scopeId")?.as_str()?.to_owned(),
                    run_id: cp.get("runId").and_then(Value::as_str).map(str::to_owned),
                    ordinal_within_scope: cp.get("ordinalWithinScope")?.as_i64()?,
                    app_run_ordinal: cp.get("appRunOrdinal").and_then(Value::as_i64),
                    status: cp.get("status")?.as_str()?.to_owned(),
                    checkpoint_ref: cp.get("ref")?.as_str()?.to_owned(),
                })
            })
            .collect();
        Some(Self {
            runs,
            scopes,
            checkpoints,
        })
    }
}

#[derive(Debug, Clone)]
struct Comparison {
    cwd: String,
    from_checkpoint_ref: String,
    to_checkpoint_ref: String,
    ignore_whitespace: bool,
    exclude_paths: Option<Vec<String>>,
}

struct QueryFailure {
    name: &'static str,
    message: String,
}

impl QueryFailure {
    fn into_rpc_error(self, full: bool) -> Value {
        let (tag, message) = if full {
            (
                "OrchestrationGetFullThreadDiffError",
                "Failed to load full thread diff",
            )
        } else {
            ("OrchestrationGetTurnDiffError", "Failed to load turn diff")
        };
        let mut cause = Map::new();
        cause.insert("name".to_owned(), json!(self.name));
        cause.insert("message".to_owned(), json!(self.message));
        let mut err = Map::new();
        err.insert("_tag".to_owned(), json!(tag));
        err.insert("message".to_owned(), json!(message));
        err.insert("cause".to_owned(), Value::Object(cause));
        Value::Object(err)
    }
}

/// Validates and executes `orchestration.getTurnDiff` or `orchestration.getFullThreadDiff`.
pub async fn turn_diff(
    driver: &Arc<GitCheckpointDriver>,
    method: &str,
    payload: Option<&Value>,
    context: Option<&Value>,
) -> Answer {
    let full = method == "orchestration.getFullThreadDiff";
    let (thread_id, from_turn_count, to_turn_count, ignore_whitespace) =
        match decode_input(method, full, payload) {
            Ok(parsed) => parsed,
            Err(defect) => return Answer::Defect(defect),
        };

    if full && to_turn_count == 0 {
        return Answer::Exit(Ok(build_turn_diff_result(&thread_id, 0, 0, "", None)));
    }

    match get_turn_diff(
        driver,
        &thread_id,
        from_turn_count,
        to_turn_count,
        ignore_whitespace,
        context,
    )
    .await
    {
        Ok(value) => Answer::Exit(Ok(value)),
        Err(failure) => Answer::Exit(Err(failure.into_rpc_error(full))),
    }
}

fn decode_input(
    method: &str,
    full: bool,
    payload: Option<&Value>,
) -> Result<(String, i64, i64, bool), String> {
    let defect = || format!("{method} payload does not match its schema");
    let obj = payload.and_then(Value::as_object).ok_or_else(defect)?;
    let thread_id = obj
        .get("threadId")
        .and_then(Value::as_str)
        .map(|s| s.trim_matches(is_js_whitespace))
        .filter(|s| !s.is_empty())
        .ok_or_else(defect)?
        .to_owned();
    let non_negative_int = |key: &str| -> Result<i64, String> {
        let value = obj.get(key).ok_or_else(defect)?;
        if let Some(n) = value.as_i64()
            && n >= 0
        {
            return Ok(n);
        }
        if let Some(f) = value.as_f64()
            && f.is_finite()
            && f >= 0.0
            && f.fract() == 0.0
            && f <= i64::MAX as f64
        {
            return Ok(f as i64);
        }
        Err(defect())
    };
    let to_turn_count = non_negative_int("toTurnCount")?;
    let from_turn_count = if full {
        0
    } else {
        let from = non_negative_int("fromTurnCount")?;
        if from > to_turn_count {
            return Err("fromTurnCount must be less than or equal to toTurnCount".to_owned());
        }
        from
    };
    let ignore_whitespace = match obj.get("ignoreWhitespace") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(defect()),
    };
    Ok((thread_id, from_turn_count, to_turn_count, ignore_whitespace))
}

async fn get_turn_diff(
    driver: &Arc<GitCheckpointDriver>,
    thread_id: &str,
    from_turn_count: i64,
    to_turn_count: i64,
    ignore_whitespace: bool,
    context: Option<&Value>,
) -> Result<Value, QueryFailure> {
    let operation = "CheckpointDiffQuery.getTurnDiff";
    if from_turn_count == to_turn_count {
        return Ok(build_turn_diff_result(
            thread_id,
            from_turn_count,
            to_turn_count,
            "",
            None,
        ));
    }

    let Some(projection) = context.and_then(CheckpointContext::from_value) else {
        return Err(QueryFailure {
            name: "CheckpointThreadNotFoundError",
            message: format!(
                "Checkpoint invariant violation in {operation}: Thread '{thread_id}' not found."
            ),
        });
    };

    let completed_run_ids: HashSet<&str> = projection
        .runs
        .iter()
        .filter(|run| run.status == "completed")
        .map(|run| run.id.as_str())
        .collect();
    let has_repositories = projection
        .scopes
        .iter()
        .any(|scope| scope.repository_path.is_some());

    let turn_checkpoints: Vec<&ContextCheckpoint> = projection
        .checkpoints
        .iter()
        .filter(|cp| {
            (cp.status == "ready" || cp.status == "missing")
                && cp.app_run_ordinal.is_some()
                && cp
                    .run_id
                    .as_deref()
                    .is_some_and(|id| completed_run_ids.contains(id))
        })
        .collect();
    let ready_checkpoints: Vec<&ContextCheckpoint> = turn_checkpoints
        .iter()
        .copied()
        .filter(|cp| cp.status == "ready")
        .collect();
    let max_turn_count = turn_checkpoints
        .iter()
        .filter_map(|cp| cp.app_run_ordinal)
        .fold(0i64, i64::max);

    if to_turn_count > max_turn_count {
        return Err(QueryFailure {
            name: "CheckpointTurnRangeUnavailableError",
            message: format!(
                "Checkpoint unavailable for thread {thread_id} turn {to_turn_count}: Turn diff range exceeds current turn count: requested {to_turn_count}, current {max_turn_count}."
            ),
        });
    }

    let Some(to_checkpoint) = turn_checkpoints
        .iter()
        .copied()
        .find(|cp| cp.app_run_ordinal == Some(to_turn_count))
    else {
        return Err(QueryFailure {
            name: "CheckpointRefUnavailableError",
            message: format!(
                "Checkpoint unavailable for thread {thread_id} turn {to_turn_count}: Checkpoint ref is unavailable for turn {to_turn_count}."
            ),
        });
    };

    let Some(to_scope) = projection
        .scopes
        .iter()
        .find(|scope| scope.id == to_checkpoint.scope_id)
    else {
        return Err(QueryFailure {
            name: "CheckpointWorkspacePathMissingError",
            message: format!(
                "Checkpoint invariant violation in {operation}: Workspace path missing for thread '{thread_id}' when computing turn diff."
            ),
        });
    };

    let nested = if has_repositories {
        let mut scope_pairs: Vec<(&str, &str)> =
            vec![(to_scope.id.as_str(), to_scope.cwd.as_str())];
        for scope in &projection.scopes {
            if scope.repository_path.is_some()
                && projection
                    .checkpoints
                    .iter()
                    .any(|cp| cp.scope_id == scope.id && cp.ordinal_within_scope <= to_turn_count)
            {
                scope_pairs.push((scope.id.as_str(), scope.cwd.as_str()));
            }
        }
        Some(nested_scope_paths(&scope_pairs))
    } else {
        None
    };

    if to_checkpoint.status == "missing" {
        let repositories = match &nested {
            Some(nested) => Some(
                repository_diffs(
                    driver,
                    &projection,
                    &to_scope.cwd,
                    from_turn_count,
                    to_turn_count,
                    ignore_whitespace,
                    nested,
                    CHECKPOINT_DIFF_MAX_OUTPUT_BYTES,
                )
                .await,
            ),
            None => None,
        };
        return Ok(build_turn_diff_result(
            thread_id,
            from_turn_count,
            to_turn_count,
            "",
            repositories,
        ));
    }

    let parent_checkpoint = if from_turn_count == to_turn_count - 1 {
        projection.checkpoints.iter().find(|cp| {
            cp.status == "ready"
                && cp.scope_id == to_checkpoint.scope_id
                && cp.ordinal_within_scope == to_checkpoint.ordinal_within_scope - 1
        })
    } else {
        None
    };

    let from_checkpoint_ref = if from_turn_count == 0 {
        projection
            .scopes
            .iter()
            .find(|scope| scope.kind == "root_run")
            .map(|first_scope| ids::checkpoint_ref(&first_scope.id, 0))
    } else {
        parent_checkpoint
            .or_else(|| {
                ready_checkpoints
                    .iter()
                    .copied()
                    .find(|cp| cp.app_run_ordinal == Some(from_turn_count))
            })
            .map(|cp| cp.checkpoint_ref.clone())
    };

    let from_checkpoint_ref = match from_checkpoint_ref {
        Some(name) => Some(driver.stored_checkpoint_ref(&to_scope.cwd, name).await),
        None => None,
    };
    let Some(from_checkpoint_ref) = from_checkpoint_ref else {
        return Err(QueryFailure {
            name: "CheckpointRefUnavailableError",
            message: format!(
                "Checkpoint unavailable for thread {thread_id} turn {from_turn_count}: Checkpoint ref is unavailable for turn {from_turn_count}."
            ),
        });
    };

    let exclude_paths = nested
        .as_ref()
        .and_then(|map| map.get(&to_scope.id))
        .cloned();
    let comparison = Comparison {
        cwd: to_scope.cwd.clone(),
        from_checkpoint_ref,
        to_checkpoint_ref: to_checkpoint.checkpoint_ref.clone(),
        ignore_whitespace,
        exclude_paths,
    };
    let diff = patch_between(driver, &comparison, CHECKPOINT_DIFF_MAX_OUTPUT_BYTES)
        .await
        .map_err(|error| QueryFailure {
            name: error.tag(),
            message: error.to_string(),
        })?;
    let repositories = match &nested {
        Some(nested) => Some(
            repository_diffs(
                driver,
                &projection,
                &to_scope.cwd,
                from_turn_count,
                to_turn_count,
                ignore_whitespace,
                nested,
                CHECKPOINT_DIFF_MAX_OUTPUT_BYTES.saturating_sub(diff.len()),
            )
            .await,
        ),
        None => None,
    };
    Ok(build_turn_diff_result(
        thread_id,
        from_turn_count,
        to_turn_count,
        &diff,
        repositories,
    ))
}

async fn retained_file_paths(
    driver: &GitCheckpointDriver,
    comparison: &Comparison,
) -> Option<Vec<TurnDiffFileSummary>> {
    let authored = driver
        .list_authored_paths(
            &comparison.cwd,
            &comparison.from_checkpoint_ref,
            &comparison.to_checkpoint_ref,
            None,
        )
        .await
        .ok()
        .flatten()?;
    let numstat = driver
        .diff_checkpoints(&DiffCheckpointsInput {
            cwd: &comparison.cwd,
            from_checkpoint_ref: &comparison.from_checkpoint_ref,
            to_checkpoint_ref: &comparison.to_checkpoint_ref,
            fallback_from_to_head: false,
            ignore_whitespace: comparison.ignore_whitespace,
            format: DiffFormat::Numstat,
            max_output_bytes: None,
            file_paths: None,
            exclude_paths: comparison.exclude_paths.as_deref(),
            range: None,
        })
        .await
        .ok();
    let files = numstat
        .as_deref()
        .map(parse_turn_diff_files_from_numstat)
        .unwrap_or_default();
    let retained: Vec<TurnDiffFileSummary> = files
        .iter()
        .filter(|file| !is_git_import(file, Some(&authored)))
        .cloned()
        .collect();
    if retained.len() == files.len() {
        None
    } else {
        Some(retained)
    }
}

async fn patch_between(
    driver: &GitCheckpointDriver,
    comparison: &Comparison,
    max_bytes: usize,
) -> Result<String, super::process::VcsError> {
    let retained = retained_file_paths(driver, comparison).await;
    let batches: Vec<Option<Vec<String>>> = match retained {
        None => vec![None],
        Some(files) => batch_file_paths(&files).into_iter().map(Some).collect(),
    };
    let mut diff = String::new();
    let mut remaining_bytes = max_bytes;
    for batch in batches {
        let patch = driver
            .diff_checkpoints(&DiffCheckpointsInput {
                cwd: &comparison.cwd,
                from_checkpoint_ref: &comparison.from_checkpoint_ref,
                to_checkpoint_ref: &comparison.to_checkpoint_ref,
                fallback_from_to_head: false,
                ignore_whitespace: comparison.ignore_whitespace,
                format: DiffFormat::Patch,
                max_output_bytes: Some(remaining_bytes.saturating_add(1)),
                file_paths: batch.as_deref(),
                exclude_paths: comparison.exclude_paths.as_deref(),
                range: None,
            })
            .await?;
        let patch_bytes = patch.len();
        diff.push_str(&patch);
        if patch_bytes > remaining_bytes {
            let limit = max_bytes.saturating_sub(CHECKPOINT_DIFF_TRUNCATED_MARKER.len());
            diff = truncate_utf8_bytes(&diff, limit) + CHECKPOINT_DIFF_TRUNCATED_MARKER;
            break;
        }
        remaining_bytes -= patch_bytes;
    }
    Ok(diff)
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn repository_diff_range<'a>(
    checkpoints: &[&'a ContextCheckpoint],
    from_turn_count: i64,
    to_turn_count: i64,
) -> Option<(&'a ContextCheckpoint, &'a ContextCheckpoint)> {
    let mut ready: Vec<&ContextCheckpoint> = checkpoints
        .iter()
        .copied()
        .filter(|cp| {
            cp.status == "ready"
                && cp.ordinal_within_scope >= from_turn_count
                && cp.ordinal_within_scope <= to_turn_count
        })
        .collect();
    ready.sort_by_key(|cp| cp.ordinal_within_scope);
    let from = *ready.first()?;
    let to = *ready.last()?;
    if std::ptr::eq(from, to) {
        None
    } else {
        Some((from, to))
    }
}

#[allow(clippy::too_many_arguments)]
async fn repository_diffs(
    driver: &Arc<GitCheckpointDriver>,
    projection: &CheckpointContext,
    thread_cwd: &str,
    from_turn_count: i64,
    to_turn_count: i64,
    ignore_whitespace: bool,
    nested: &HashMap<String, Vec<String>>,
    max_bytes: usize,
) -> Vec<Value> {
    let candidates: Vec<(usize, ContextScope, Comparison)> = projection
        .scopes
        .iter()
        .filter(|scope| scope.repository_path.is_some())
        .enumerate()
        .filter_map(|(order, scope)| {
            let scope_cps: Vec<&ContextCheckpoint> = projection
                .checkpoints
                .iter()
                .filter(|cp| cp.scope_id == scope.id)
                .collect();
            let (from, to) = repository_diff_range(&scope_cps, from_turn_count, to_turn_count)?;
            let comparison = Comparison {
                cwd: scope.cwd.clone(),
                from_checkpoint_ref: from.checkpoint_ref.clone(),
                to_checkpoint_ref: to.checkpoint_ref.clone(),
                ignore_whitespace,
                exclude_paths: nested.get(&scope.id).cloned(),
            };
            Some((order, scope.clone(), comparison))
        })
        .collect();

    let sem = Arc::new(Semaphore::new(REPOSITORY_DIFF_CONCURRENCY));
    let mut join_set = JoinSet::new();
    for (order, scope, comparison) in candidates {
        let driver = driver.clone();
        let sem = sem.clone();
        join_set.spawn(async move {
            let _permit = sem.acquire_owned().await.ok()?;
            let res = driver
                .diff_checkpoints(&DiffCheckpointsInput {
                    cwd: &comparison.cwd,
                    from_checkpoint_ref: &comparison.from_checkpoint_ref,
                    to_checkpoint_ref: &comparison.to_checkpoint_ref,
                    fallback_from_to_head: false,
                    ignore_whitespace: comparison.ignore_whitespace,
                    format: DiffFormat::Numstat,
                    max_output_bytes: None,
                    file_paths: None,
                    exclude_paths: comparison.exclude_paths.as_deref(),
                    range: None,
                })
                .await;
            match res {
                Ok(numstat) if !numstat.is_empty() => Some((order, scope, comparison)),
                Ok(_) => None,
                Err(error) => {
                    tracing::warn!(
                        scope_id = scope.id,
                        %error,
                        "checkpoint repository diff unavailable"
                    );
                    None
                }
            }
        });
    }

    let mut changed = Vec::new();
    while let Some(res) = join_set.join_next().await {
        if let Ok(Some(item)) = res {
            changed.push(item);
        }
    }
    changed.sort_by_key(|(order, _, _)| *order);

    let mut repositories = Vec::new();
    let mut remaining_bytes = max_bytes;
    for (_, scope, comparison) in changed {
        let diff = match patch_between(driver, &comparison, remaining_bytes).await {
            Ok(diff) => diff,
            Err(error) => {
                tracing::warn!(
                    scope_id = scope.id,
                    %error,
                    "checkpoint repository diff unavailable"
                );
                continue;
            }
        };
        if diff.is_empty() {
            continue;
        }
        remaining_bytes = remaining_bytes.saturating_sub(diff.len());
        let name = scope
            .label
            .clone()
            .unwrap_or_else(|| node::basename(&scope.cwd));
        let repository_path = scope
            .repository_path
            .clone()
            .unwrap_or_else(|| scope.cwd.clone());
        let relative_path = node::relative(thread_cwd, &scope.cwd);
        let mut entry = Map::new();
        entry.insert("name".to_owned(), json!(name));
        entry.insert("repositoryPath".to_owned(), json!(repository_path));
        entry.insert("relativePath".to_owned(), json!(relative_path));
        entry.insert("diff".to_owned(), json!(diff));
        repositories.push(Value::Object(entry));
    }
    repositories
}

fn build_turn_diff_result(
    thread_id: &str,
    from_turn_count: i64,
    to_turn_count: i64,
    diff: &str,
    repositories: Option<Vec<Value>>,
) -> Value {
    let mut out = Map::new();
    out.insert("fromTurnCount".to_owned(), json!(from_turn_count));
    out.insert("toTurnCount".to_owned(), json!(to_turn_count));
    out.insert("threadId".to_owned(), json!(thread_id));
    out.insert("diff".to_owned(), json!(diff));
    if let Some(repositories) = repositories {
        out.insert("repositories".to_owned(), Value::Array(repositories));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numstat_with_renames_and_binary_files() {
        let numstat = "3\t1\tREADME.md\0-\t-\tlogo.png\x002\t0\t\0old.txt\0new.txt\0";
        let files = parse_turn_diff_files_from_numstat(numstat);
        assert_eq!(
            files,
            vec![
                TurnDiffFileSummary {
                    path: "logo.png".into(),
                    previous_path: None,
                    additions: 0,
                    deletions: 0,
                },
                TurnDiffFileSummary {
                    path: "new.txt".into(),
                    previous_path: Some("old.txt".into()),
                    additions: 2,
                    deletions: 0,
                },
                TurnDiffFileSummary {
                    path: "README.md".into(),
                    previous_path: None,
                    additions: 3,
                    deletions: 1,
                },
            ]
        );
    }

    #[test]
    fn truncates_utf8_without_splitting_codepoints() {
        assert_eq!(truncate_utf8_bytes("ab😀cd", 4), "ab");
        assert_eq!(truncate_utf8_bytes("ab😀cd", 6), "ab😀");
    }
}
