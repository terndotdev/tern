//! Forks: `thread.fork` (`dispatchThreadFork` and `ThreadForkService.plan`), which makes a thread
//! that carries another thread's conversation up to one of its runs, and a pending `fork`
//! transfer the forked thread's first message resolves.
//!
//! What a fork decides of the records read is `tern-server-threads-model`'s `turns::fork`; this
//! reads them, asks the target instance for its capabilities and has the bridge prepare the
//! handoff.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};
use tern_server_threads_model::turns::fork as decide;
pub use tern_server_threads_model::turns::fork::{
    NativeFork, Source, covered_ordinals, superseded,
};

use super::rollback::{provider_turn_for_run, record, records};
use crate::threads::command::Fork;
use crate::threads::decide::{Plan, Refusal};
use crate::threads::thread::{self, Thread, Unreadable, iso};

type Record = Map<String, Value>;
type Decided = Result<Plan, Refusal>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn ordinal_of(run: &Record) -> i64 {
    run.get("ordinal").and_then(Value::as_i64).unwrap_or(0)
}

/// What `thread.fork` reads of the store, as `decide::dispatch` asks for it.
struct DispatchReads<'a, 'c> {
    transaction: &'a Transaction<'c>,
    source_id: &'a str,
    target_thread_id: &'a str,
}

impl decide::Reads for DispatchReads<'_, '_> {
    type Error = rusqlite::Error;

    fn source(&mut self) -> rusqlite::Result<Option<Result<Thread, Unreadable>>> {
        thread::read(self.transaction, self.source_id)
    }

    fn runs(&mut self) -> rusqlite::Result<Vec<Record>> {
        records(
            self.transaction,
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
             ORDER BY ordinal ASC",
            [self.source_id],
        )
    }

    fn target_exists(&mut self) -> rusqlite::Result<bool> {
        Ok(self
            .transaction
            .prepare_cached(
                "SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            )?
            .query_row([self.target_thread_id], |_| Ok(()))
            .optional()?
            .is_some())
    }

    fn checkpoint(&mut self, checkpoint_id: &str) -> rusqlite::Result<Option<Record>> {
        record(
            self.transaction,
            "SELECT payload_json FROM orchestration_v2_projection_checkpoints \
             WHERE thread_id = ?1 AND checkpoint_id = ?2",
            [self.source_id, checkpoint_id],
        )
    }

    fn provider_thread(&mut self, provider_thread_id: &str) -> rusqlite::Result<Option<Record>> {
        record(
            self.transaction,
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE provider_thread_id = ?1",
            [provider_thread_id],
        )
    }

    fn provider_turn(&mut self, run: &Record) -> rusqlite::Result<Option<Record>> {
        provider_turn_for_run(self.transaction, self.source_id, run)
    }

    fn source_point(&mut self, run: &Record) -> rusqlite::Result<Value> {
        super::switch::source_point(self.transaction, self.source_id, run)
    }
}

/// `dispatchThreadFork`: the new thread and its pending transfer.
pub fn dispatch(
    transaction: &Transaction<'_>,
    command_id: &str,
    target_thread_id: &str,
    fork: &Fork,
    now: i64,
) -> rusqlite::Result<Decided> {
    let source_id = fork.source_thread_id.as_str();
    let transfer_id = super::ids::context_transfer("fork", source_id, target_thread_id);
    decide::dispatch(
        &mut DispatchReads {
            transaction,
            source_id,
            target_thread_id,
        },
        command_id,
        target_thread_id,
        &transfer_id,
        fork,
        now,
    )
}

/// `pendingForkTransferForThread`: the fork transfer the thread's first message resolves.
pub fn pending_transfer(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Option<Record>> {
    record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_context_transfers \
         WHERE target_thread_id = ?1 AND type = 'fork' AND status = 'pending' \
         ORDER BY rowid ASC LIMIT 1",
        [thread_id],
    )
}

/// The source of a pending fork, `Err` with upstream's answer when it does not resolve.
pub fn source(
    transaction: &Transaction<'_>,
    transfer: &Record,
) -> rusqlite::Result<Result<Source, String>> {
    decide::source(
        transfer,
        |source_id| {
            records(
                transaction,
                "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
                 ORDER BY ordinal ASC",
                [source_id],
            )
        },
        |source_id, id| {
            record(
                transaction,
                "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
                 WHERE thread_id = ?1 AND provider_thread_id = ?2",
                [source_id, id],
            )
        },
    )
}

/// `readOwnHistoryItems`: the visible items of `source_id`'s runs through `through`, that the
/// fork `fork_id` inherited, since the source's latest fresh context; and whether one cut it. A
/// side chat inherits no rows, so it reads every run through `through` as it stands.
fn own_history_items(
    transaction: &Transaction<'_>,
    source_id: &str,
    through: i64,
    fork_id: &str,
    side_chat: bool,
) -> rusqlite::Result<(Vec<Record>, bool)> {
    let source = thread::read(transaction, source_id)?.and_then(Result::ok);
    let imported = source
        .as_ref()
        .is_some_and(|source| source.text("historyOrigin") == Some("v1_import"));
    let inherited: Option<HashSet<String>> = if side_chat {
        None
    } else {
        Some(
            serde_json::from_str(&crate::reads::fork_source_run_ids(transaction, fork_id)?)
                .unwrap_or_default(),
        )
    };
    let runs = decide::inherited_runs(
        records(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
             ORDER BY ordinal ASC",
            [source_id],
        )?,
        through,
        inherited.as_ref(),
    );
    let attempts = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_run_attempts WHERE thread_id = ?1 \
         ORDER BY run_id ASC, attempt_ordinal ASC",
        [source_id],
    )?;
    let run_ids: Vec<&str> = runs.iter().filter_map(|run| text(run, "id")).collect();
    let items = run_items(transaction, source_id, &run_ids, imported)?;
    let boundary = decide::history_boundary(&runs, |run| {
        super::boundary::is_scheduled_fresh_run(transaction, source_id, run)
    })?;
    let items = decide::since_boundary(items, &runs, boundary);
    Ok((visible_items(&runs, &attempts, items), boundary > 0))
}

