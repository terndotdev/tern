//! Pools, which limit how many steps work at once across every run on the server, kept in
//! upstream's `workflow_pool_places` (`within` in its `workflows/workflow.ts`, `give` in
//! `WorkflowStore.ts`) so a step's turn and the places taken survive a restart.
//!
//! - A step takes a place in each of its pools before an attempt starts, and holds them until the
//!   attempt ends. An agent step also takes one of the server's places for agents, and of its
//!   template's when the plan limits those. A question takes none, and neither does a branch
//!   waiting at its join, since no step of it runs.
//! - A step asks for one place at a time, and every step in the same order: the pools the plan
//!   names, by name, then its template's, then the server's. So no two steps wait for what the
//!   other holds, and a step still waiting for another pool holds no agent place.
//! - Each pool is first in, first out by when a step asked, and the first step without room holds
//!   back everyone behind it. The smallest limit of the steps inside applies, so one that takes a
//!   pool as a lock has it to itself.
//! - The user sets how many agents work at once ([`WorkflowStore::set_agent_limit`]). That limit
//!   counts as it is when a place is given out, whatever it was when a step asked, so a change
//!   holds for the steps in line too. Lowered, it takes no place back.
//! - A paused run is passed over, and keeps its turn. So does a step that failed: it gives its
//!   places back, and once its run is resumed it takes them again ahead of whoever asked later.
//!
//! Who may hold a place follows from the runs' and steps' own records ([`settle`]), which is
//! checked each time places are given out, so whatever a server that stopped left behind is put
//! right the next time one looks.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use rusqlite::{Row, Transaction, params};

use super::agents::{self, Assigned};
use super::plan::{PlanStep, Pool};
use super::store::{StoreError, WorkflowStore, count, live, queue_step, say_doing, start_step};
use super::{QueuePosition, RunStatus, StepKind};

/// The pool of the server's places for agents. A plan cannot name a pool like it. The size kept
/// with its places is what the limit was when their steps asked, and limits nothing.
const AGENTS: &str = "@agents";

/// The pools the step takes a place in, in the order it asks for them.
pub(super) fn of(
    step: &PlanStep,
    workflow: &str,
    template_limit: Option<u32>,
    server_limit: u32,
) -> Vec<Pool> {
    let mut pools = step.pools.clone();
    pools.sort_by(|a, b| a.name.cmp(&b.name));
    if step.kind == StepKind::Agent {
        pools.extend(template_limit.map(|limit| Pool::new(&format!("{AGENTS}:{workflow}"), limit)));
        pools.push(Pool::new(AGENTS, server_limit));
    }
    pools
}

/// What became of a step that was to begin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Begun {
    /// It holds its places. Its new attempt, or `None` for the lost one it goes on with.
    Started(Option<u32>),
    /// It waits for a place, and is given it in its turn.
    Queued,
    /// The run is paused, so nothing of it begins.
    Paused,
}

/// How a step that was to begin did.
#[derive(Debug)]
pub struct Beginning {
    pub begun: Begun,
    /// The steps given a place meanwhile, whose runs have to go on.
    pub given: Vec<Given>,
    /// The agents a person gave steps of the run, as they stood when it began. Nothing changes the
    /// step's own from then on.
    pub agents: Assigned,
}

/// A step given a place it waited for, by its run and its name.
pub type Given = (String, String);

/// A step's place in a pool is its own row, named for both. A pool's name has no slash, so no two
/// are named alike.
fn place_name(step: &str, pool: &str) -> String {
    format!("{step}/{pool}")
}

