//! How a thread's history splits into pages (`orchestration-v2/threadHistoryPaging.ts`): the
//! recent window a bounded snapshot holds, the older pages a cursor reads, and the cursors.
//!
//! `tern-server-projection` reads the rows and hands them in.

use serde_json::{Map, Value, json};

use crate::projection::{Projected, Record};

/// `THREAD_HISTORY_PAGE_POLICY`.
pub const MAX_USER_TURNS: usize = 10;
pub const MAX_ITEMS: usize = 75;
pub const MAX_TURN_ITEMS: usize = 500;
pub const MAX_ENCODED_BYTES: i64 = 1_048_576;
/// `OLDER_THREAD_USER_TURN_LIMIT`.
const OLDER_USER_TURN_LIMIT: usize = 20;
/// `THREAD_HISTORY_INLINE_WORK_ITEM_LIMIT`.
pub const INLINE_WORK_ITEM_LIMIT: usize = 150;
/// `THREAD_HISTORY_MAX_RAW_TURNS`.
pub const MAX_RAW_TURNS: usize = 150;
/// `THREAD_HISTORY_SNAPSHOT_ROW_LIMIT`.
pub const SNAPSHOT_ROW_LIMIT: usize = MAX_ITEMS + 2;
/// `THREAD_HISTORY_TURN_SNAPSHOT_ROW_LIMIT`.
pub const TURN_SNAPSHOT_ROW_LIMIT: usize = MAX_TURN_ITEMS + 2;
const CURSOR_MAX_LENGTH: usize = 4_096;

/// `ThreadHistoryPagePolicy`.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub max_user_turns: Option<usize>,
    pub max_items: usize,
    pub max_turn_items: Option<usize>,
    pub max_encoded_bytes: i64,
}

pub const PAGE_POLICY: Policy = Policy {
    max_user_turns: Some(MAX_USER_TURNS),
    max_items: MAX_ITEMS,
    max_turn_items: Some(MAX_TURN_ITEMS),
    max_encoded_bytes: MAX_ENCODED_BYTES,
};

/// What the selection reads of a row's item.
pub trait HistoryItem {
    fn kind(&self) -> &str;
    fn run_id(&self) -> Option<&str>;
    fn input_intent(&self) -> Option<&str>;
    fn created_by(&self) -> Option<&str>;
}

impl HistoryItem for Map<String, Value> {
    fn kind(&self) -> &str {
        self.get("type").and_then(Value::as_str).unwrap_or_default()
    }

    fn run_id(&self) -> Option<&str> {
        self.get("runId").and_then(Value::as_str)
    }

    fn input_intent(&self) -> Option<&str> {
        self.get("inputIntent").and_then(Value::as_str)
    }

    fn created_by(&self) -> Option<&str> {
        self.get("createdBy").and_then(Value::as_str)
    }
}

/// A row of a timeline: where it sits and which thread's item it shows.
pub trait HistoryRow {
    type Item: HistoryItem;
    fn position(&self) -> usize;
    fn source_thread_id(&self) -> &str;
    fn source_item_id(&self) -> &str;
    fn item(&self) -> &Self::Item;
}

impl HistoryRow for Projected {
    type Item = Record;

    fn position(&self) -> usize {
        self.position
    }

    fn source_thread_id(&self) -> &str {
        &self.source_thread_id
    }

    fn source_item_id(&self) -> &str {
        &self.source_item_id
    }

    fn item(&self) -> &Record {
        &self.item
    }
}

/// `isThreadHistoryTurnStart`.
fn is_turn_start(item: &impl HistoryItem) -> bool {
    item.kind() == "user_message"
        && matches!(item.input_intent(), Some("turn_start" | "queued_turn"))
}

/// `isThreadHistoryUserTurn`.
pub fn is_user_turn(item: &impl HistoryItem) -> bool {
    is_turn_start(item) && item.created_by() == Some("user")
}

