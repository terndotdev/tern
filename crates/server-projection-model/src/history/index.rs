//! A thread's timeline index (`readTimelineIndex` in `ProjectionStore.ts`), which the history
//! route and the agent tools page over: which of its items show, what a fork inherits of its
//! source's index and the marker between them (`Index`), and the page's rows once their items
//! are read (`stored_items`, `stored`, `materialized`).

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::js;
use crate::paging::{CursorRow, HistoryItem, HistoryRow};
use crate::projection::{
    InheritedRuns, Projected, Record, fork_marker, inherited_visibility, local_visibility,
};
use crate::{visibility, wire};

/// `TimelineIndexItem`: what the index reads of an item.
#[derive(Debug, Clone)]
pub struct IndexItem {
    pub id: String,
    pub run_id: Option<String>,
    /// Only visibility reads it, of a stop's result.
    pub node_id: Option<String>,
    pub kind: String,
    pub ordinal: i64,
    pub input_intent: Option<String>,
    pub created_by: Option<String>,
}

impl HistoryItem for IndexItem {
    fn kind(&self) -> &str {
        &self.kind
    }

    fn run_id(&self) -> Option<&str> {
        self.run_id.as_deref()
    }

    fn input_intent(&self) -> Option<&str> {
        self.input_intent.as_deref()
    }

    fn created_by(&self) -> Option<&str> {
        self.created_by.as_deref()
    }
}

/// `IndexedTimelineRow`, whose position is its place in the visible index. The lists of an index
/// and of the forks that inherit it share their items, since a long thread has thousands.
#[derive(Debug, Clone)]
pub struct IndexRow {
    pub position: usize,
    /// The thread the row's item is stored in.
    pub thread_id: Arc<str>,
    pub visibility: &'static str,
    pub item: Arc<IndexItem>,
    /// A fork's marker row, which no thread stores.
    pub synthetic: Option<Arc<Record>>,
}

impl HistoryRow for IndexRow {
    type Item = IndexItem;

    fn position(&self) -> usize {
        self.position
    }

    fn source_thread_id(&self) -> &str {
        &self.thread_id
    }

    fn source_item_id(&self) -> &str {
        &self.item.id
    }

    fn item(&self) -> &IndexItem {
        &self.item
    }
}

impl CursorRow for IndexRow {
    fn ordinal_or_position(&self) -> i64 {
        self.item.ordinal
    }
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// `readTimelineIndex`: a thread's records, its own items, and its visible rows in timeline
/// order, a fork's source rows and marker first.
pub struct Index {
    pub thread: Record,
    pub local: Vec<IndexRow>,
    pub visible: Vec<IndexRow>,
    pub runs: Vec<Record>,
    pub attempts: Vec<Record>,
}

fn as_item(item: &IndexItem) -> visibility::Item<'_> {
    visibility::Item {
        kind: &item.kind,
        run_id: item.run_id.as_deref(),
        node_id: item.node_id.as_deref(),
        input_intent: item.input_intent.as_deref(),
    }
}

impl Index {
    /// The index of a thread's own rows, those of its items that show.
    pub fn new(
        thread_id: &str,
        thread: Record,
        runs: Vec<Record>,
        attempts: Vec<Record>,
        items: Vec<IndexItem>,
    ) -> Self {
        let visibility = local_visibility(&runs, &attempts, items.iter().map(as_item));
        let thread_key: Arc<str> = Arc::from(thread_id);
        let local: Vec<IndexRow> = items
            .into_iter()
            .map(|item| IndexRow {
                position: 0,
                thread_id: thread_key.clone(),
                visibility: "local",
                item: Arc::new(item),
                synthetic: None,
            })
            .collect();
        let visible = local
            .iter()
            .filter(|row| visibility.is_visible(as_item(&row.item)))
            .cloned()
            .collect();
        Self {
            thread,
            local,
            visible,
            runs,
            attempts,
        }
    }

