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

pub use tern_server_projection_model::search::{matcher, query, snippet, text};

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::OnceLock;

use rusqlite::Connection;
use rusqlite::types::ValueRef;
use serde_json::{Map, Value};

use self::matcher::{Matcher, Unsure};
use self::query::Search;
use crate::shell::schemas::opens;
use tern_server_files::wire::Fields;
use tern_server_store::{ReadError, Source};
use tern_server_wire::schema::{js_trim, utf16_len};

/// `THREAD_SEARCH_QUERY_MAX_LENGTH`.
const QUERY_MAX_LENGTH: usize = 200;
const DEFAULT_LIMIT: usize = 50;
/// Without the index, how many of the newest messages a search scans.
const MESSAGE_SCAN_LIMIT: i64 = 20_000;
const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
const SEARCH_RECENCY_HALF_LIFE_MS: f64 = 14.0 * DAY_MS;
const PICK_WINDOW_MS: f64 = 21.0 * DAY_MS;
const PICK_PREFIX_MIN_LENGTH: usize = 3;
const USE_BOOST_LIMIT: f64 = 2.5;
const MESSAGE_PREFIX: f64 = 0.8;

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
        .map(|hit| {
            let snippet = snippet::snippet(&hit.text, hit.offset).ok_or(Refusal::Row)?;
            let row = hit.row;
            let mut entry = Map::new();
            entry.insert("threadId".to_owned(), Value::String(row.thread_id));
            entry.insert("projectId".to_owned(), Value::String(row.project_id));
            entry.insert("source".to_owned(), Value::String(row.source));
            entry.insert("snippet".to_owned(), Value::String(snippet));
            entry.insert(
                "messageCreatedAt".to_owned(),
                row.created_at.map_or(Value::Null, Value::String),
            );
            entry.insert("quality".to_owned(), js_number(hit.quality));
            entry.insert("hits".to_owned(), Value::from(hit.hits));
            entry.insert("messageId".to_owned(), Value::String(row.message_id));
            Ok(Value::Object(entry))
        })
        .collect()
}

