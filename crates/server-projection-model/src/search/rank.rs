//! `rankMessageMatches` (`packages/shared/src/paletteSearch.ts`) and the steps of
//! `ThreadSearch.search` around it: which hits a search refuses, one message per thread, the
//! user's picks and use, the order of the threads, and the match each one sends.
//! `tern-server-projection`'s `search` reads the hits and the threads' subjects and hands them in.

use std::cmp::Ordering;
use std::collections::HashMap;

use serde_json::{Map, Value};
use tern_server_wire::schema::js_trim;

use super::matcher::{Matcher, Unsure};
use super::{query, snippet, text};
use crate::shell::schemas::opens;

const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
pub const SEARCH_RECENCY_HALF_LIFE_MS: f64 = 14.0 * DAY_MS;
pub const PICK_WINDOW_MS: f64 = 21.0 * DAY_MS;
pub const PICK_PREFIX_MIN_LENGTH: usize = 3;
pub const USE_BOOST_LIMIT: f64 = 2.5;
pub const MESSAGE_PREFIX: f64 = 0.8;

/// A hit, as `SearchRow` decodes it.
#[derive(Debug, Clone)]
pub struct Row {
    pub message_id: String,
    pub thread_id: String,
    pub project_id: String,
    pub source: String,
    pub text: String,
    pub created_at: Option<String>,
}

/// An id column's text, trimmed, or `Unsure` for a null or blank one upstream's decode would
/// refuse.
pub fn id(text: Option<String>) -> Result<String, Unsure> {
    let text = text.ok_or(Unsure)?;
    let trimmed = js_trim(&text);
    if trimmed.is_empty() {
        return Err(Unsure);
    }
    Ok(trimmed.to_owned())
}

/// A hit's role, or `Unsure` for one that is neither a user's nor an assistant's.
pub fn source(text: Option<String>) -> Result<String, Unsure> {
    let source = text.ok_or(Unsure)?;
    if source != "user" && source != "assistant" {
        return Err(Unsure);
    }
    Ok(source)
}

/// `toISOString`'s form, the only one whose `Date.parse` and `localeCompare`
/// Rust reproduces.
pub fn iso_millis(text: &str) -> Result<f64, Unsure> {
    let time: jiff::Timestamp = text.parse().map_err(|_| Unsure)?;
    if time.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string() != text {
        return Err(Unsure);
    }
    Ok(time.as_millisecond() as f64)
}

/// A number as `JSON.stringify` writes it.
pub fn js_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// A thread's best message.
#[derive(Debug, Clone)]
pub struct Hit {
    /// Its `messageCreatedAt` is `toISOString`'s form, or null.
    pub row: Row,
    /// The message as it reads, in UTF-16 units.
    pub text: Vec<u16>,
    pub quality: f64,
    pub offset: usize,
    pub hits: u64,
}

impl Hit {
    /// The match it sends, with its snippet, or `Unsure` for a snippet Rust cannot cut as
    /// upstream does.
    pub fn entry(self) -> Result<Value, Unsure> {
        let snippet = snippet::snippet(&self.text, self.offset).ok_or(Unsure)?;
        let row = self.row;
        let mut entry = Map::new();
        entry.insert("threadId".to_owned(), Value::String(row.thread_id));
        entry.insert("projectId".to_owned(), Value::String(row.project_id));
        entry.insert("source".to_owned(), Value::String(row.source));
        entry.insert("snippet".to_owned(), Value::String(snippet));
        entry.insert(
            "messageCreatedAt".to_owned(),
            row.created_at.map_or(Value::Null, Value::String),
        );
        entry.insert("quality".to_owned(), js_number(self.quality));
        entry.insert("hits".to_owned(), Value::from(self.hits));
        entry.insert("messageId".to_owned(), Value::String(row.message_id));
        Ok(Value::Object(entry))
    }
}

/// `(right ?? "").localeCompare(left ?? "")` for `toISOString` times, which
/// sort as their text does.
pub fn newer(left: &Option<String>, right: &Option<String>) -> Ordering {
    let text = |time: &Option<String>| time.clone().unwrap_or_default();
    text(right).cmp(&text(left))
}

/// The sign of a JavaScript comparator term, `None` for 0 or NaN, which `||`
/// passes over.
pub fn sign(term: f64) -> Option<Ordering> {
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
pub fn best_per_thread(rows: Vec<Row>, matcher: &Matcher) -> Result<Vec<Hit>, Unsure> {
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
#[derive(Debug, Clone)]
pub struct Subject {
    /// The user's last message, in epoch milliseconds.
    pub activity_at: Option<f64>,
    pub opens: Option<Opens>,
}

#[derive(Debug, Clone)]
pub struct Opens {
    pub opened_at: f64,
    pub score: f64,
    pub picks: Vec<(Vec<u16>, f64)>,
}

impl Subject {
    /// A thread's subject from its `opens` JSON and its last user message's time, or `Unsure`
    /// for a time that is not `toISOString`'s form. Opens this build cannot read count as none.
    pub fn read(
        opens_json: Option<String>,
        latest_user_message_at: Option<String>,
    ) -> Result<Self, Unsure> {
        let opens = opens_json
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .map(|value| opens(&value))
            .and_then(|value| read_opens(&value));
        let activity_at = latest_user_message_at
            .map(|text| iso_millis(&text))
            .transpose()?;
        Ok(Self { activity_at, opens })
    }
}

pub fn read_opens(value: &Value) -> Option<Opens> {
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

pub fn decay(age: f64) -> f64 {
    2f64.powf(-age.max(0.0) / SEARCH_RECENCY_HALF_LIFE_MS)
}

/// `threadUsageBoost`.
pub fn usage_boost(subject: &Subject, now: f64) -> f64 {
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
pub fn picked_at(subject: &Subject, picked: &[u16], now: f64) -> f64 {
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
pub fn rank(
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
