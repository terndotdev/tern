//! `orchestration.searchThreads`: message matches from the search
//! index, graded and ranked as upstream ranks them.
//!
//! Upstream answers it with `ThreadSearch.search`
//! (`orchestration-v2/ThreadSearch.ts`): the newest hits of the FTS5 trigram
//! index (`orchestration_v2_message_search`), or a scan of the newest messages
//! without it, filtered in SQL; then in JavaScript each hit graded by
//! `messageMatcher`, one per thread, ranked by `rankMessageMatches` with the
//! user's picks and use, and cut to a snippet (`packages/shared/src/paletteSearch.ts`).
//! Rust runs the same SQL and ports the rest, on JavaScript's UTF-16 strings.
//!
//! What it refuses ([`Refusal`]):
//!
//! - `olderSettledBefore`, which adds shell rows of older settled threads.
//!   tern sends only `query`.
//! - A payload upstream would refuse, and a row upstream's decode would fail
//!   on.
//! - A message Rust cannot grade exactly as upstream: a fold that changes the
//!   text's length, a phrase with an empty folded word, or a time that is not
//!   written as `toISOString` writes it, since upstream compares those with
//!   `Date.parse` and `localeCompare`.

pub mod threads;

pub use tern_server_projection_model::search::{matcher, query, rank, snippet, text};

use std::collections::HashMap;
use std::sync::OnceLock;

use rusqlite::Connection;
use rusqlite::types::ValueRef;
use serde_json::Value;

use self::matcher::{Matcher, Unsure};
use self::query::Search;
use self::rank::{Row, Subject, best_per_thread, id, rank, source};
use tern_server_files::wire::Fields;
use tern_server_store::{ReadError, Source};
use tern_server_wire::schema::{js_trim, utf16_len};

/// `THREAD_SEARCH_QUERY_MAX_LENGTH`.
const QUERY_MAX_LENGTH: usize = 200;
const DEFAULT_LIMIT: usize = 50;
/// Without the index, how many of the newest messages a search scans.
const MESSAGE_SCAN_LIMIT: i64 = 20_000;

/// The input, as `OrchestrationV2SearchThreadsInput` decodes it.
#[derive(Debug, PartialEq)]
pub struct Input {
    /// Trimmed.
    pub query: String,
    pub limit: Option<usize>,
    pub project_ids: Option<Vec<String>>,
    /// `titlesOnly`: no message search at all.
    pub titles_only: bool,
}

/// Why Rust does not answer a search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The read failed.
    Store,
    /// A row or text Rust cannot answer for exactly as upstream would.
    Row,
}

impl From<Unsure> for Refusal {
    fn from(_: Unsure) -> Self {
        Self::Row
    }
}

impl From<ReadError> for Refusal {
    fn from(_: ReadError) -> Self {
        Self::Store
    }
}

impl Input {
    /// `None` for a payload upstream would refuse, or one with
    /// `olderSettledBefore`, which Rust does not serve.
    pub fn read(payload: &Value) -> Option<Self> {
        let fields = Fields::of(payload)?;
        let query = js_trim(fields.string("query")?);
        if !(2..=QUERY_MAX_LENGTH).contains(&utf16_len(query)) {
            return None;
        }
        let limit = fields.optional_int("limit", 1, 50)?;
        let object = payload.as_object()?;
        if object.contains_key("olderSettledBefore") {
            return None;
        }
        if object
            .get("environmentLabel")
            .is_some_and(|label| !label.is_string())
        {
            return None;
        }
        let titles_only = fields.optional_boolean("titlesOnly")?.unwrap_or(false);
        let project_ids = match object.get("projectIds") {
            None => None,
            Some(ids) => Some(
                ids.as_array()?
                    .iter()
                    .map(|id| {
                        let id = js_trim(id.as_str()?);
                        (!id.is_empty()).then(|| id.to_owned())
                    })
                    .collect::<Option<Vec<_>>>()?,
            ),
        };
        Some(Self {
            query: query.to_owned(),
            limit: limit.map(|limit| limit as usize),
            project_ids,
            titles_only,
        })
    }
}

/// The search's answer, `{ matches }`, at `now` in epoch milliseconds, read from `store`.
pub fn answer<S: Source>(store: &S, input: &Input, now: f64) -> Result<Value, Refusal> {
    if input.titles_only {
        return Ok(serde_json::json!({ "matches": [] }));
    }
    Ok(serde_json::json!({ "matches": message_matches(store, input, now, &[], true)? }))
}

