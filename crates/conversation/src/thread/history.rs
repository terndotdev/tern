//! The older part of a conversation, read a page at a time.
//!
//! A bounded snapshot holds only the recent rows of a long thread, with a
//! cursor to the page before them. Ported from
//! `upstream/packages/client-runtime/src/state/threadHistoryMerge.ts`, without
//! the deferred work pages tern does not ask for.

use std::collections::{HashMap, HashSet};

use tern_protocol::ids::{ThreadId, TurnItemId};
use tern_protocol::thread::{
    ProjectedTurnItem, RunStatus, ThreadChange, ThreadHistoryPage, ThreadProjection,
    ThreadQuestion, TurnItemContent, TurnItemVisibility,
};

use super::{Thread, is_shown, renumber};

/// What the client knows of the rows before those it holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct History {
    /// Where the next older page starts.
    cursor: Option<String>,
    // A malformed continuation must not cycle while the thumb is held.
    seen: HashSet<String>,
    /// Whether the server holds rows older than those loaded.
    has_more: bool,
    /// The cursor of the page on its way, if one is.
    loading: Option<String>,
    /// Why the last page did not load.
    error: Option<String>,
    /// The questions in the rows the server holds beyond those loaded, oldest
    /// first. An older server does not list them.
    questions: Vec<ThreadQuestion>,
}

impl History {
    /// What a snapshot that shows `rows` says of the rows before them, with
    /// `questions`, those of the whole thread.
    pub(super) fn new(
        cursor: Option<String>,
        has_more: bool,
        questions: Vec<ThreadQuestion>,
        rows: &[ProjectedTurnItem],
    ) -> Self {
        let mut history = Self {
            has_more: has_more && cursor.is_some(),
            cursor,
            seen: HashSet::new(),
            loading: None,
            error: None,
            questions,
        };
        history.leave_out(rows);
        history
    }

    /// Leaves out the questions from the first in `rows` on, which are loaded
    /// now, and all of them once no page is to come.
    fn leave_out(&mut self, rows: &[ProjectedTurnItem]) {
        let first = rows
            .iter()
            .filter(|row| matches!(row.item.content, TurnItemContent::UserMessage { .. }))
            .find_map(|row| {
                self.questions.iter().rposition(|question| {
                    question.source_item_id == row.source_item_id
                        && question.source_thread_id == row.source_thread_id
                })
            });
        if let Some(first) = first {
            self.questions.truncate(first);
        }
        if !self.has_more {
            self.questions.clear();
        }
    }

    /// Leaves out the questions that `change` takes out of the thread or
    /// brings as a row, as [`merge_older`] goes by the live stream.
    pub(super) fn follow(&mut self, change: &ThreadChange) {
        match change {
            ThreadChange::Run(run) if run.status == RunStatus::RolledBack => self
                .questions
                .retain(|question| question.run_id.as_ref() != Some(&run.id)),
            ThreadChange::TurnItem(item)
                if matches!(item.content, TurnItemContent::UserMessage { .. }) =>
            {
                self.questions
                    .retain(|question| question.source_item_id != item.id);
            }
            _ => {}
        }
    }
}

impl Thread {
    /// Whether the server holds rows older than those loaded.
    pub fn has_older(&self) -> bool {
        self.history.has_more
    }

    /// Whether the page before the loaded rows is on its way.
    pub fn loading_older(&self) -> bool {
        self.history.loading.is_some()
    }

    /// Why the last older page did not load, until the next one is asked for.
    pub fn older_error(&self) -> Option<&str> {
        self.history.error.as_deref()
    }

    /// The questions in the rows older than those loaded, oldest first.
    pub fn older_questions(&self) -> &[ThreadQuestion] {
        &self.history.questions
    }

    /// The cursor to fetch the page before the loaded rows with, and marks it
    /// on its way. `None` when there is nothing older or a page is already
    /// on its way.
    pub fn request_older(&mut self) -> Option<String> {
        let history = &mut self.history;
        if !history.has_more || history.loading.is_some() {
            return None;
        }
        let cursor = history.cursor.clone()?;
        history.loading = Some(cursor.clone());
        history.error = None;
        Some(cursor)
    }

    /// Puts the page fetched from `cursor` before the loaded rows and reports
    /// whether the conversation changed. A page asked for before the latest
    /// snapshot is stale and dropped.
    pub fn apply_older(&mut self, cursor: &str, page: ThreadHistoryPage) -> bool {
        let history = &mut self.history;
        let Some(loaded) = history.loading.take_if(|loading| loading == cursor) else {
            return false;
        };
        history.seen.insert(loaded);
        history.cursor = page.next_cursor;
        history.has_more = page.has_more_history
            && history
                .cursor
                .as_ref()
                .is_some_and(|next| !history.seen.contains(next));
        history.leave_out(&page.items);
        match &mut self.projection {
            Some(projection) => merge_older(projection, page.items),
            None => false,
        }
    }

