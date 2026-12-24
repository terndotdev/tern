//! What the agent tools read of a thread besides its shell, apart from the SQL
//! (`ProjectionStore.ts`): the fields and filters `getThreadRecords` takes, whether it looks up
//! its messages' first ordinals and for which, and the page `getTimelinePage` cuts from a
//! thread's visible rows. The page is picked from rows that need not hold their items
//! (`TimelineQuery::select`), so only its own items are read (`TimelinePage::value`).
//!
//! `tern-server-projection` reads the records and rows and hands them in.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::paging::{HistoryItem, HistoryRow};
use crate::projection::{Projected, Record};

/// The record fields `getThreadRecords` reads (`ProjectionRecordField`).
pub const FIELDS: &[&str] = &[
    "runs",
    "attempts",
    "nodes",
    "subagents",
    "providerSessions",
    "providerThreads",
    "providerTurns",
    "runtimeRequests",
    "messages",
    "plans",
    "turnItems",
    "checkpointScopes",
    "checkpoints",
    "contextHandoffs",
    "contextTransfers",
];

/// The filters own mode reads as upstream does. Any other one a caller sets is refused, so a
/// read never answers more than upstream's would.
pub const FILTERS: &[&str] = &[
    "runIds",
    "runStatuses",
    "includeLatestRun",
    "latestRunLimit",
    "attemptIds",
    "nodeIds",
    "subagentIds",
    "subagentRunIds",
    "subagentChildThreadIds",
    "providerThreadIds",
    "providerTurnIds",
    "providerTurnAttemptIds",
    "providerTurnThreadIds",
    "latestProviderTurnUsageOnly",
    "runtimeRequestStatuses",
    "messageIds",
    "messageRoles",
    "messageRunIds",
    "monitorNotificationsOnly",
    "turnItemRequestIds",
    "turnItemTypes",
    "turnItemStatuses",
    "turnItemRunId",
    "turnItemRunIds",
    "turnItemNodeIds",
    "checkpointIds",
    "contextTransferStatuses",
    // Off, these read as unset.
    "omitSettledLeafNodes",
    "omitSettledSubagentRecords",
];

/// A filter's id list, as given.
pub fn list<'a>(filter: &'a Map<String, Value>, key: &str) -> Option<&'a Vec<Value>> {
    filter.get(key).and_then(Value::as_array)
}

/// `matchesNothing`: an empty list filters everything out.
pub fn matches_nothing(filter: &Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter()
        .any(|key| list(filter, key).is_some_and(Vec::is_empty))
}

/// What `getThreadRecords` refuses before it reads: a field or a filter own mode does not read,
/// named for the answer.
pub fn refusal(fields: &[String], filter: &Map<String, Value>) -> Option<&'static str> {
    if let Some(name) = fields.iter().find(|name| !FIELDS.contains(&name.as_str())) {
        tracing::debug!(field = %name, "a record field own mode does not read");
        return Some("this record field");
    }
    for (key, value) in filter {
        let off = value.is_null() || *value == json!(false);
        if !FILTERS.contains(&key.as_str()) && !off {
            tracing::debug!(filter = %key, "a record filter own mode does not read");
            return Some("this record filter");
        }
    }
    if ["omitSettledLeafNodes", "omitSettledSubagentRecords"]
        .iter()
        .any(|key| filter.get(*key) == Some(&json!(true)))
    {
        return Some("this record filter");
    }
    None
}

/// Whether `getThreadRecords` looks up its `messages`' first ordinals, when the items it loaded
/// do not order them all: `None` when it does not, else the ids it looks up, `None` among them
/// for every message of the thread. `has` says which fields were asked for.
pub fn ordinal_lookup(
    messages: &[Record],
    has: impl Fn(&str) -> bool,
    filter: &Map<String, Value>,
) -> Option<Option<Vec<Value>>> {
    let user_only = messages
        .iter()
        .all(|message| message.get("role") == Some(&json!("user")));
    let narrowed = [
        "turnItemRequestIds",
        "turnItemStatuses",
        "turnItemRunId",
        "turnItemRunIds",
        "turnItemNodeIds",
    ]
    .iter()
    .any(|key| filter.get(*key).is_some_and(|value| !value.is_null()));
    let loads_every_item_of = |kind: &str| {
        has("turnItems")
            && !narrowed
            && list(filter, "turnItemTypes")
                .is_none_or(|types| types.iter().any(|value| value == kind))
    };
    if messages.len() <= 1
        || (loads_every_item_of("user_message")
            && (user_only || loads_every_item_of("assistant_message")))
    {
        return None;
    }
    let roles = list(filter, "messageRoles");
    let broad = list(filter, "messageIds").is_none()
        && list(filter, "messageRunIds").is_none()
        && roles.is_none_or(|roles| {
            roles.contains(&json!("user")) && roles.contains(&json!("assistant"))
        });
    Some((!broad).then(|| {
        messages
            .iter()
            .filter_map(|message| message.get("id").cloned())
            .collect()
    }))
}

