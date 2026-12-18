//! A thread's projection as `ProjectionStore.ts` builds it from the rows it read: which turn
//! items the thread shows (`activeLocalTurnItems`), the history a fork inherits from its source
//! (`inheritedRunFork`, `visibleTurnItemsThroughRun`, `createInheritedTurnItemVisibility`) with
//! the marker between them (`makeForkMarkerTurnItem`, `buildVisibleTurnItems`), the order of its
//! messages (`sortMessagesByTurnItemOrder`), the pending request cards a window keeps, and the
//! window a bounded snapshot reads for a fork and its source (`ProjectionWindow`).
//!
//! `tern-server-projection` runs the SQL in upstream's order and hands the rows in.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::js;
use crate::paging::{MAX_USER_TURNS, is_user_turn};
use crate::visibility::{self, Visibility};

pub type Record = Map<String, Value>;

/// A row of `visibleTurnItems`.
#[derive(Debug, Clone)]
pub struct Projected {
    pub position: usize,
    pub visibility: &'static str,
    pub source_thread_id: String,
    pub source_item_id: String,
    pub item: Arc<Record>,
}

/// `OrchestrationV2ThreadProjection`, `updatedAt` being the thread's.
#[derive(Debug, Clone, Default)]
pub struct Projection {
    pub thread: Record,
    pub runs: Vec<Record>,
    pub attempts: Vec<Record>,
    pub nodes: Vec<Record>,
    pub subagents: Vec<Record>,
    pub provider_sessions: Vec<Record>,
    pub provider_threads: Vec<Record>,
    pub provider_turns: Vec<Record>,
    pub runtime_requests: Vec<Record>,
    pub messages: Vec<Record>,
    pub plans: Vec<Record>,
    pub turn_items: Vec<Arc<Record>>,
    pub checkpoint_scopes: Vec<Record>,
    pub checkpoints: Vec<Record>,
    pub context_handoffs: Vec<Record>,
    pub context_transfers: Vec<Record>,
    pub visible_turn_items: Vec<Projected>,
}

/// A thread snapshot: the projection and the sequence it was read at.
#[derive(Debug)]
pub struct Snapshot {
    pub sequence: i64,
    pub projection: Projection,
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// A window of a thread's rows (`ProjectionWindow`) without deferred work: the bounded
/// snapshot's, or a fork source's through the run it was forked from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub row_limit: i64,
    pub user_turn_limit: i64,
    /// The newest row the window may show.
    pub anchor: Option<String>,
    /// A fork source's run, through which the window reads the runs the fork inherited.
    pub required_run: Option<String>,
    /// Those runs, as JSON.
    pub fork_runs: String,
    /// The window reads no rows of its own thread.
    pub suppress_local: bool,
}

impl Window {
    /// The window a thread reads its own rows with: none, unanchored, when it suppresses them.
    pub fn local(&self) -> Self {
        let mut local = self.clone();
        if self.suppress_local {
            local.row_limit = 0;
            local.anchor = None;
        }
        local
    }

    /// The window a fork reads its source with: the same limits, through `source_run` and the
    /// runs the fork inherited, anchored at `anchor`, and none of the source's rows without
    /// one.
    pub fn source(&self, anchor: Option<String>, source_run: &str, fork_runs: &str) -> Self {
        Self {
            row_limit: self.row_limit,
            user_turn_limit: self.user_turn_limit,
            suppress_local: anchor.is_none(),
            anchor,
            required_run: Some(source_run.to_owned()),
            fork_runs: fork_runs.to_owned(),
        }
    }

    /// The window the inherited rows are counted with: no rows when it suppresses them.
    pub fn counted(&self) -> Self {
        let mut counted = self.clone();
        if counted.suppress_local {
            counted.row_limit = 0;
        }
        counted
    }

    /// Whether the thread's own `items`, with no user turn among them, fill the window, so its
    /// page comes before any inherited turn counts.
    pub fn filled_without_turns(&self, items: &[Arc<Record>]) -> bool {
        self.row_limit > 0
            && items.len() as i64 >= self.row_limit
            && !items.iter().any(|item| is_user_turn(&**item))
    }