    /// Notes why the page fetched from `cursor` did not load.
    pub fn older_failed(&mut self, cursor: &str, error: String) {
        if self.history.loading.as_deref() == Some(cursor) {
            self.history.loading = None;
            self.history.error = Some(error);
        }
    }
}

type Key = (ThreadId, TurnItemId);

fn key(row: &ProjectedTurnItem) -> Key {
    (row.source_thread_id.clone(), row.source_item_id.clone())
}

/// Requests a snapshot keeps outside its window, so the live stream can
/// resolve them. Their page row shows what the client holds of them.
fn is_retained(content: &TurnItemContent) -> bool {
    matches!(
        content,
        TurnItemContent::RunInterruptRequest
            | TurnItemContent::ApprovalRequest { .. }
            | TurnItemContent::UserInputRequest { .. }
    )
}

/// Adds older rows to the conversation without repeating a row it holds or
/// showing one the live stream has hidden since.
fn merge_older(projection: &mut ThreadProjection, older: Vec<ProjectedTurnItem>) -> bool {
    let current: HashMap<(&ThreadId, &TurnItemId), usize> = projection
        .visible_turn_items
        .iter()
        .enumerate()
        .map(|(index, row)| ((&row.source_thread_id, &row.source_item_id), index))
        .collect();
    let held: HashMap<&TurnItemId, usize> = projection
        .turn_items
        .iter()
        .enumerate()
        .map(|(index, item)| (&item.id, index))
        .collect();
    let mut page_keys = HashSet::new();
    let mut page = Vec::with_capacity(older.len());
    let mut new_items = Vec::new();
    let mut new_ids = HashSet::new();
    let mut shares_rows = false;
    for mut row in older {
        let row_key = key(&row);
        if page_keys.contains(&row_key) {
            continue;
        }
        let own = row.visibility == TurnItemVisibility::Local
            || row.source_thread_id == projection.thread.id;
        if let Some(&index) = current.get(&(&row_key.0, &row_key.1)) {
            shares_rows = true;
            // The held row has the live stream's latest copy.
            row = projection.visible_turn_items[index].clone();
        } else if own {
            if let Some(&index) = held.get(&row.source_item_id) {
                // The live stream has a newer copy. One it does not show stays out.
                let item = &projection.turn_items[index];
                if !is_retained(&item.content) || !is_shown(projection, item) {
                    continue;
                }
                row.item = item.clone();
            }
            // A rollback can land before the page that holds its rows.
            let rolled_back = row.item.run_id.as_ref().is_some_and(|run| {
                projection
                    .runs
                    .iter()
                    .any(|known| &known.id == run && known.status == RunStatus::RolledBack)
            });
            if rolled_back {
                continue;
            }
        }
        if own && !held.contains_key(&row.source_item_id) && new_ids.insert(row.item.id.clone()) {
            new_items.push(row.item.clone());
        }
        page_keys.insert(row_key);
        page.push(row);
    }
    if page.is_empty() {
        return false;
    }
    let mut rows = std::mem::take(&mut projection.visible_turn_items);
    projection.visible_turn_items = if shares_rows {
        interleave(rows, page, &page_keys)
    } else {
        page.append(&mut rows);
        page
    };
    renumber(&mut projection.visible_turn_items);
    // Older items go first, so streamed updates still find theirs near the end.
    if !new_items.is_empty() {
        new_items.append(&mut projection.turn_items);
        projection.turn_items = new_items;
    }
    true
}

/// A page is a contiguous range of the conversation. Held rows before the
/// first row both share are older than the page, and each new page row goes
/// just before the next shared one.
fn interleave(
    current: Vec<ProjectedTurnItem>,
    page: Vec<ProjectedTurnItem>,
    page_keys: &HashSet<Key>,
) -> Vec<ProjectedTurnItem> {
    let index: HashMap<Key, usize> = current
        .iter()
        .enumerate()
        .map(|(index, row)| (key(row), index))
        .collect();
    let mut current: Vec<Option<ProjectedTurnItem>> = current.into_iter().map(Some).collect();
    let mut merged = Vec::with_capacity(current.len() + page.len());
    let mut pending = Vec::new();
    let mut next = 0;
    let mut emit_through =
        |end: usize, merged: &mut Vec<ProjectedTurnItem>, current: &mut [Option<_>]| {
            while next < end {
                if let Some(row) = current[next].take()
                    && !page_keys.contains(&key(&row))
                {
                    merged.push(row);
                }
                next += 1;
            }
        };
    for row in page {
        match index.get(&key(&row)) {
            None => pending.push(row),
            Some(&shared) => {
                emit_through(shared + 1, &mut merged, &mut current);
                merged.append(&mut pending);
                merged.push(row);
            }
        }
    }
    merged.append(&mut pending);
    let len = current.len();
    emit_through(len, &mut merged, &mut current);
    merged
}