/// Puts the step in line for each of its pools, in order, unless it is in line already.
fn ask(
    transaction: &Transaction<'_>,
    run_id: &str,
    step: &str,
    pools: &[Pool],
) -> Result<(), StoreError> {
    let asked: Vec<String> = transaction
        .prepare_cached(
            "SELECT pool FROM workflow_pool_places \
             WHERE run_id = ?1 AND name = ?2 || '/' || pool ORDER BY seq",
        )?
        .query_map([run_id, step], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if !asked.iter().eq(pools.iter().map(|pool| &pool.name)) {
        // A newer tern gives the step other pools: asked for again, they are in the order every
        // step asks in.
        transaction
            .prepare_cached(
                "DELETE FROM workflow_pool_places \
                 WHERE run_id = ?1 AND name = ?2 || '/' || pool",
            )?
            .execute([run_id, step])?;
    }
    for pool in pools {
        transaction
            .prepare_cached(
                "INSERT INTO workflow_pool_places (pool, size, run_id, name, state) \
                 VALUES (?1, ?2, ?3, ?4, 'queued') \
                 ON CONFLICT (run_id, name) DO UPDATE SET size = excluded.size \
                 WHERE size != excluded.size",
            )?
            .execute(params![
                pool.name,
                pool.limit,
                run_id,
                place_name(step, &pool.name)
            ])?;
    }
    Ok(())
}

/// Takes back every place whose step may not hold it: only one that runs may, or one of a run that
/// goes on, about to start. A step that is not done keeps its turn.
fn settle(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    let steps = "SELECT 1 FROM workflow_steps s JOIN workflow_runs r ON r.run_id = s.run_id \
         WHERE s.run_id = workflow_pool_places.run_id \
           AND workflow_pool_places.name = s.name || '/' || workflow_pool_places.pool";
    transaction
        .prepare_cached(&format!(
            "DELETE FROM workflow_pool_places WHERE NOT EXISTS \
             ({steps} AND r.ended_at IS NULL AND s.status != 'completed')"
        ))?
        .execute([])?;
    transaction
        .prepare_cached(&format!(
            "UPDATE workflow_pool_places SET state = 'queued' \
             WHERE state != 'queued' AND NOT EXISTS \
             ({steps} AND (s.status = 'running' OR (s.status = 'queued' AND r.status != 'paused')))"
        ))?
        .execute([])?;
    Ok(())
}

struct Place {
    seq: i64,
    pool: String,
    limit: u32,
    run_id: String,
    step: String,
    held: bool,
    /// Its step waits in a run that goes on, so it can be given the place.
    waits: bool,
}

/// `agent_limit` is how many places for agents the server has now.
fn read_place(row: &Row<'_>, agent_limit: u32) -> rusqlite::Result<Place> {
    let pool: String = row.get(1)?;
    let limit = match pool.as_str() {
        AGENTS => agent_limit,
        _ => count(row, 2)?,
    };
    Ok(Place {
        seq: row.get(0)?,
        pool,
        limit,
        run_id: row.get(3)?,
        step: row.get(4)?,
        held: row.get(5)?,
        waits: row.get(6)?,
    })
}

/// Gives out the free places of every pool, each to the first in line, and returns the steps given
/// one. The server has `agent_limit` places for agents.
fn give(transaction: &Transaction<'_>, agent_limit: u32) -> Result<Vec<Given>, StoreError> {
    settle(transaction)?;
    let places: Vec<Place> = transaction
        .prepare_cached(
            "SELECT p.seq, p.pool, p.size, p.run_id, s.name, p.state = 'held', \
                 s.status IN ('queued', 'running') AND r.status != 'paused' \
             FROM workflow_pool_places p \
             JOIN workflow_runs r ON r.run_id = p.run_id \
             JOIN workflow_steps s ON s.run_id = p.run_id AND p.name = s.name || '/' || p.pool \
             ORDER BY p.seq",
        )?
        .query_map([], |row| read_place(row, agent_limit))?
        .collect::<rusqlite::Result<_>>()?;
    // How many places of each pool are taken, and the smallest limit of the steps that hold them.
    let mut taken: HashMap<&str, (u32, u32)> = HashMap::new();
    for place in places.iter().filter(|place| place.held) {
        let (steps, limit) = taken.entry(&place.pool).or_insert((0, u32::MAX));
        *steps += 1;
        *limit = place.limit.min(*limit);
    }
    // The pools whose first in line found no room, and the steps that wait: for the pools after
    // the one it waits for, a step asks once it has that.
    let mut full = HashSet::new();
    let mut waiting = HashSet::new();
    let mut given = Vec::new();
    for place in places.iter().filter(|place| place.waits && !place.held) {
        let step = (&place.run_id, &place.step);
        if waiting.contains(&step) {
            continue;
        }
        let (steps, limit) = taken.entry(&place.pool).or_insert((0, u32::MAX));
        let smallest = place.limit.min(*limit);
        if full.contains(&place.pool) || *steps >= smallest {
            full.insert(&place.pool);
            waiting.insert(step);
            continue;
        }
        *steps += 1;
        *limit = smallest;
        transaction
            .prepare_cached("UPDATE workflow_pool_places SET state = 'held' WHERE seq = ?1")?
            .execute([place.seq])?;
        given.push((place.run_id.clone(), place.step.clone()));
    }
    Ok(given)
}

/// Where each of the run's steps that waits for a place stands in line, by step.
pub(super) fn positions(
    transaction: &Transaction<'_>,
    run_id: &str,
) -> Result<HashMap<String, QueuePosition>, StoreError> {
    let rows: Vec<(String, QueuePosition)> = transaction
        .prepare_cached(
            "SELECT s.name, p.pool, \
                 (SELECT COUNT(*) FROM workflow_pool_places before \
                  JOIN workflow_runs r ON r.run_id = before.run_id \
                  WHERE before.pool = p.pool AND before.state = 'queued' \
                    AND before.seq < p.seq AND r.status != 'paused') \
             FROM workflow_steps s JOIN workflow_pool_places p \
               ON p.run_id = s.run_id AND p.name = s.name || '/' || p.pool \
             WHERE s.run_id = ?1 AND s.status IN ('queued', 'running') AND p.state = 'queued' \
             ORDER BY p.seq",
        )?
        .query_map([run_id], |row| {
            let position = QueuePosition {
                pool: row.get(1)?,
                ahead: count(row, 2)?,
            };
            Ok((row.get(0)?, position))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut positions = HashMap::new();
    for (step, position) in rows {
        // It waits for the first of its pools it has no place in.
        positions.entry(step).or_insert(position);
    }
    Ok(positions)
}

impl WorkflowStore {
    /// How many agent steps work at once across all runs. Places are given out by it in the
    /// transaction that reads it, so the one that follows a change sees whoever was put in line
    /// before it.
    pub(super) fn agent_limit(&self) -> u32 {
        self.agent_limit.load(Ordering::SeqCst)
    }

    /// Changes that number, and returns what it was. The places it adds are given out next
    /// ([`places_given`](Self::places_given)).
    pub(super) fn set_agent_limit(&self, limit: u32) -> u32 {
        self.agent_limit.swap(limit, Ordering::SeqCst)
    }

    /// Takes the step's places and starts its next attempt, in one transaction, or puts it in line
    /// for the first place it lacks. A step that is `lost`, running when the server stopped, takes
    /// its places back and starts no attempt. The agents the run's steps were given are read in
    /// the same transaction, so a step that begins has the one it keeps ([`agents`]).
    pub fn step_begun(
        &self,
        run_id: &str,
        step: &str,
        kind: StepKind,
        pools: &[Pool],
        lost: bool,
    ) -> Result<Beginning, StoreError> {
        let at = self.stamp();
        self.write(|transaction| {
            if live(transaction, run_id)? == RunStatus::Paused {
                return Ok(Beginning {
                    begun: Begun::Paused,
                    given: Vec::new(),
                    agents: Assigned::default(),
                });
            }
            if !lost && !pools.is_empty() {
                queue_step(transaction, run_id, step, kind, &at)?;
            }
            ask(transaction, run_id, step, pools)?;
            let mut given = give(transaction, self.agent_limit())?;
            given.retain(|(run, name)| run != run_id || name != step);
            let waits = positions(transaction, run_id)?.contains_key(step);
            let begun = if waits {
                say_doing(transaction, run_id, &at)?;
                Begun::Queued
            } else if lost {
                Begun::Started(None)
            } else {
                Begun::Started(Some(start_step(transaction, run_id, step, kind, &at)?))
            };
            Ok(Beginning {
                begun,
                given,
                agents: agents::read(transaction, run_id)?,
            })
        })
    }

    /// Gives out the places that are free and returns the steps given one, whose runs have to go
    /// on. Nothing of the `idle` runs is under way, so what they still hold while paused was left
    /// by a server that stopped, and is given out too.
    pub fn places_given(&self, idle: &[String]) -> Result<Vec<Given>, StoreError> {
        self.write(|transaction| {
            for run_id in idle {
                transaction
                    .prepare_cached(
                        "UPDATE workflow_pool_places SET state = 'queued' \
                         WHERE run_id = ?1 AND state = 'held' AND EXISTS \
                         (SELECT 1 FROM workflow_runs r \
                          WHERE r.run_id = ?1 AND r.status = 'paused')",
                    )?
                    .execute([run_id])?;
            }
            give(transaction, self.agent_limit())
        })
    }
}