    /// Whether the user turns among the thread's own visible `rows` fill the window's turns,
    /// never fewer than a page's, so a fork needs only the inherited count for cursor
    /// positions.
    pub fn turns_filled(&self, rows: &[Projected]) -> bool {
        let user_turns = rows.iter().filter(|row| is_user_turn(&*row.item)).count();
        user_turns as i64 >= self.user_turn_limit.max(MAX_USER_TURNS as i64)
    }
}

/// `nullableStringField`: a field as text, and nothing when it is missing or null.
pub fn string_field(record: &Record, key: &str) -> Option<String> {
    match record.get(key)? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Number(number) => Some(number.to_string()),
        other => Some(js::stringify(other)),
    }
}

/// The ids `key` names across a window's `items`, in their order, as the JSON list the
/// window's record queries bind.
pub fn cohort(items: &[Arc<Record>], key: &str) -> String {
    let ids: Vec<String> = items
        .iter()
        .filter_map(|item| string_field(item, key))
        .collect();
    #[expect(
        clippy::expect_used,
        reason = "Only a vector of strings is encoded into memory"
    )]
    serde_json::to_string(&ids).expect("strings encode")
}

/// `inheritedRunFork`: the thread and run whose history the thread shows. Side chats show
/// only their own rows.
pub fn inherited_fork(thread: &Record) -> Option<(String, String)> {
    let forked = thread.get("forkedFrom")?;
    if forked.get("type").and_then(Value::as_str) != Some("run")
        || thread
            .get("lineage")
            .and_then(|lineage| lineage.get("sideChat"))
            == Some(&Value::Bool(true))
    {
        return None;
    }
    Some((
        forked.get("threadId")?.as_str()?.to_owned(),
        forked.get("runId")?.as_str()?.to_owned(),
    ))
}

/// What visibility reads of an item.
pub fn visibility_item(item: &Record) -> visibility::Item<'_> {
    visibility::Item {
        kind: text(item, "type").unwrap_or_default(),
        run_id: text(item, "runId"),
        node_id: text(item, "nodeId"),
        input_intent: text(item, "inputIntent"),
    }
}

fn visibility_attempts(attempts: &[Record]) -> impl Iterator<Item = visibility::Attempt<'_>> {
    attempts.iter().map(|attempt| visibility::Attempt {
        run_id: text(attempt, "runId").unwrap_or_default(),
        root_node_id: text(attempt, "rootNodeId").unwrap_or_default(),
        status: text(attempt, "status").unwrap_or_default(),
    })
}

fn started(run: &Record) -> bool {
    run.get("startedAt").is_some_and(|value| !value.is_null())
}

/// `createOrchestrationV2TurnItemVisibility` of a thread's own runs and attempts.
pub fn local_visibility<'a>(
    runs: &'a [Record],
    attempts: &'a [Record],
    items: impl IntoIterator<Item = visibility::Item<'a>>,
) -> Visibility {
    Visibility::new(
        runs.iter().map(|run| visibility::Run {
            id: text(run, "id").unwrap_or_default(),
            status: text(run, "status").unwrap_or_default(),
            started: started(run),
        }),
        visibility_attempts(attempts),
        items,
    )
}

/// `createInheritedTurnItemVisibility`: rewinds after the fork do not hide inherited rows,
/// while a rewound run's cancelled input stays hidden.
pub fn inherited_visibility<'a>(
    runs: &'a [Record],
    attempts: &'a [Record],
    items: impl IntoIterator<Item = visibility::Item<'a>>,
) -> Visibility {
    let cancelled: HashSet<&str> = attempts
        .iter()
        .filter(|attempt| text(attempt, "status") == Some("cancelled"))
        .filter_map(|attempt| text(attempt, "runId"))
        .collect();
    Visibility::new(
        runs.iter().filter_map(|run| {
            let id = text(run, "id").unwrap_or_default();
            let status = text(run, "status").unwrap_or_default();
            let status = match status {
                "rolled_back" if cancelled.contains(id) => "cancelled",
                "rolled_back" => return None,
                other => other,
            };
            Some(visibility::Run {
                id,
                status,
                started: started(run),
            })
        }),
        visibility_attempts(attempts),
        items,
    )
}

/// The ordinal of the source run a fork was made from, `None` when the source has no such run.
pub fn run_ordinal(runs: &[Record], run_id: &str) -> Option<i64> {
    runs.iter()
        .find(|run| text(run, "id") == Some(run_id))
        .map(|run| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0))
}