fn message_matches<S: Source>(
    store: &S,
    input: &Input,
    now: f64,
    excluded: &[&str],
    use_picks: bool,
) -> Result<Vec<Value>, Refusal> {
    let matcher = Matcher::new(&input.query)?;
    #[expect(
        clippy::expect_used,
        reason = "Only a slice of string references is encoded into memory"
    )]
    let excluded = serde_json::to_string(excluded).expect("strings encode");
    let rows = store.view(|snapshot| hits(snapshot, input, &excluded))??;
    let best = best_per_thread(rows, &matcher)?;
    let subjects = if best.is_empty() {
        HashMap::new()
    } else {
        let ids: Vec<&str> = best.iter().map(|hit| hit.row.thread_id.as_str()).collect();
        store.view(|snapshot| subjects(snapshot, &ids))??
    };
    let ranked = rank(best, &subjects, &input.query, now, use_picks);
    ranked
        .into_iter()
        .take(input.limit.unwrap_or(DEFAULT_LIMIT))
        .map(|hit| hit.entry().map_err(Refusal::from))
        .collect()
}

/// The text of a column, or `Unsure` for one upstream's decode would refuse.
fn column_text(value: ValueRef<'_>) -> Result<Option<String>, Unsure> {
    match value {
        ValueRef::Null => Ok(None),
        ValueRef::Text(text) => std::str::from_utf8(text)
            .map(|text| Some(text.to_owned()))
            .map_err(|_| Unsure),
        _ => Err(Unsure),
    }
}

// SQLite's ltrim needs the characters `isAttachmentOnlyBootstrapPrompt`'s `\s` matches.
const BOOTSTRAP_PREFIX_WHITESPACE: &str = "\t\n\u{b}\u{c}\r \u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";
const ATTACHMENT_ONLY_BOOTSTRAP_PROMPT: &str = "[User attached one or more files without additional text. Respond using the conversation context and the attached files.]";

/// `nonPlaceholderMessageCondition` on `messages`.
fn non_placeholder() -> String {
    format!(
        "
  CASE
    WHEN NOT json_valid(messages.payload_json) THEN NULL
    WHEN substr(json_extract(messages.payload_json, '$.text'), 1, 11) = 'Ultrathink:' COLLATE NOCASE
      THEN ltrim(substr(json_extract(messages.payload_json, '$.text'), 12), '{BOOTSTRAP_PREFIX_WHITESPACE}')
    ELSE json_extract(messages.payload_json, '$.text')
  END COLLATE BINARY <> '{}'
",
        ATTACHMENT_ONLY_BOOTSTRAP_PROMPT.replace('\'', "''")
    )
}

/// `indexedMessageCondition` on `messages`.
fn indexed_message() -> String {
    format!(
        "
  messages.streaming = 0
  AND json_valid(messages.payload_json)
  AND (
    messages.role = 'assistant'
    OR (
      messages.role = 'user'
      AND COALESCE(json_extract(messages.payload_json, '$.createdBy'), 'user') = 'user'
    )
  )
  AND NOT EXISTS (
    SELECT 1 FROM orchestration_v2_projection_threads AS subagent_threads
    WHERE subagent_threads.thread_id = messages.thread_id
      AND json_valid(subagent_threads.payload_json)
      AND json_extract(subagent_threads.payload_json, '$.lineage.relationshipToParent') = 'subagent'
  )
  AND {}",
        non_placeholder()
    )
}

/// `messageSearchText`.
const MESSAGE_TEXT: &str =
    "COALESCE(messages.search_text, json_extract(messages.payload_json, '$.text'))";

/// `foldedMessageSearchText`: curly apostrophes straight.
fn folded_text() -> String {
    format!("replace(replace({MESSAGE_TEXT}, '’', ''''), '‘', '''')")
}

