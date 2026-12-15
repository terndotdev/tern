//! `ProviderCommitBatch.ts`: the snapshots provider streams send, committed together.
//!
//! A run's stream queues each node, message, turn item or plan snapshot as a job instead of
//! writing it at once. One worker takes jobs from every stream into a shared transaction: viewed
//! threads first, then main threads, then delegated ones (a stream waiting 30 s ranks as a main
//! thread), and within a tier a stream whose control waits first, then the stream served longest
//! ago. A batch holds up to 64 jobs and 1 MiB; a snapshot a later one of the same entity follows
//! in its stream, with no other entity first appearing in between, is dropped (`coalesce`). Each
//! job gets a savepoint when the batch holds more than one, so a failed job ends only its stream.
//! The thread `updatedAt` moves and the projected sequence are written once, at the batch's end.
//!
//! Not ported: upstream's `barrier`, which holds a command's write until queued snapshots of its
//! threads commit, and the 100 ms cut that lets such a write in. Own mode's commands write to a
//! thread with no run under way (PR 9a refuses the rest), so no command waits on a stream.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::Transaction;
use tokio::sync::{Semaphore, oneshot};

use super::write::{self, Touches};
use crate::db::Database;
use crate::reads::Viewers;

const MAX_EVENTS: usize = 64;
const MAX_BYTES: usize = 1024 * 1024;
/// A stream waiting this long ranks like a main thread, so subagents cannot starve.
const STARVATION: Duration = Duration::from_secs(30);
/// Bounds snapshots held across stream queues; a full backlog makes streams wait to read more.
const MAX_QUEUED: usize = 4 * MAX_EVENTS;

/// What one transaction of the batcher, or one control write, keeps until it commits.
#[derive(Debug, Default)]
pub struct Batch {
    /// `threadTouches`: each thread's latest `updatedAt`.
    pub touches: Touches,
    /// The last sequence written, recorded once at the end.
    pub projected: Option<i64>,
    /// `nodeReads`: the stored payload of each node read in this transaction.
    pub node_reads: HashMap<String, Option<String>>,
}

impl Batch {
    /// Writes what the batch kept: the touches, then the projected sequence.
    pub fn finish(&self, transaction: &Transaction<'_>) -> rusqlite::Result<()> {
        write::write_touches(transaction, &self.touches)?;
        if let Some(sequence) = self.projected {
            write::record_projected_sequence(transaction, sequence)?;
        }
        Ok(())
    }
}