/// The source runs a fork inherited (`forkMemberRunOrdinals`), through the run it was made
/// from.
pub struct InheritedRuns<'a> {
    source_ordinal: i64,
    ordinals: HashMap<&'a str, i64>,
}

impl<'a> InheritedRuns<'a> {
    /// The source's `runs` that `members`, the JSON list `getForkSourceRunIds` reads, names,
    /// through `source_ordinal`. Members that are not a list of ids name none.
    pub fn new(runs: &'a [Record], source_ordinal: i64, members: &str) -> Self {
        let members: HashSet<String> = serde_json::from_str(members).unwrap_or_default();
        let ordinals = runs
            .iter()
            .filter_map(|run| {
                let id = text(run, "id")?;
                members
                    .contains(id)
                    .then(|| (id, run.get("ordinal").and_then(Value::as_i64).unwrap_or(0)))
            })
            .collect();
        Self {
            source_ordinal,
            ordinals,
        }
    }

    /// Whether a source item of `run` is inherited: one of an inherited run through the fork's,
    /// or one of no run when the source's history was imported.
    pub fn includes(&self, run: Option<&str>, imported: bool) -> bool {
        match run {
            None => imported,
            Some(run) => self
                .ordinals
                .get(run)
                .is_some_and(|ordinal| *ordinal <= self.source_ordinal),
        }
    }
}

/// `visibleTurnItemsThroughRun`: the source's rows a fork shows, its own inherited rows first.
pub fn through_run(source: &Projection, source_run: &str, inherited_runs: &str) -> Vec<Projected> {
    let Some(source_ordinal) = run_ordinal(&source.runs, source_run) else {
        return Vec::new();
    };
    let inherited = InheritedRuns::new(&source.runs, source_ordinal, inherited_runs);
    let source_thread = text(&source.thread, "id").unwrap_or_default();
    let imported = text(&source.thread, "historyOrigin") == Some("v1_import");
    let visibility = inherited_visibility(
        &source.runs,
        &source.attempts,
        source.turn_items.iter().map(|item| visibility_item(item)),
    );
    let mut rows: Vec<Projected> = source
        .visible_turn_items
        .iter()
        .filter(|row| {
            text(&row.item, "threadId") != Some(source_thread)
                || text(&row.item, "type") == Some("fork")
        })
        .map(|row| Projected {
            visibility: "inherited",
            ..row.clone()
        })
        .collect();
    rows.extend(
        source
            .turn_items
            .iter()
            .filter(|item| {
                visibility.is_visible(visibility_item(item))
                    && inherited.includes(text(item, "runId"), imported)
            })
            .map(|item| Projected {
                position: 0,
                visibility: "inherited",
                source_thread_id: text(item, "threadId").unwrap_or_default().to_owned(),
                source_item_id: text(item, "id").unwrap_or_default().to_owned(),
                item: item.clone(),
            }),
    );
    rows
}

/// `makeForkMarkerTurnItem`: the row between a fork's inherited history and its own.
pub fn fork_marker(thread: &Record, source_id: &str, source_run: &str) -> Record {
    let id = text(thread, "id").unwrap_or_default();
    let created = thread.get("createdAt").cloned().unwrap_or(Value::Null);
    let mut marker = Record::new();
    for (key, value) in [
        ("id", Value::from(format!("turn-item:fork:{id}"))),
        ("threadId", Value::from(id)),
        ("runId", Value::Null),
        ("nodeId", Value::Null),
        ("providerTurnId", Value::Null),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", Value::from(0)),
        ("status", Value::from("completed")),
        ("title", Value::from("Forked from conversation")),
        ("startedAt", Value::Null),
        ("completedAt", created.clone()),
        ("updatedAt", created),
        ("type", Value::from("fork")),
        (
            "source",
            serde_json::json!({ "type": "run", "threadId": source_id, "runId": source_run }),
        ),
        ("targetThreadId", Value::from(id)),
    ] {
        marker.insert(key.to_owned(), value);
    }
    marker
}

/// `buildVisibleTurnItems` for a fork: the inherited rows, the marker, then its own rows,
/// numbered from `offset`.
pub fn with_inherited(
    projection: &Projection,
    source_id: &str,
    source_run: &str,
    inherited: Vec<Projected>,
    offset: usize,
) -> Vec<Projected> {
    let marker = fork_marker(&projection.thread, source_id, source_run);
    let mut rows = inherited;
    rows.push(Projected {
        position: 0,
        visibility: "synthetic",
        source_thread_id: source_id.to_owned(),
        source_item_id: text(&marker, "id").unwrap_or_default().to_owned(),
        item: Arc::new(marker),
    });
    rows.extend(local_visible(projection));
    for (position, row) in rows.iter_mut().enumerate() {
        row.position = position + offset;
    }
    rows
}

