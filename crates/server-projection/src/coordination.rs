//! The threads agents work through (`tern_protocol::coordination`), read from the threads
//! themselves: who started each (`starts`), what each is at, from its shell and its open requests
//! (`thread`), and the trees they make (`forest`). `stream` sends them and follows what changes.
//!
//! Nothing of it is stored. A delegated task's lineage names the thread that gave it, and the
//! first message of a thread an agent launched names the thread it came from, so the graphs of
//! threads from before this, and from before a restart, read the same.

pub mod forest;
pub mod issues;
mod starts;
pub mod stream;
mod thread;

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use tern_protocol::ids::ThreadId;
use tern_server_store::Snapshot;

use self::forest::{Forest, Member};
use crate::shell;
use crate::shell::rows::{Filter, Location, id_list};
use crate::shell::thread::Unported;

/// Why the threads could not be read: the database, or a row the shell does not read either.
type Read<T> = rusqlite::Result<Result<T, Unported>>;

/// The threads of every graph, as `snapshot` has them.
fn load(snapshot: &Snapshot<'_>) -> Read<Forest> {
    let mut forest = Forest::default();
    let found = starts::present(snapshot)?;
    let ids = forest.learn(found);
    refresh(snapshot, &mut forest, ids).map(|read| read.map(|_| forest))
}

/// Reads the threads `ids` again, with those their graphs need that are not known yet. Whether
/// anything a client sees of them changed.
fn refresh(snapshot: &Snapshot<'_>, forest: &mut Forest, ids: HashSet<ThreadId>) -> Read<bool> {
    let mut stale: HashSet<ThreadId> = HashSet::new();
    let mut open = ids;
    while !open.is_empty() {
        let unknown = open.iter().filter(|id| forest.is_unknown(id)).cloned();
        let unknown: Vec<ThreadId> = unknown.collect();
        stale.extend(open.drain());
        if !unknown.is_empty() {
            open = forest.learn(starts::of(snapshot, &unknown)?);
            open.retain(|id| !stale.contains(id));
        }
    }
    stale.retain(|id| forest.takes_part(id));
    if stale.is_empty() {
        return Ok(Ok(false));
    }
    let ids: Vec<String> = stale.iter().map(|id| id.0.clone()).collect();
    let filter = Filter {
        thread_id: None,
        location: Location::Active,
        thread_ids: Some(&ids),
        include_deleted: false,
    };
    let shells = match shell::threads(snapshot, &filter)? {
        Ok(threads) => threads.threads,
        Err(why) => return Ok(Err(why)),
    };
    let mut asks = asks(snapshot, &shells)?;
    let mut members: HashMap<ThreadId, Member> = shells
        .iter()
        .filter_map(|shell| {
            let id = shell["id"].as_str().unwrap_or_default();
            let member = thread::member(shell, asks.remove(id).unwrap_or_default());
            if member.is_none() {
                tracing::debug!(thread = id, "a thread of a graph was not read");
            }
            Some((ThreadId(id.to_owned()), member?))
        })
        .collect();
    let mut changed = false;
    for id in stale {
        // An archived or deleted thread is not among them, which takes it out of its graph.
        let member = members.remove(&id);
        changed |= forest.put(id, member);
    }
    Ok(Ok(changed))
}

/// What the threads of `shells` ask of a person, by thread.
fn asks(
    snapshot: &Snapshot<'_>,
    shells: &[Value],
) -> rusqlite::Result<HashMap<String, Vec<tern_protocol::coordination::CoordinationAsk>>> {
    let mut asks: HashMap<String, Vec<_>> = HashMap::new();
    let waiting = shells
        .iter()
        .filter(|shell| !shell["pendingRuntimeRequest"].is_null());
    let waiting: Vec<String> = waiting
        .filter_map(|shell| shell["id"].as_str().map(str::to_owned))
        .collect();
    if waiting.is_empty() {
        return Ok(asks);
    }
    let ids = id_list(&waiting);
    let mut statement = snapshot.prepare_cached(
        "SELECT request.thread_id, request.payload_json,
          (SELECT item.payload_json FROM orchestration_v2_projection_turn_items item
           WHERE item.thread_id = request.thread_id
             AND item.type IN ('approval_request', 'user_input_request')
             AND json_extract(item.payload_json, '$.requestId') = request.runtime_request_id
           LIMIT 1)
         FROM orchestration_v2_projection_runtime_requests request
         WHERE request.status = 'pending'
           AND request.thread_id IN (SELECT value FROM json_each(?1))
         ORDER BY request.created_at, request.runtime_request_id",
    )?;
    let rows = statement.query_map([&ids], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get::<_, Option<String>>(2)?))
    })?;
    for row in rows {
        let (thread, request, item): (String, String, _) = row?;
        asks.entry(thread)
            .or_default()
            .extend(thread::request(&request, item.as_deref()));
    }
    // A secret or link an agent asks for has no request, only its card in the conversation, which
    // the shell names in place of one.
    let cards = shells
        .iter()
        .filter(|shell| shell["pendingRuntimeRequest"]["userOnly"] == true);
    let mut card = snapshot.prepare_cached(
        "SELECT payload_json FROM orchestration_v2_projection_turn_items WHERE turn_item_id = ?1",
    )?;
    for shell in cards {
        let summary = &shell["pendingRuntimeRequest"];
        let mut rows = card.query([summary["id"].as_str()])?;
        let item: Option<String> = rows.next()?.map(|row| row.get(0)).transpose()?;
        if let Some(id) = shell["id"].as_str() {
            asks.entry(id.to_owned())
                .or_default()
                .extend(thread::card(summary, item.as_deref()));
        }
    }
    Ok(asks)
}