/// `getThreadRecords(thread, ["turnItems"], { turnItemRunIds })`: the items of the runs named,
/// and of none when `imported` (an imported transcript's).
pub(super) fn run_items(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_ids: &[&str],
    imported: bool,
) -> rusqlite::Result<Vec<Record>> {
    records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 \
           AND (run_id IN (SELECT value FROM json_each(?2)) OR (?3 AND run_id IS NULL)) \
         ORDER BY ordinal ASC, turn_item_id ASC",
        rusqlite::params![thread_id, json!(run_ids).to_string(), imported],
    )
}

/// `visibleConversationItems`: the items of `runs` that are part of the conversation.
pub(super) fn visible_items(
    runs: &[Record],
    attempts: &[Record],
    items: Vec<Record>,
) -> Vec<Record> {
    use crate::reads::visibility::{self, Visibility};
    fn item_of(item: &Record) -> visibility::Item<'_> {
        visibility::Item {
            kind: text(item, "type").unwrap_or_default(),
            run_id: text(item, "runId"),
            node_id: text(item, "nodeId"),
            input_intent: text(item, "inputIntent"),
        }
    }
    let visible = Visibility::new(
        runs.iter().map(|run| visibility::Run {
            id: text(run, "id").unwrap_or_default(),
            status: text(run, "status").unwrap_or_default(),
            started: run.get("startedAt").is_some_and(|at| !at.is_null()),
        }),
        attempts.iter().map(|attempt| visibility::Attempt {
            run_id: text(attempt, "runId").unwrap_or_default(),
            root_node_id: text(attempt, "rootNodeId").unwrap_or_default(),
            status: text(attempt, "status").unwrap_or_default(),
        }),
        items.iter().map(item_of),
    );
    items
        .into_iter()
        .filter(|item| visible.is_visible(item_of(item)))
        .collect()
}

/// `readForkHistoryItems`: what a portable fork of `source_id` through `through` carries, the
/// history the source inherited from its own fork ancestors first.
fn fork_history_items(
    transaction: &Transaction<'_>,
    source_id: &str,
    through: i64,
    fork_id: &str,
    side_chat: bool,
) -> rusqlite::Result<Vec<Record>> {
    let (own, cleared) = own_history_items(transaction, source_id, through, fork_id, side_chat)?;
    if cleared {
        return Ok(own);
    }
    let mut all = inherited_items(transaction, source_id)?;
    all.extend(own);
    Ok(all)
}

/// `readInheritedHandoffItems`: the history `thread_id` shows from its fork ancestors, oldest
/// first. Side chats inherit no rows.
pub(super) fn inherited_items(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Vec<Record>> {
    let mut segments = Vec::new();
    let mut seen = HashSet::from([thread_id.to_owned()]);
    let mut current = thread_id.to_owned();
    loop {
        let Some(Ok(thread)) = thread::read(transaction, &current)? else {
            break;
        };
        let Some((parent, run_id)) = decide::fork_parent(&thread) else {
            break;
        };
        if !seen.insert(parent.to_owned()) {
            break;
        }
        let Some(fork_run) = record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_runs \
             WHERE thread_id = ?1 AND run_id = ?2",
            [parent, run_id],
        )?
        else {
            break;
        };
        let (items, cleared) =
            own_history_items(transaction, parent, ordinal_of(&fork_run), &current, false)?;
        segments.push(items);
        if cleared {
            break;
        }
        current = parent.to_owned();
    }
    segments.reverse();
    Ok(segments.into_iter().flatten().collect())
}

/// A fork's first message's handoff, prepared before the message is decided.
pub use tern_server_threads_model::turns::admit::PreparedFork as Prepared;

/// What preparing reads.
struct Reading {
    transfer: Record,
    source: Source,
    instance: String,
    ordinal: i64,
    items: Vec<Record>,
    native_turn_boundary: bool,
}