/// `activeLocalTurnItems`: the visible items, numbered from 0.
pub fn local_visible(projection: &Projection) -> Vec<Projected> {
    let visibility = local_visibility(
        &projection.runs,
        &projection.attempts,
        projection
            .turn_items
            .iter()
            .map(|item| visibility_item(item)),
    );
    projection
        .turn_items
        .iter()
        .filter(|item| visibility.is_visible(visibility_item(item)))
        .enumerate()
        .map(|(position, item)| Projected {
            position,
            visibility: "local",
            source_thread_id: text(item, "threadId").unwrap_or_default().to_owned(),
            source_item_id: text(item, "id").unwrap_or_default().to_owned(),
            item: item.clone(),
        })
        .collect()
}

/// `DateTime.toEpochMillis` of a stored time.
fn epoch_millis(value: &Value) -> Option<i64> {
    let time: jiff::Timestamp = value.as_str()?.parse().ok()?;
    Some(time.as_millisecond())
}

/// `sortMessagesByTurnItemOrder` with the loaded items' ordinals.
pub fn sort_messages(messages: Vec<Record>, turn_items: &[Arc<Record>]) -> Vec<Record> {
    sort_messages_with(messages, turn_items, HashMap::new())
}

/// `sortMessagesByTurnItemOrder` with the first ordinals a read already looked up
/// (`messageOrdinals`), which the items' own lower them.
pub fn sort_messages_with(
    mut messages: Vec<Record>,
    turn_items: &[Arc<Record>],
    first: HashMap<String, i64>,
) -> Vec<Record> {
    let mut ordinals: HashMap<&str, i64> = first
        .iter()
        .map(|(message, ordinal)| (message.as_str(), *ordinal))
        .collect();
    for item in turn_items {
        if !matches!(
            text(item, "type"),
            Some("user_message" | "assistant_message")
        ) {
            continue;
        }
        let (Some(message), Some(ordinal)) = (
            text(item, "messageId"),
            item.get("ordinal").and_then(Value::as_i64),
        ) else {
            continue;
        };
        ordinals
            .entry(message)
            .and_modify(|existing| *existing = (*existing).min(ordinal))
            .or_insert(ordinal);
    }
    let key = |message: &Record| {
        (
            text(message, "id")
                .and_then(|id| ordinals.get(id))
                .copied()
                .unwrap_or(9_007_199_254_740_991),
            message
                .get("createdAt")
                .and_then(epoch_millis)
                .unwrap_or_default(),
        )
    };
    // A stable sort, as `toSorted`; ids break ties by code unit, which `localeCompare` matches
    // for the ASCII ids upstream makes.
    messages.sort_by(|left, right| {
        key(left)
            .cmp(&key(right))
            .then_with(|| text(left, "id").cmp(&text(right, "id")))
    });
    messages
}

/// Whether the thread was deleted.
pub fn is_deleted(projection: &Projection) -> bool {
    projection
        .thread
        .get("deletedAt")
        .is_some_and(|deleted| !deleted.is_null())
}

/// The pending requests' cards a window keeps beside its items: the `cards` it did not
/// already retain join `turn_items`, which then go in ordinal order, ids breaking ties.
pub fn with_pending_cards(turn_items: &mut Vec<Arc<Record>>, cards: Vec<Record>) {
    let retained: HashSet<String> = turn_items
        .iter()
        .filter_map(|item| text(item, "id").map(str::to_owned))
        .collect();
    let cards: Vec<Arc<Record>> = cards
        .into_iter()
        .filter(|item| text(item, "id").is_none_or(|id| !retained.contains(id)))
        .map(Arc::new)
        .collect();
    if !cards.is_empty() {
        turn_items.extend(cards);
        let ordinal = |item: &Record| item.get("ordinal").and_then(Value::as_i64).unwrap_or(0);
        turn_items.sort_by(|left, right| {
            ordinal(left)
                .cmp(&ordinal(right))
                .then_with(|| text(left, "id").cmp(&text(right, "id")))
        });
    }
}