/// `threadHistoryTurnStarts`: a notification starts a turn when it is its run's first input.
fn turn_starts<R: HistoryRow>(rows: &[R]) -> Vec<bool> {
    let mut started = std::collections::HashSet::new();
    rows.iter()
        .map(|row| {
            let item = row.item();
            let kind = item.kind();
            if kind != "user_message" && kind != "notification" {
                return false;
            }
            let first_input = item.run_id().is_some_and(|run| started.insert(run));
            if kind == "notification" {
                first_input
            } else {
                is_turn_start(item)
            }
        })
        .collect()
}

/// A selected page: the rows' indices, oldest first, and where the page before it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub rows: Vec<usize>,
    pub next_cursor: Option<String>,
    pub has_more_history: bool,
}

/// `selectOlderTimelinePage`, without `prefix`. Always admits a row, so an oversized one
/// cannot stop paging.
pub fn select_older_page<R: HistoryRow>(
    rows: &[R],
    exclusive_end: usize,
    snapshot_sequence: i64,
    policy: &Policy,
    row_bytes: impl Fn(&R) -> i64,
) -> Page {
    let end = exclusive_end.min(rows.len());
    if end == 0 {
        return Page {
            rows: Vec::new(),
            next_cursor: None,
            has_more_history: false,
        };
    }
    let candidates = &rows[..end];
    let starts = turn_starts(candidates);
    let turn_limit = if candidates.iter().any(|row| is_user_turn(row.item())) {
        policy.max_user_turns
    } else {
        None
    };
    let max_items = match turn_limit {
        None => policy.max_items,
        Some(_) => policy.max_turn_items.unwrap_or(policy.max_items),
    };
    let mut selected = Vec::new();
    let mut encoded = 0_i64;
    let mut user_turns = 0;
    let mut raw_turns = 0;
    for index in (0..end).rev() {
        let row = &rows[index];
        if !selected.is_empty()
            && (selected.len() >= max_items
                || turn_limit
                    .is_some_and(|limit| user_turns >= limit || raw_turns >= MAX_RAW_TURNS))
        {
            break;
        }
        let bytes = row_bytes(row);
        if !selected.is_empty() && encoded + bytes > policy.max_encoded_bytes {
            break;
        }
        selected.push(index);
        encoded += bytes;
        if is_user_turn(row.item()) {
            user_turns += 1;
        }
        if starts[index] {
            raw_turns += 1;
        }
    }
    // Inside a turn longer than the window, no selected row starts a user turn; later pages
    // use `maxItems` then, so this one does too.
    if user_turns == 0 {
        selected.truncate(policy.max_items);
    }
    selected.reverse();
    let oldest = selected.first().map(|index| &rows[*index]);
    let oldest_index = oldest.and_then(|oldest| {
        rows.iter().position(|row| {
            row.source_thread_id() == oldest.source_thread_id()
                && row.source_item_id() == oldest.source_item_id()
        })
    });
    let has_more_history = oldest_index.is_some_and(|index| index > 0);
    let next_cursor = oldest.filter(|_| has_more_history).map(|oldest| {
        encode_cursor(&Cursor {
            sequence: snapshot_sequence,
            source_thread_id: oldest.source_thread_id().to_owned(),
            source_item_id: oldest.source_item_id().to_owned(),
            position: oldest.position() as i64,
            inclusive: false,
        })
    });
    Page {
        rows: selected,
        next_cursor,
        has_more_history,
    }
}

/// A history cursor (`ThreadHistoryCursorPayload`).
#[derive(Debug, Clone, PartialEq)]
pub struct Cursor {
    pub sequence: i64,
    pub source_thread_id: String,
    pub source_item_id: String,
    pub position: i64,
    pub inclusive: bool,
}

/// `encodeThreadHistoryCursor`: its JSON in base64url.
pub fn encode_cursor(cursor: &Cursor) -> String {
    let mut payload = json!({
        "v": 1,
        "seq": cursor.sequence,
        "st": cursor.source_thread_id,
        "si": cursor.source_item_id,
        "p": cursor.position,
    });
    if cursor.inclusive {
        payload["inclusive"] = Value::Bool(true);
    }
    base64url(payload.to_string().as_bytes())
}

/// `InvalidThreadHistoryCursorError`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidCursor;