fn reading(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<Option<Reading>> {
    let Some(transfer) = pending_transfer(transaction, thread_id)? else {
        return Ok(None);
    };
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(None);
    };
    let Some(instance) = thread
        .get("modelSelection")
        .and_then(|selection| selection["instanceId"].as_str())
        .map(str::to_owned)
    else {
        return Ok(None);
    };
    let Ok(source) = source(transaction, &transfer)? else {
        return Ok(None);
    };
    let source_id = text(&transfer, "sourceThreadId").unwrap_or_default();
    let ordinal = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
        [thread_id],
    )?
    .iter()
    .map(ordinal_of)
    .max()
    .unwrap_or(0)
        + 1;
    let side_chat = thread
        .get("lineage")
        .is_some_and(|lineage| lineage["sideChat"] == true);
    let items = fork_history_items(
        transaction,
        source_id,
        ordinal_of(&source.run),
        thread_id,
        side_chat,
    )?;
    let native_turn_boundary = provider_turn_for_run(transaction, source_id, &source.run)?
        .is_some_and(|turn| turn.get("nativeTurnRef").is_some_and(|r| !r.is_null()));
    Ok(Some(Reading {
        transfer,
        source,
        instance,
        ordinal,
        items,
        native_turn_boundary,
    }))
}

impl super::Turns {
    /// Prepares the handoff a fork's first message carries; `None` when the message resolves no
    /// fork. The Rust Codex adapter can also make a native fork.
    pub async fn prepare_fork(
        &self,
        thread_id: &str,
        fresh: bool,
    ) -> Result<Option<Prepared>, String> {
        if fresh {
            return Ok(None);
        }
        let db = self.db.clone();
        let read_thread = thread_id.to_owned();
        let Some(reading) =
            tokio::task::spawn_blocking(move || db.read(|tx| reading(tx, &read_thread)))
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error: rusqlite::Error| error.to_string())?
        else {
            return Ok(None);
        };
        let instance = &reading.instance;
        let capabilities = self
            .capabilities(instance)
            .await
            .map_err(|error| error.to_string())?;
        let native = decide::forks_natively(
            &reading.transfer,
            &reading.source,
            instance,
            reading.native_turn_boundary,
            &capabilities,
        );
        let run_id = super::ids::run(thread_id, reading.ordinal);
        let transfer_id = text(&reading.transfer, "id").unwrap_or_default().to_owned();
        if native {
            return Ok(Some(Prepared {
                ordinal: reading.ordinal,
                transfer_id,
                target: String::new(),
                handoff: Value::Null,
                native: true,
                native_available: self
                    .adapter(instance)
                    .is_some_and(|adapter| adapter.name() == "codex"),
            }));
        }
        if let Some(unsupported) = decide::handoff_unsupported(instance, &capabilities) {
            return Err(unsupported);
        }
        let target = {
            use super::intake::Providers;
            let driver = self.driver(instance)?;
            super::ids::provider_thread(&driver, &format!("pending:{run_id}"))
        };
        let (from, to) = covered_ordinals(&reading.source.runs, &reading.items);
        let created_at = iso(jiff::Timestamp::now().as_millisecond());
        let run_values: Vec<Value> = reading
            .source
            .runs
            .iter()
            .cloned()
            .map(Value::Object)
            .collect();
        let item_values: Vec<Value> = reading.items.into_iter().map(Value::Object).collect();
        let prepared = super::handoff::prepare_provider_handoff(super::handoff::PrepareInput {
            thread_id,
            source_thread_id: text(&reading.transfer, "sourceThreadId"),
            target_run_id: &run_id,
            transfer_type: None,
            transfer_id: Some(transfer_id.clone()),
            from_provider_thread_ids: vec![
                text(&reading.source.provider_thread, "id")
                    .unwrap_or_default()
                    .to_owned(),
            ],
            to_provider_thread_id: &target,
            from_provider_instance_id: text(&reading.source.run, "providerInstanceId")
                .unwrap_or_default(),
            to_provider_instance_id: instance,
            covered_from: from,
            covered_to: to,
            strategy: "full_thread_summary",
            runs: &run_values,
            items: &item_values,
            created_at: &created_at,
        });
        Ok(Some(Prepared {
            ordinal: reading.ordinal,
            transfer_id,
            target,
            handoff: prepared.handoff,
            native: false,
            native_available: false,
        }))
    }
}

/// The native fork the run `run_id` of `thread_id` starts with, if its pending fork is one.
pub(super) fn native_fork(
    tx: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
) -> rusqlite::Result<Result<Option<NativeFork>, String>> {
    decide::native_fork(
        pending_transfer(tx, thread_id)?,
        run_id,
        |transfer| source(tx, transfer),
        |source_id, run| provider_turn_for_run(tx, source_id, run),
        |source_id| {
            records(
                tx,
                "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
                 WHERE thread_id = ?1",
                [source_id],
            )
        },
    )
}