/// The types the `messages` view shows.
const MESSAGE_VIEW: &[&str] = &["user_message", "assistant_message", "proposed_plan"];

/// The options `tern_thread_read` passes to `getTimelinePage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineQuery<'a> {
    pub limit: usize,
    pub after: i64,
    /// `None` is no `beforePosition`; `Some(None)`, `Infinity`, which JSON cannot carry and
    /// `null` stands for.
    pub before: Option<Option<i64>>,
    pub item_id: Option<&'a str>,
    /// The `activity` view, which shows every row; else the `messages` view.
    pub activity: bool,
}

impl<'a> TimelineQuery<'a> {
    /// The query `options` ask for, or what own mode does not read, named for the answer.
    pub fn read(options: &'a Map<String, Value>) -> Result<Self, &'static str> {
        if options.get("attachmentId").is_some_and(|id| !id.is_null()) {
            return Err("a timeline page by attachment");
        }
        Ok(Self {
            limit: options
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or_default() as usize,
            after: options
                .get("afterPosition")
                .and_then(Value::as_i64)
                .unwrap_or(-1),
            before: options
                .get("beforePosition")
                .map(|position| position.as_i64()),
            item_id: options.get("itemId").and_then(Value::as_str),
            activity: options.get("view").and_then(Value::as_str) == Some("activity"),
        })
    }

    /// The page of `visible`, the thread's visible rows, filtered by view or to one item and
    /// paged by position.
    pub fn select<R: HistoryRow>(&self, visible: &[R]) -> TimelinePage {
        let Self {
            limit,
            after,
            before,
            item_id,
            activity,
        } = *self;
        let in_view: Vec<i64> = visible
            .iter()
            .enumerate()
            .filter(|(_, row)| match item_id {
                Some(item_id) => row.source_item_id() == item_id,
                None => activity || MESSAGE_VIEW.contains(&row.item().kind()),
            })
            .map(|(position, _)| position as i64)
            .collect();
        let below = |position: i64| match before {
            Some(Some(before)) => position < before,
            _ => true,
        };
        let matching: Vec<i64> = in_view
            .iter()
            .copied()
            .filter(|&position| item_id.is_some() || (position > after && below(position)))
            .collect();
        let page = match before {
            None => &matching[..limit.min(matching.len())],
            Some(_) => &matching[matching.len().saturating_sub(limit)..],
        };
        let page_start = page.first().copied().unwrap_or(after + 1);
        TimelinePage {
            positions: page.iter().map(|&position| position as usize).collect(),
            total: visible.len(),
            has_more: match before {
                None => matching.len() > page.len(),
                Some(None) => false,
                Some(Some(before)) => in_view.last().copied().unwrap_or(-1) >= before,
            },
            has_earlier: in_view
                .first()
                .is_some_and(|&position| position < page_start),
        }
    }
}

/// The page a [`TimelineQuery`] selects, before its items are read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelinePage {
    /// Where its rows are among the thread's visible ones, in order.
    pub positions: Vec<usize>,
    /// How many visible rows the thread has.
    pub total: usize,
    pub has_more: bool,
    pub has_earlier: bool,
}

impl TimelinePage {
    /// The page as `getTimelinePage` answers it, with the `rows` at its positions.
    pub fn value(&self, rows: Vec<Projected>) -> Value {
        let items: Vec<Value> = self
            .positions
            .iter()
            .zip(rows)
            .map(|(position, row)| {
                json!({
                    "position": position,
                    "sourceThreadId": row.source_thread_id,
                    "sourceItemId": row.source_item_id,
                    "visibility": row.visibility,
                    "item": Value::Object(Arc::unwrap_or_clone(row.item)),
                })
            })
            .collect();
        json!({
            "items": items,
            "totalItems": self.total,
            "hasMore": self.has_more,
            "hasEarlier": self.has_earlier,
        })
    }
}