/// `messageHitsQuery`, with numbered parameters: 1 the project ids or null,
/// 2 the excluded thread ids, 3 the substrings, 4 the short spellings, 5 the
/// hit limit, 6 the FTS5 query or the scan limit, 7 the candidate offset.
fn hits_sql(indexed: bool) -> String {
    let source = if indexed {
        format!(
            "
          SELECT
            orchestration_v2_message_search.rowid AS \"messageRowid\",
            messages.message_id AS \"messageId\",
            messages.thread_id AS \"threadId\",
            eligible.project_id AS \"projectId\",
            messages.role AS source,
            {MESSAGE_TEXT} AS text,
            messages.created_at AS \"messageCreatedAt\"
          FROM orchestration_v2_message_search
          INNER JOIN orchestration_v2_projection_messages AS messages
            ON messages.rowid = orchestration_v2_message_search.rowid
          INNER JOIN eligible ON eligible.thread_id = messages.thread_id
          WHERE orchestration_v2_message_search MATCH ?6
            AND orchestration_v2_message_search.rowid >= coalesce((
              SELECT orchestration_v2_message_search.rowid FROM orchestration_v2_message_search
              WHERE orchestration_v2_message_search MATCH ?6
              ORDER BY orchestration_v2_message_search.rowid DESC
              LIMIT 1 OFFSET ?7
            ), 0)
            AND {}
        ",
            non_placeholder()
        )
    } else {
        format!(
            "
          SELECT
            messages.rowid AS \"messageRowid\",
            messages.message_id AS \"messageId\",
            messages.thread_id AS \"threadId\",
            eligible.project_id AS \"projectId\",
            messages.role AS source,
            {MESSAGE_TEXT} AS text,
            messages.created_at AS \"messageCreatedAt\"
          FROM orchestration_v2_projection_messages AS messages
          INNER JOIN eligible ON eligible.thread_id = messages.thread_id
          WHERE {}
            AND messages.rowid > (
              SELECT coalesce(max(rowid), 0) FROM orchestration_v2_projection_messages
            ) - ?6
        ",
            indexed_message()
        )
    };
    let folded = folded_text();
    format!(
        "
    WITH eligible AS MATERIALIZED (
      SELECT threads.thread_id, threads.project_id
      FROM orchestration_v2_projection_threads AS threads
      INNER JOIN projection_projects AS projects
        ON projects.project_id = threads.project_id
      WHERE threads.deleted_at IS NULL
        AND threads.archived_at IS NULL
        AND projects.deleted_at IS NULL
        AND (?1 IS NULL
          OR threads.project_id IN (SELECT value FROM json_each(?1)))
        AND threads.thread_id NOT IN (SELECT value FROM json_each(?2))
        AND json_extract(threads.payload_json, '$.lineage.relationshipToParent')
          IS NOT 'subagent'
        AND json_extract(threads.payload_json, '$.lineage.sideChat') IS NOT 1
    )
    {source}
      AND messages.message_id NOT LIKE 'async-answer:%'
      AND NOT EXISTS (
        SELECT 1 FROM orchestration_v2_projection_runs AS runs
        WHERE runs.run_id = messages.run_id
          AND (
            runs.status = 'rolled_back'
            OR (
              runs.status = 'cancelled'
              AND NOT EXISTS (
                SELECT 1 FROM orchestration_v2_projection_turn_items AS items
                WHERE items.thread_id = messages.thread_id
                  AND items.type IN ('user_message', 'assistant_message')
                  AND json_valid(items.payload_json)
                  AND json_extract(items.payload_json, '$.messageId') = +messages.message_id
                  AND items.run_id = runs.run_id
                  AND (
                    json_extract(items.payload_json, '$.inputIntent') IS NOT 'queued_turn'
                    OR json_extract(runs.payload_json, '$.startedAt') IS NOT NULL
                  )
              )
            )
          )
      )
      AND NOT EXISTS (
        SELECT 1 FROM (SELECT {folded} AS text) AS message,
          json_each(?3) AS substring
        WHERE instr(lower(message.text), json_extract(substring.value, '$.token')) = 0
          AND NOT (
            ({})
            AND message.text GLOB json_extract(substring.value, '$.accentInsensitive')
          )
      )
      AND NOT EXISTS (
        SELECT 1 FROM json_each(?4) AS token
        WHERE NOT EXISTS (
          SELECT 1 FROM json_each(token.value) AS spelling
          WHERE instr({folded}, spelling.value) > 0
        )
      )
    ORDER BY \"messageRowid\" DESC
    LIMIT ?5
  ",
        query::holds_accented_latin()
    )
}