/// A job's work, run in the shared transaction.
pub type Work = Box<dyn FnOnce(&Transaction<'_>, &mut Batch) -> rusqlite::Result<()> + Send>;

/// How a job ended: `Err` with why, for a failed or cancelled one.
pub type Outcome = Result<(), String>;

/// Who a stream writes for (`StreamPriority`).
#[derive(Debug, Clone)]
pub struct Priority {
    pub thread_id: String,
    /// A subagent or delegated task, which yields to main threads.
    pub delegated: bool,
}

struct Job {
    key: String,
    queued_at: Instant,
    bytes: usize,
    work: Work,
    reply: oneshot::Sender<Outcome>,
}

struct Stream {
    priority: Option<Priority>,
    jobs: VecDeque<Job>,
    served_at: u64,
    finishing: bool,
    active: bool,
}

#[derive(Default)]
struct State {
    streams: HashMap<u64, Stream>,
    next_stream: u64,
    servings: u64,
    closed: bool,
}

/// A job taken into a batch, with the earlier snapshots of its entity it replaced.
struct Unit {
    stream: u64,
    job: Job,
    superseded: Vec<Job>,
}

/// The shared worker and the streams it serves.
pub struct Batcher {
    /// `TERN_PROVIDER_COMMIT_BATCHING`: off, every snapshot writes alone, as a control does.
    enabled: bool,
    db: Arc<Database>,
    viewers: Arc<Viewers>,
    state: Mutex<State>,
    wake: Condvar,
    backlog: Semaphore,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `coalesce`: drops a job when a later one of its entity follows in the same stream with no
/// entity first appearing in between. Kept jobs stay in stream order.
fn coalesce(stream: u64, jobs: Vec<Job>) -> Vec<Unit> {
    let mut first_seen: HashMap<&str, usize> = HashMap::new();
    for (index, job) in jobs.iter().enumerate() {
        first_seen.entry(job.key.as_str()).or_insert(index);
    }
    let mut survivor: Vec<usize> = (0..jobs.len()).collect();
    let mut next_of_key: HashMap<&str, usize> = HashMap::new();
    for index in (0..jobs.len()).rev() {
        let key = jobs[index].key.as_str();
        let next = next_of_key.insert(key, index);
        let Some(next) = next else { continue };
        let replaced =
            (index + 1..next).all(|between| first_seen[jobs[between].key.as_str()] <= index);
        if replaced {
            survivor[index] = survivor[next];
        }
    }
    let mut units: Vec<Option<Unit>> = Vec::with_capacity(jobs.len());
    let mut superseded: HashMap<usize, Vec<Job>> = HashMap::new();
    let mut kept = Vec::new();
    for (index, job) in jobs.into_iter().enumerate() {
        if survivor[index] == index {
            kept.push(index);
            units.push(Some(Unit {
                stream,
                job,
                superseded: Vec::new(),
            }));
        } else {
            units.push(None);
            superseded.entry(survivor[index]).or_default().push(job);
        }
    }
    let mut out = Vec::with_capacity(kept.len());
    for index in kept {
        let mut unit = units[index].take().expect("a kept unit");
        unit.superseded = superseded.remove(&index).unwrap_or_default();
        out.push(unit);
    }
    out
}

impl Batcher {
    /// The batcher and its worker thread, which stops once the batcher is dropped. Batching is on
    /// unless `TERN_PROVIDER_COMMIT_BATCHING` is `false`, as upstream reads it.
    pub fn new(db: Arc<Database>, viewers: Arc<Viewers>) -> Arc<Self> {
        let enabled = std::env::var("TERN_PROVIDER_COMMIT_BATCHING")
            .map_or(true, |value| !value.trim().eq_ignore_ascii_case("false"));
        let batcher = Arc::new(Self {
            enabled,
            db,
            viewers,
            state: Mutex::default(),
            wake: Condvar::new(),
            backlog: Semaphore::new(MAX_QUEUED),
        });
        let weak = Arc::downgrade(&batcher);
        std::thread::Builder::new()
            .name("tern-commit-batch".into())
            .spawn(move || {
                while let Some(batcher) = weak.upgrade() {
                    if !batcher.serve_once() {
                        return;
                    }
                }
            })
            .expect("the commit batch thread starts");
        batcher
    }

    /// Whether snapshots are batched.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// A new stream for one run's provider events.
    pub fn stream(self: &Arc<Self>, priority: Option<Priority>) -> StreamHandle {
        let mut state = lock(&self.state);
        let id = state.next_stream;
        state.next_stream += 1;
        state.streams.insert(
            id,
            Stream {
                priority,
                jobs: VecDeque::new(),
                served_at: 0,
                finishing: false,
                active: true,
            },
        );
        StreamHandle {
            id,
            batcher: self.clone(),
        }
    }

    /// Stops the worker; queued jobs are cancelled.
    pub fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        for stream in state.streams.values_mut() {
            for job in stream.jobs.drain(..) {
                let _ = job.reply.send(Err("the commit batcher closed".to_owned()));
            }
        }
        self.wake.notify_all();
    }

    fn rank(&self, stream: &Stream, now: Instant) -> (u8, u8, u64) {
        let tier = match &stream.priority {
            None => 1,
            Some(priority) if self.viewers.is_viewed(&priority.thread_id) => 0,
            Some(priority) if priority.delegated => 2,
            Some(_) => 1,
        };
        let starved = stream
            .jobs
            .front()
            .is_some_and(|job| now.duration_since(job.queued_at) >= STARVATION);
        (
            if starved { tier.min(1) } else { tier },
            u8::from(!stream.finishing),
            stream.served_at,
        )
    }

    /// `nextBatch`.
    fn next_batch(&self, state: &mut State) -> Option<(Vec<Unit>, usize)> {
        let now = Instant::now();
        let mut ready: Vec<(u64, (u8, u8, u64))> = state
            .streams
            .iter()
            .filter(|(_, stream)| !stream.jobs.is_empty())
            .map(|(id, stream)| (*id, self.rank(stream, now)))
            .collect();
        if ready.is_empty() {
            return None;
        }
        ready.sort_by_key(|(_, rank)| *rank);
        let mut units = Vec::new();
        let mut bytes = 0;
        let mut dequeued = 0;
        for (id, _) in ready {
            let stream = state.streams.get_mut(&id).expect("a ready stream");
            let mut take = 0;
            while take < stream.jobs.len() && take < MAX_EVENTS - units.len() {
                let next = stream.jobs[take].bytes;
                if units.len() + take > 0 && bytes + next > MAX_BYTES {
                    break;
                }
                bytes += next;
                take += 1;
            }
            if take == 0 {
                break;
            }
            let taken: Vec<Job> = stream.jobs.drain(..take).collect();
            dequeued += take;
            units.extend(coalesce(id, taken));
            state.servings += 1;
            stream.served_at = state.servings;
            if units.len() >= MAX_EVENTS || bytes >= MAX_BYTES {
                break;
            }
        }
        Some((units, dequeued))
    }

    /// Waits for jobs and commits one batch. `false` once the batcher closed.
    fn serve_once(&self) -> bool {
        let (units, dequeued) = {
            let mut state = lock(&self.state);
            if state.closed {
                return false;
            }
            match self.next_batch(&mut state) {
                Some(batch) => batch,
                None => {
                    // Wakes now and then so the thread lets go of a dropped batcher.
                    drop(
                        self.wake
                            .wait_timeout(state, Duration::from_secs(1))
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                    );
                    return true;
                }
            }
        };
        self.backlog.add_permits(dequeued);
        self.commit(units);
        true
    }

    fn is_active(&self, stream: u64) -> bool {
        lock(&self.state)
            .streams
            .get(&stream)
            .is_some_and(|stream| stream.active)
    }

    fn deactivate(&self, stream: u64) {
        if let Some(stream) = lock(&self.state).streams.get_mut(&stream) {
            stream.active = false;
        }
    }

    /// `commitPrefix` without the cut: every unit in one transaction.
    fn commit(&self, units: Vec<Unit>) {
        let isolate = units.len() > 1;
        let mut outcomes: Vec<Outcome> = Vec::with_capacity(units.len());
        let mut replies = Vec::with_capacity(units.len());
        let mut works = Vec::with_capacity(units.len());
        for unit in units {
            replies.push((unit.stream, unit.job.reply, unit.superseded));
            works.push((unit.stream, unit.job.work));
        }
        let result = self.db.write(|transaction| {
            outcomes.clear();
            let mut batch = Batch::default();
            for (stream, work) in works.drain(..) {
                if !self.is_active(stream) {
                    outcomes.push(Err("the stream ended".to_owned()));
                    continue;
                }
                if !isolate {
                    work(transaction, &mut batch)?;
                    outcomes.push(Ok(()));
                    continue;
                }
                transaction.execute_batch("SAVEPOINT provider_batch_unit")?;
                // A failed unit's deferred touches roll back with it.
                let touches = batch.touches.clone();
                let projected = batch.projected;
                match work(transaction, &mut batch) {
                    Ok(()) => {
                        transaction.execute_batch("RELEASE provider_batch_unit")?;
                        outcomes.push(Ok(()));
                    }
                    Err(error) => {
                        transaction.execute_batch(
                            "ROLLBACK TO provider_batch_unit; RELEASE provider_batch_unit",
                        )?;
                        batch.touches = touches;
                        batch.projected = projected;
                        batch.node_reads.clear();
                        self.deactivate(stream);
                        outcomes.push(Err(error.to_string()));
                    }
                }
            }
            batch.finish(transaction)
        });
        for (index, (stream, reply, superseded)) in replies.into_iter().enumerate() {
            let outcome = match &result {
                Ok(()) => outcomes.get(index).cloned().unwrap_or(Ok(())),
                Err(error) => Err(error.to_string()),
            };
            if outcome.is_err() {
                self.deactivate(stream);
            }
            for job in superseded {
                let _ = job.reply.send(outcome.clone());
            }
            let _ = reply.send(outcome);
        }
    }
}

/// One stream's side of the batcher. Dropping it ends the stream and cancels its queued jobs.
pub struct StreamHandle {
    id: u64,
    batcher: Arc<Batcher>,
}

impl StreamHandle {
    /// Queues a snapshot's work, once the backlog has room. The receiver gets its outcome.
    pub async fn enqueue(
        &self,
        key: String,
        bytes: usize,
        work: Work,
    ) -> oneshot::Receiver<Outcome> {
        let (reply, outcome) = oneshot::channel();
        match self.batcher.backlog.acquire().await {
            // The worker gives the slot back when it takes the job.
            Ok(permit) => permit.forget(),
            Err(_) => {
                let _ = reply.send(Err("the commit batcher closed".to_owned()));
                return outcome;
            }
        }
        let mut state = lock(&self.batcher.state);
        let closed = state.closed;
        match state.streams.get_mut(&self.id) {
            Some(stream) if !closed && stream.active => {
                stream.jobs.push_back(Job {
                    key,
                    queued_at: Instant::now(),
                    bytes,
                    work,
                    reply,
                });
                self.batcher.wake.notify_one();
            }
            _ => {
                self.batcher.backlog.add_permits(1);
                let _ = reply.send(Err("the stream ended".to_owned()));
            }
        }
        outcome
    }

    /// Marks the stream as waiting to run a control after its queued snapshots.
    pub fn set_finishing(&self, finishing: bool) {
        if let Some(stream) = lock(&self.batcher.state).streams.get_mut(&self.id) {
            stream.finishing = finishing;
        }
    }
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        let mut state = lock(&self.batcher.state);
        if let Some(stream) = state.streams.remove(&self.id) {
            let cancelled = stream.jobs.len();
            for job in stream.jobs {
                let _ = job.reply.send(Err("the stream ended".to_owned()));
            }
            self.batcher.backlog.add_permits(cancelled);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(key: &str) -> (Job, oneshot::Receiver<Outcome>) {
        let (reply, outcome) = oneshot::channel();
        (
            Job {
                key: key.to_owned(),
                queued_at: Instant::now(),
                bytes: 1,
                work: Box::new(|_, _| Ok(())),
                reply,
            },
            outcome,
        )
    }

    fn keys(units: &[Unit]) -> Vec<(String, usize)> {
        units
            .iter()
            .map(|unit| (unit.job.key.clone(), unit.superseded.len()))
            .collect()
    }

    #[test]
    fn a_later_snapshot_replaces_an_earlier_one_of_its_entity() {
        let jobs: Vec<Job> = ["a", "b", "a", "b"].iter().map(|key| job(key).0).collect();
        // `b` first appears after the first `a`, so that `a` stays; the first `b` is replaced.
        assert_eq!(
            keys(&coalesce(0, jobs)),
            [
                ("a".to_owned(), 0),
                ("a".to_owned(), 0),
                ("b".to_owned(), 1)
            ]
        );
        let jobs: Vec<Job> = ["a", "a", "a", "b"].iter().map(|key| job(key).0).collect();
        assert_eq!(
            keys(&coalesce(0, jobs)),
            [("a".to_owned(), 2), ("b".to_owned(), 0)]
        );
    }
}
