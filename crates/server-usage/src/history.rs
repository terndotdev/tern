//! Before the first settings event, a Codex rollout can omit the tier. Own mode's first
//! running selection for the native turn can fill it in (`CodexUsageHistory.ts`).
use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use tern_server_provider::model_options::{ModelSelection, OptionValue};

use crate::cache::{Cached, Key};
use crate::record::{Record, Speed};
use crate::transcript::Parsed;

/// A replacement can reuse a turn id but contain different requests.
#[derive(PartialEq, Eq, Hash)]
struct Request<'a> {
    turn: &'a str,
    session: &'a str,
    model: &'a str,
    timestamp_ms: i64,
    dedupe_key: Option<&'a str>,
    totals: [u64; 5],
}

fn request(record: &Record) -> Option<Request<'_>> {
    let totals = record.totals;
    Some(Request {
        turn: &record.history.as_ref()?.id,
        session: &record.session_id,
        model: &record.model,
        timestamp_ms: record.timestamp_ms,
        dedupe_key: record.dedupe_key.as_deref(),
        totals: [
            totals.uncached_input_tokens,
            totals.cached_input_tokens,
            totals.cache_creation_tokens,
            totals.output_tokens,
            totals.reasoning_tokens,
        ],
    })
}

/// A re-read (including an archive replacement or completing an unfinished line) can
/// happen after history has gone away. Reuse only evidence for the same native turn,
/// session and model. Never feed an inferred speed back into the rollout parser.
pub fn restore(previous: &Cached, parsed: &mut Parsed) {
    let mut saved = HashMap::new();
    let records = if parsed.resumed {
        &[][..]
    } else {
        previous.records.as_slice()
    };
    for record in records.iter().chain(&previous.tail_records) {
        if record.history.as_ref().is_some_and(|turn| turn.resolved)
            && let Some(key) = request(record)
        {
            saved.insert(key, record.speed);
        }
    }
    if saved.is_empty() {
        return;
    }
    for record in parsed.records.iter_mut().chain(&mut parsed.tail_records) {
        if let Some(speed) = request(record).and_then(|key| saved.get(&key)).copied()
            && let Some(turn) = &mut record.history
        {
            record.speed = speed;
            turn.resolved = true;
        }
    }
}

/// One read-only query per scan. Missing or ambiguous evidence leaves the request at
/// standard speed and eligible for retry even if the transcript never changes.
pub fn resolve<'a>(
    state_dir: &Path,
    files: impl Iterator<Item = (&'a Key, &'a mut Cached)>,
    mut in_window: impl FnMut(i64) -> bool,
    changed: &mut HashSet<Key>,
) {
    let mut pending = Vec::new();
    for (key, file) in files {
        for record in file.records.iter_mut().chain(&mut file.tail_records) {
            if record.history.as_ref().is_some_and(|turn| !turn.resolved)
                && in_window(record.timestamp_ms)
            {
                pending.push((key, record));
            }
        }
    }
    if pending.is_empty() {
        return;
    }
    let ids = pending
        .iter()
        .filter_map(|(_, record)| record.history.as_ref().map(|turn| turn.id.as_str()))
        .collect();
    let Ok(matches) = lookup(state_dir, &ids) else {
        return;
    };
    for (key, record) in pending {
        if let Some(turn) = &mut record.history
            && let Some(Some(found)) = matches.get(&turn.id)
            && found.session == record.session_id
            && found.model == record.model
        {
            record.speed = found.speed;
            turn.resolved = true;
            if !changed.contains(key) {
                changed.insert(key.clone());
            }
        }
    }
}

struct Selection {
    session: String,
    model: String,
    speed: Speed,
}

fn lookup(
    state_dir: &Path,
    ids: &HashSet<&str>,
) -> rusqlite::Result<HashMap<String, Option<Selection>>> {
    let db = Connection::open_with_flags(
        state_dir.join("statev2.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    // Steering can change the model selection. Limit before decoding it, so a missing
    // first selection cannot fall through to a later one.
    let mut query = db.prepare(
        "
        SELECT json_extract(turn.payload_json, '$.nativeTurnRef.nativeId'),
            json_extract(attempt.payload_json, '$.nativeThreadId'),
            (SELECT json_extract(event.payload_json, '$.modelSelection')
             FROM orchestration_events AS event
             WHERE event.aggregate_kind = 'thread' AND event.application_event_version = 2
               AND event.stream_id = attempt.thread_id AND event.event_type = 'run.updated'
               AND json_extract(event.payload_json, '$.id') = attempt.run_id
               AND json_extract(event.payload_json, '$.activeAttemptId') = attempt.attempt_id
               AND json_extract(event.payload_json, '$.status') = 'running'
             ORDER BY event.sequence LIMIT 1)
        FROM orchestration_v2_projection_provider_turns AS turn
        LEFT JOIN orchestration_v2_projection_run_attempts AS attempt
          ON attempt.attempt_id = turn.run_attempt_id AND attempt.thread_id = turn.thread_id
         AND attempt.provider_thread_id = turn.provider_thread_id
        WHERE json_extract(turn.payload_json, '$.nativeTurnRef.driver') = 'codex'
          AND json_extract(turn.payload_json, '$.nativeTurnRef.nativeId') IN
              (SELECT value FROM json_each(?1))",
    )?;
    let mut rows = query.query([serde_json::json!(ids).to_string()])?;
    let mut matches = HashMap::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let selection = row
            .get::<_, String>(1)
            .ok()
            .zip(row.get::<_, String>(2).ok())
            .and_then(|(session, raw)| selection(session, serde_json::from_str(&raw).ok()?));
        // A second native turn makes even a single matching destination ambiguous.
        matches
            .entry(id)
            .and_modify(|entry| *entry = None)
            .or_insert(selection);
    }
    Ok(matches)
}

fn selection(session: String, mut value: Value) -> Option<Selection> {
    // The wire decoder also accepts older provider names and options keyed by id.
    if value.get("instanceId").is_none() {
        let provider = value.get("provider")?.clone();
        value["instanceId"] = provider;
    }
    if let Some(Value::Object(options)) = value.get_mut("options") {
        let items = std::mem::take(options)
            .into_iter()
            .filter(|(id, v)| {
                !id.trim().is_empty()
                    && (v.is_boolean() || v.as_str().is_some_and(|s| !s.trim().is_empty()))
            })
            .map(|(id, value)| serde_json::json!({ "id":id.trim(), "value":value }))
            .collect();
        value["options"] = Value::Array(items);
    }
    let mut selection: ModelSelection = serde_json::from_value(value).ok()?;
    if selection.instance_id.trim().is_empty() || selection.model.trim().is_empty() {
        return None;
    }
    for option in selection.options.iter_mut().flatten() {
        option.id = option.id.trim().to_owned();
        if option.id.is_empty()
            || matches!(&option.value, OptionValue::Text(s) if s.trim().is_empty())
            || (option.id == "serviceTier" && !matches!(option.value, OptionValue::Text(_)))
        {
            return None;
        }
    }
    let speed = match selection.text_option("serviceTier").map(str::trim) {
        Some("priority" | "fast") => Speed::Fast,
        Some("ultrafast") => Speed::Ultrafast,
        None if selection.flag_option("fastMode") == Some(true) => Speed::Fast,
        None | Some("default" | "standard") => Speed::Standard,
        _ => return None,
    };
    Some(Selection {
        session,
        model: selection.model.trim().to_owned(),
        speed,
    })
}