/// `decodeThreadHistoryCursor`.
pub fn decode_cursor(text: &str) -> Result<Cursor, InvalidCursor> {
    let length = tern_server_wire::schema::utf16_len(text);
    if length == 0 || length > CURSOR_MAX_LENGTH {
        return Err(InvalidCursor);
    }
    let bytes = from_base64url(text);
    let json = String::from_utf8_lossy(&bytes);
    let parsed: Value = serde_json::from_str(&json).map_err(|_| InvalidCursor)?;
    let object = parsed.as_object().ok_or(InvalidCursor)?;
    let integer = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_f64)
            .filter(|value| value.fract() == 0.0 && *value >= 0.0)
            .map(|value| value as i64)
    };
    let text = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    if object.get("v").and_then(Value::as_f64) != Some(1.0) {
        return Err(InvalidCursor);
    }
    let inclusive = match object.get("inclusive") {
        None => false,
        Some(Value::Bool(inclusive)) => *inclusive,
        Some(_) => return Err(InvalidCursor),
    };
    Ok(Cursor {
        sequence: integer("seq").ok_or(InvalidCursor)?,
        source_thread_id: text("st").ok_or(InvalidCursor)?,
        source_item_id: text("si").ok_or(InvalidCursor)?,
        position: integer("p").ok_or(InvalidCursor)?,
        inclusive,
    })
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// `Buffer.toString("base64url")`: no padding.
pub(crate) fn base64url(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value = chunk
            .iter()
            .enumerate()
            .fold(0_u32, |value, (index, byte)| {
                value | (u32::from(*byte) << (16 - 8 * index))
            });
        for index in 0..=chunk.len() {
            out.push(char::from(
                ALPHABET[((value >> (18 - 6 * index)) & 63) as usize],
            ));
        }
    }
    out
}

/// `Buffer.from(text, "base64url")`, which takes both alphabets, stops at padding and skips
/// other characters.
pub(crate) fn from_base64url(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut value, mut bits) = (0_u32, 0);
    for byte in text.bytes() {
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => continue,
        };
        value = (value << 6) | u32::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((value >> bits) as u8);
            value &= (1 << bits) - 1;
        }
    }
    out
}

/// What `findCursorEndIndex` reads of a row beyond its identity.
pub trait CursorRow: HistoryRow {
    /// `row.item.ordinal ?? row.position`.
    fn ordinal_or_position(&self) -> i64;
}

/// `findCursorEndIndex`: the end of the page before the cursor.
pub fn find_cursor_end<R: CursorRow>(rows: &[R], cursor: &Cursor) -> usize {
    if let Some(index) = rows.iter().position(|row| {
        row.source_thread_id() == cursor.source_thread_id
            && row.source_item_id() == cursor.source_item_id
    }) {
        return index + usize::from(cursor.inclusive);
    }
    rows.iter()
        .position(|row| {
            if cursor.inclusive {
                row.source_thread_id() == cursor.source_thread_id
                    && row.ordinal_or_position() > cursor.position
            } else {
                row.position() as i64 >= cursor.position
            }
        })
        .unwrap_or(rows.len())
}

/// `olderHistoryPagePolicy` without a target entry: twice the user turns.
pub const OLDER_PAGE_POLICY: Policy = Policy {
    max_user_turns: Some(OLDER_USER_TURN_LIMIT),
    ..PAGE_POLICY
};

/// `missingInterruptRequests`: the stop requests whose results the page holds without them.
pub fn missing_interrupt_requests<'a, R: HistoryRow>(
    rows: &'a [R],
    page: impl Iterator<Item = &'a Map<String, Value>> + Clone,
) -> Vec<usize> {
    let mut runs: std::collections::HashSet<&str> = page
        .clone()
        .filter(|item| item.kind() == "run_interrupt_result")
        .filter_map(|item| item.run_id())
        .collect();
    for item in page {
        if item.kind() == "run_interrupt_request"
            && let Some(run) = item.run_id()
        {
            runs.remove(run);
        }
    }
    if runs.is_empty() {
        return Vec::new();
    }
    rows.iter()
        .enumerate()
        .filter(|(_, row)| {
            row.item().kind() == "run_interrupt_request"
                && row.item().run_id().is_some_and(|run| runs.contains(run))
        })
        .map(|(index, _)| index)
        .collect()
}