/// A number as `JSON.stringify` writes it.
fn js_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// A hit, as `SearchRow` decodes it.
#[derive(Debug)]
struct Row {
    message_id: String,
    thread_id: String,
    project_id: String,
    source: String,
    text: String,
    created_at: Option<String>,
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

fn id(value: ValueRef<'_>) -> Result<String, Unsure> {
    let text = column_text(value)?.ok_or(Unsure)?;
    let trimmed = js_trim(&text);
    if trimmed.is_empty() {
        return Err(Unsure);
    }
    Ok(trimmed.to_owned())
}

/// `toISOString`'s form, the only one whose `Date.parse` and `localeCompare`
/// Rust reproduces.
fn iso_millis(text: &str) -> Result<f64, Unsure> {
    let time: jiff::Timestamp = text.parse().map_err(|_| Unsure)?;
    if time.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string() != text {
        return Err(Unsure);
    }
    Ok(time.as_millisecond() as f64)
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
            let source = column_text(cell(row, 4)?)?.ok_or(Unsure)?;
            if source != "user" && source != "assistant" {
                return Err(Unsure);
            }
            Ok(Row {
                message_id: id(cell(row, 1)?)?,
                thread_id: id(cell(row, 2)?)?,
                project_id: id(cell(row, 3)?)?,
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

/// A thread's best message.
struct Hit {
    /// Its `messageCreatedAt` is `toISOString`'s form, or null.
    row: Row,
    /// The message as it reads, in UTF-16 units.
    text: Vec<u16>,
    quality: f64,
    offset: usize,
    hits: u64,
}

/// `(right ?? "").localeCompare(left ?? "")` for `toISOString` times, which
/// sort as their text does.
fn newer(left: &Option<String>, right: &Option<String>) -> Ordering {
    let text = |time: &Option<String>| time.clone().unwrap_or_default();
    text(right).cmp(&text(left))
}

/// The sign of a JavaScript comparator term, `None` for 0 or NaN, which `||`
/// passes over.
fn sign(term: f64) -> Option<Ordering> {
    if term < 0.0 {
        Some(Ordering::Less)
    } else if term > 0.0 {
        Some(Ordering::Greater)
    } else {
        None
    }
}

/// One message per thread: the best word match, then what the user wrote,
/// then the newest. Threads keep the order their first hit came in.
fn best_per_thread(rows: Vec<Row>, matcher: &Matcher) -> Result<Vec<Hit>, Refusal> {
    let mut best: Vec<Hit> = Vec::new();
    let mut slots: HashMap<String, usize> = HashMap::new();
    let compare = |left: &Hit, right: &Hit| {
        sign(right.quality - left.quality)
            .or_else(|| {
                let other = |hit: &Hit| i32::from(hit.row.source != "user");
                match other(left) - other(right) {
                    0 => None,
                    term => Some(term.cmp(&0)),
                }
            })
            .unwrap_or_else(|| newer(&left.row.created_at, &right.row.created_at))
    };
    for row in rows {
        let readable = snippet::readable(&row.text);
        let text = text::units(&readable);
        let Some(found) = matcher.grade(&readable, &text)? else {
            continue;
        };
        if let Some(created) = &row.created_at {
            iso_millis(created)?;
        }
        let hit = Hit {
            row,
            text,
            quality: found.quality,
            offset: found.offset,
            hits: 1,
        };
        match slots.get(&hit.row.thread_id) {
            None => {
                slots.insert(hit.row.thread_id.clone(), best.len());
                best.push(hit);
            }
            Some(&slot) => {
                let current = &best[slot];
                let hits = if hit.quality > current.quality {
                    1
                } else if hit.quality == current.quality {
                    current.hits + 1
                } else {
                    current.hits
                };
                if compare(&hit, current) == Ordering::Less {
                    best[slot] = Hit { hits, ..hit };
                } else {
                    best[slot].hits = hits;
                }
            }
        }
    }
    Ok(best)
}

/// What ranking reads of a thread (`ThreadSearchSubject`).
struct Subject {
    /// The user's last message, in epoch milliseconds.
    activity_at: Option<f64>,
    opens: Option<Opens>,
}

struct Opens {
    opened_at: f64,
    score: f64,
    picks: Vec<(Vec<u16>, f64)>,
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
            let thread_id = id(cell(row, 0)?)?;
            let opens = column_text(cell(row, 1)?)?
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .map(|value| opens(&value))
                .and_then(|value| read_opens(&value));
            let activity_at = column_text(cell(row, 2)?)?
                .map(|text| iso_millis(&text))
                .transpose()?;
            Ok((thread_id, Subject { activity_at, opens }))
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

fn read_opens(value: &Value) -> Option<Opens> {
    let object = value.as_object()?;
    Some(Opens {
        opened_at: object.get("openedAt")?.as_f64()?,
        score: object.get("score")?.as_f64()?,
        picks: object
            .get("picks")?
            .as_array()?
            .iter()
            .map(|pick| {
                Some((
                    text::units(pick.get("query")?.as_str()?),
                    pick.get("at")?.as_f64()?,
                ))
            })
            .collect::<Option<_>>()?,
    })
}

fn decay(age: f64) -> f64 {
    2f64.powf(-age.max(0.0) / SEARCH_RECENCY_HALF_LIFE_MS)
}

/// `threadUsageBoost`.
fn usage_boost(subject: &Subject, now: f64) -> f64 {
    let recency = subject
        .activity_at
        .map_or(0.0, |activity_at| decay(now - activity_at));
    let opens = subject
        .opens
        .as_ref()
        .map_or(0.0, |opens| opens.score * decay(now - opens.opened_at));
    USE_BOOST_LIMIT.min(1.0 + recency + 0.5 * (1.0 + opens).log2())
}

/// `activePick`: when the thread was last picked for this query, while that
/// pick lasts.
fn picked_at(subject: &Subject, picked: &[u16], now: f64) -> f64 {
    let prefix = picked.len() >= PICK_PREFIX_MIN_LENGTH;
    let mut exact: Option<f64> = None;
    let mut latest: Option<f64> = None;
    for (query, at) in subject.opens.iter().flat_map(|opens| &opens.picks) {
        if now - at > PICK_WINDOW_MS {
            continue;
        }
        let same = query.as_slice() == picked;
        if same && exact.is_none_or(|exact| *at > exact) {
            exact = Some(*at);
        }
        if (same || (prefix && query.starts_with(picked)))
            && latest.is_none_or(|latest| *at > latest)
        {
            latest = Some(*at);
        }
    }
    exact.or(latest).unwrap_or(0.0)
}

/// `rankMessageMatches` with picks: word matches first; among them a pick,
/// then the closer match, then hits and use, then the newer message.
fn rank(
    best: Vec<Hit>,
    subjects: &HashMap<String, Subject>,
    query: &str,
    now: f64,
    use_picks: bool,
) -> Vec<Hit> {
    let picked = query::picked_query(&query::fold_search_query(query));
    let mut ranked: Vec<(Hit, f64, f64)> = best
        .into_iter()
        .filter_map(|hit| {
            let subject = subjects.get(&hit.row.thread_id)?;
            let weight = 1.0 + (1.0 + hit.hits as f64).log2();
            let score = weight * usage_boost(subject, now);
            let picked_at = if use_picks {
                picked_at(subject, &picked, now)
            } else {
                0.0
            };
            Some((hit, picked_at, score))
        })
        .collect();
    ranked.sort_by(
        |(left, left_pick, left_score), (right, right_pick, right_score)| {
            let word = |hit: &Hit| i32::from(hit.quality >= MESSAGE_PREFIX);
            match word(right) - word(left) {
                0 => None,
                term => Some(term.cmp(&0)),
            }
            .or_else(|| sign(right_pick - left_pick))
            .or_else(|| sign(right.quality - left.quality))
            .or_else(|| sign(right_score - left_score))
            .unwrap_or_else(|| newer(&left.row.created_at, &right.row.created_at))
        },
    );
    ranked.into_iter().map(|(hit, _, _)| hit).collect()
}