/// The newest hits, as upstream's first read transaction reads them. It takes any
/// connection, so own mode can run it on its own.
fn hits(
    connection: &Connection,
    input: &Input,
    excluded: &str,
) -> rusqlite::Result<Result<Vec<Row>, Refusal>> {
    let has_index = connection
        .prepare_cached(
            "SELECT 1 FROM sqlite_master WHERE name = 'orchestration_v2_message_search'",
        )?
        .exists([])?;
    let Some(Search {
        fts,
        substrings,
        short_spellings,
        hit_limit,
    }) = query::build_message_search(&input.query, has_index)
    else {
        return Ok(Ok(Vec::new()));
    };
    let project_ids = input.project_ids.as_ref().map(|ids| {
        #[expect(
            clippy::expect_used,
            reason = "Project IDs are a vector of strings encoded into memory"
        )]
        serde_json::to_string(ids).expect("strings encode")
    });
    static INDEXED: OnceLock<String> = OnceLock::new();
    static SCAN: OnceLock<String> = OnceLock::new();
    let sql = if fts.is_some() {
        INDEXED.get_or_init(|| hits_sql(true))
    } else {
        SCAN.get_or_init(|| hits_sql(false))
    };
    let mut statement = connection.prepare_cached(sql)?;
    let mut rows = match &fts {
        Some(fts) => statement.query(rusqlite::params![
            project_ids,
            excluded,
            substrings,
            short_spellings,
            hit_limit,
            fts,
            query::MESSAGE_CANDIDATE_LIMIT - 1,
        ])?,
        None => statement.query(rusqlite::params![
            project_ids,
            excluded,
            substrings,
            short_spellings,
            hit_limit,
            MESSAGE_SCAN_LIMIT,
        ])?,
    };
    let mut hits = Vec::new();
    while let Some(row) = rows.next()? {
        let read = || -> Result<Row, Unsure> {
            if !matches!(cell(row, 0)?, ValueRef::Integer(_)) {
                return Err(Unsure);
            }
            let source = source(column_text(cell(row, 4)?)?)?;
            Ok(Row {
                message_id: id(column_text(cell(row, 1)?)?)?,
                thread_id: id(column_text(cell(row, 2)?)?)?,
                project_id: id(column_text(cell(row, 3)?)?)?,
                source,
                text: column_text(cell(row, 5)?)?.ok_or(Unsure)?,
                created_at: column_text(cell(row, 6)?)?,
            })
        };
        match read() {
            Ok(row) => hits.push(row),
            Err(Unsure) => return Ok(Err(Refusal::Row)),
        }
    }
    Ok(Ok(hits))
}

/// The value at `index` of `row`, or `Unsure` for one SQLite could not give.
fn cell<'a>(row: &'a rusqlite::Row<'_>, index: usize) -> Result<ValueRef<'a>, Unsure> {
    row.get_ref(index).map_err(|_| Unsure)
}

/// Each thread's open stats and last user message, as upstream's second read
/// transaction reads them.
fn subjects(
    connection: &Connection,
    thread_ids: &[&str],
) -> rusqlite::Result<Result<HashMap<String, Subject>, Refusal>> {
    #[expect(
        clippy::expect_used,
        reason = "Only a slice of string references is encoded into memory"
    )]
    let ids = serde_json::to_string(thread_ids).expect("strings encode");
    let mut statement = connection.prepare_cached(
        "
      SELECT
        threads.thread_id AS \"threadId\",
        json_extract(threads.payload_json, '$.opens') AS opens,
        (
  SELECT messages.updated_at
  FROM orchestration_v2_projection_messages AS messages
  WHERE messages.thread_id = threads.thread_id
    AND messages.role = 'user'
    AND COALESCE(json_extract(messages.payload_json, '$.createdBy'), 'user') = 'user'
  ORDER BY messages.updated_at DESC, messages.message_id DESC
  LIMIT 1
) AS \"latestUserMessageAt\"
      FROM orchestration_v2_projection_threads AS threads
      WHERE threads.thread_id IN (SELECT value FROM json_each(?1))
    ",
    )?;
    let mut rows = statement.query([ids])?;
    let mut subjects = HashMap::new();
    while let Some(row) = rows.next()? {
        let read = || -> Result<(String, Subject), Unsure> {
            let thread_id = id(column_text(cell(row, 0)?)?)?;
            let subject = Subject::read(column_text(cell(row, 1)?)?, column_text(cell(row, 2)?)?)?;
            Ok((thread_id, subject))
        };
        match read() {
            Ok((thread_id, subject)) => {
                subjects.insert(thread_id, subject);
            }
            Err(Unsure) => return Ok(Err(Refusal::Row)),
        }
    }
    Ok(Ok(subjects))
}