    /// The rows a fork inherits of this index, its source's, through the run at
    /// `source_ordinal`: what the source inherited itself, then its own rows. `members` are the
    /// runs the fork names, as `forkSourceRunIds` reads them.
    pub fn inherited(&self, source_id: &str, source_ordinal: i64, members: &str) -> Vec<IndexRow> {
        let inherited = InheritedRuns::new(&self.runs, source_ordinal, members);
        let imported = text(&self.thread, "historyOrigin") == Some("v1_import");
        let inherited_visibility = inherited_visibility(
            &self.runs,
            &self.attempts,
            self.local.iter().map(|row| as_item(&row.item)),
        );
        let ancestry = self
            .visible
            .iter()
            .filter(|row| &*row.thread_id != source_id || row.item.kind == "fork");
        let own = self.local.iter().filter(|row| {
            inherited_visibility.is_visible(as_item(&row.item))
                && inherited.includes(row.item.run_id.as_deref(), imported)
        });
        ancestry
            .chain(own)
            .map(|row| IndexRow {
                visibility: "inherited",
                ..row.clone()
            })
            .collect()
    }

    /// The fork's index: the rows it inherits, a marker, then its own.
    pub fn forked(self, inherited: Vec<IndexRow>, source_id: &str, source_run: &str) -> Self {
        let marker = fork_marker(&self.thread, source_id, source_run);
        let mut visible = inherited;
        visible.push(IndexRow {
            position: 0,
            thread_id: Arc::from(source_id),
            visibility: "synthetic",
            item: Arc::new(IndexItem {
                id: text(&marker, "id").unwrap_or_default().to_owned(),
                run_id: None,
                node_id: None,
                kind: "fork".to_owned(),
                ordinal: 0,
                input_intent: None,
                created_by: None,
            }),
            synthetic: Some(Arc::new(marker)),
        });
        visible.extend(self.visible);
        Self { visible, ..self }
    }

    /// Whether the thread is deleted, which the route answers as a missing one.
    pub fn is_deleted(&self) -> bool {
        self.thread
            .get("deletedAt")
            .is_some_and(|deleted| !deleted.is_null())
    }

    /// The visible rows, each at its place.
    pub fn numbered(self) -> Vec<IndexRow> {
        self.visible
            .into_iter()
            .enumerate()
            .map(|(position, row)| IndexRow { position, ..row })
            .collect()
    }
}

/// The items `rows` name, to read their payloads by. A marker is stored nowhere.
pub fn stored_items(rows: &[&IndexRow]) -> Value {
    rows.iter()
        .filter(|row| row.synthetic.is_none())
        .map(|row| json!({ "threadId": &*row.thread_id, "id": row.item.id }))
        .collect()
}

/// Stored items' payloads by their thread's id and their own.
pub type Payloads = HashMap<(String, String), String>;

/// Each row's item as stored, at its place in the index, or `None` when an item is gone or is
/// not a JSON object.
pub fn stored(rows: &[&IndexRow], payloads: &Payloads) -> Option<Vec<Projected>> {
    placed(rows, payloads, |item| item)
}

/// `materializeHistoryRows`: [`stored`], each item projected for the wire.
pub fn materialized(rows: &[&IndexRow], payloads: &Payloads) -> Option<Vec<Projected>> {
    placed(rows, payloads, wire::project_turn_item)
}

fn placed(
    rows: &[&IndexRow],
    payloads: &Payloads,
    shape: impl Fn(Record) -> Record,
) -> Option<Vec<Projected>> {
    rows.iter()
        .map(|row| {
            let item = match &row.synthetic {
                Some(marker) => (**marker).clone(),
                None => js::parse_object(
                    payloads.get(&(row.thread_id.to_string(), row.item.id.clone()))?,
                )?,
            };
            Some(Projected {
                position: row.position,
                visibility: row.visibility,
                source_thread_id: row.thread_id.to_string(),
                source_item_id: row.item.id.clone(),
                item: Arc::new(shape(item)),
            })
        })
        .collect()
}
