//! How much work the database does for what a client waits for, which the benchmarks of
//! `tern-server` compare between two builds (`docs/performance.md`, "What the database does").
//!
//! It is off unless [`VARIABLE`] is `1`, and then no connection has a callback. On, each
//! [`Database`](crate::db::Database) counts the statements that end on its connections and the
//! steps SQLite's virtual machine took for them. Both follow from the data and the code alone,
//! whatever else the machine does. Only numbers are kept: no text of a query, no parameter and
//! no path.

use std::cell::Cell;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::trace::{StmtRef, TraceEvent, TraceEventCodes};
use rusqlite::{Connection, StatementStatus};

/// Turns the counting on, as `1`.
const VARIABLE: &str = "TERN_DATABASE_WORK";

thread_local! {
    /// Whether what this thread does now is something a client waits for ([`awaited`]).
    static AWAITED: Cell<bool> = const { Cell::new(false) };
}

/// Runs `work`, which a client waits for: an answer the benchmarks time, or the server's start.
///
/// What the database does on this thread meanwhile counts as that client's. Everything else is
/// the server's own, such as its timers, and a request the benchmarks do not time. So a read
/// that moves out of here is not lost in silence: the benchmarks refuse a request that work of
/// the server's own went along with, and a start with any before the server listened. Only from
/// then until its first answer can they not tell, since that is when the timers begin.
pub fn awaited<T>(work: impl FnOnce() -> T) -> T {
    /// Puts back what was before, also when `work` panics: the thread goes on to other work.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            AWAITED.set(self.0);
        }
    }
    let _restore = Restore(AWAITED.replace(true));
    work()
}

/// What a database has done since it was opened, on all of its connections.
///
/// It shows as three numbers: the statements a client waited for, the steps of those, and the
/// statements of the server's own work.
#[derive(Debug, Default)]
pub struct Work {
    awaited_statements: AtomicU64,
    awaited_steps: AtomicU64,
    own_statements: AtomicU64,
}

impl fmt::Display for Work {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [statements, steps, own] = [
            &self.awaited_statements,
            &self.awaited_steps,
            &self.own_statements,
        ]
        .map(|count| count.load(Ordering::Relaxed));
        write!(f, "{statements} {steps} {own}")
    }
}

/// How far a statement had counted its steps when the run that counts now began.
#[derive(Default)]
struct Run {
    before: i32,
    running: bool,
}

impl Work {
    /// Nothing yet, or `None` when the environment does not ask for it.
    pub(crate) fn asked_for() -> Option<Arc<Self>> {
        std::env::var(VARIABLE)
            .is_ok_and(|value| value == "1")
            .then(Arc::default)
    }

    /// Counts what `connection` does from here on.
    ///
    /// A statement that is kept and run again (`prepare_cached`) adds to its counter of steps,
    /// so a run is what it counted since it began. SQLite announces the beginning once more for
    /// each trigger, and not at all for a statement it had to prepare again after the schema
    /// changed. The first one of a run is the one that holds, and without one the run begins
    /// where the last one ended.
    pub(crate) fn count(self: &Arc<Self>, connection: &mut Connection) -> rusqlite::Result<()> {
        let work = self.clone();
        let mut runs: HashMap<usize, Run> = HashMap::new();
        connection.trace_v2(
            TraceEventCodes::SQLITE_TRACE_STMT | TraceEventCodes::SQLITE_TRACE_PROFILE,
            Some(move |event: TraceEvent<'_>| match event {
                TraceEvent::Stmt(statement, _) => {
                    let run = runs.entry(identity(&statement)).or_default();
                    if !run.running {
                        run.before = steps(&statement);
                        run.running = true;
                    }
                }
                TraceEvent::Profile(statement, _) => {
                    let run = runs.entry(identity(&statement)).or_default();
                    let now = steps(&statement);
                    // SQLite's counter goes round.
                    work.add(now.wrapping_sub(run.before).cast_unsigned());
                    run.before = now;
                    run.running = false;
                }
                _ => {}
            }),
        )
    }

    fn add(&self, steps: u32) {
        if AWAITED.get() {
            self.awaited_statements.fetch_add(1, Ordering::Relaxed);
            self.awaited_steps
                .fetch_add(u64::from(steps), Ordering::Relaxed);
        } else {
            self.own_statements.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Tells the statements a connection holds apart, by where SQLite keeps its copy of each one's
/// text. A new statement can be where one that is gone was.
fn identity(statement: &StmtRef<'_>) -> usize {
    statement.sql().as_ptr().addr()
}

fn steps(statement: &StmtRef<'_>) -> i32 {
    statement.get_status(StatementStatus::VmStep)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A counted database with 100 rows, whose `tag` has an index.
    fn counted() -> (Arc<Work>, Connection) {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE item (id INTEGER PRIMARY KEY, tag TEXT, plain TEXT);
                 CREATE INDEX item_tag ON item (tag);
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100)
                 INSERT INTO item SELECT i, 't' || i, 't' || i FROM n;",
            )
            .unwrap();
        let work = Arc::new(Work::default());
        work.count(&mut connection).unwrap();
        (work, connection)
    }

    /// The statements, steps and own statements that `run` adds.
    fn added(work: &Work, run: impl FnOnce()) -> [u64; 3] {
        let read = || {
            work.to_string()
                .split(' ')
                .map(|n| n.parse().unwrap())
                .collect()
        };
        let before: Vec<u64> = read();
        run();
        let after: Vec<u64> = read();
        std::array::from_fn(|at| after[at] - before[at])
    }

    /// Finds the last row, whose `column` is `t100`, by a statement the connection keeps.
    fn find(connection: &Connection, column: &str) {
        let id: i64 = connection
            .prepare_cached(&format!("SELECT id FROM item WHERE {column} = ?1"))
            .unwrap()
            .query_row(["t100"], |row| row.get(0))
            .unwrap();
        assert_eq!(id, 100);
    }

    #[test]
    fn a_statement_that_is_kept_counts_the_same_each_time_it_runs() {
        let (work, connection) = counted();
        let first = added(&work, || awaited(|| find(&connection, "tag")));
        assert_eq!((first[0], first[2]), (1, 0));
        assert!(first[1] > 0);
        for _ in 0..3 {
            assert_eq!(added(&work, || awaited(|| find(&connection, "tag"))), first);
        }
    }

    #[test]
    fn a_kept_statement_counts_the_same_after_the_schema_changed() {
        let (work, connection) = counted();
        let first = added(&work, || awaited(|| find(&connection, "tag")));
        connection.execute_batch("CREATE TABLE other (id)").unwrap();
        // The first run ends early, and SQLite prepares the statement again and starts over. It
        // announces none of the runs from then on.
        let again = added(&work, || awaited(|| find(&connection, "tag")));
        assert_eq!(again[0], 2);
        for _ in 0..2 {
            assert_eq!(added(&work, || awaited(|| find(&connection, "tag"))), first);
        }
    }

    #[test]
    fn a_query_that_lost_its_index_takes_more_steps_in_as_many_statements() {
        let (work, connection) = counted();
        let indexed = added(&work, || awaited(|| find(&connection, "tag")));
        let scanned = added(&work, || awaited(|| find(&connection, "plain")));
        assert_eq!(scanned[0], indexed[0]);
        assert!(
            scanned[1] > 10 * indexed[1],
            "{scanned:?} against {indexed:?}"
        );
    }

    #[test]
    fn what_a_trigger_does_belongs_to_the_statement_that_set_it_off() {
        let (work, connection) = counted();
        let insert = || {
            let sql = "INSERT INTO item (tag) VALUES ('new')";
            added(&work, || {
                awaited(|| connection.prepare_cached(sql).unwrap().execute([]).unwrap());
            })
        };
        insert();
        let alone = insert();
        connection
            .execute_batch(
                "CREATE TABLE log (tag);
                 CREATE TRIGGER item_added AFTER INSERT ON item BEGIN
                   INSERT INTO log SELECT tag FROM item WHERE id < 50;
                 END;",
            )
            .unwrap();
        insert();
        let with_trigger = insert();
        assert_eq!(with_trigger[0], 1);
        assert!(
            with_trigger[1] > alone[1] + 49,
            "{with_trigger:?} against {alone:?}"
        );
        assert_eq!(insert(), with_trigger);
    }

    #[test]
    fn work_nobody_waits_for_is_the_servers_own_also_after_a_panic() {
        let (work, connection) = counted();
        assert_eq!(added(&work, || find(&connection, "tag")), [0, 0, 1]);
        let panicked = std::panic::catch_unwind(|| awaited(|| panic!("a read failed")));
        assert!(panicked.is_err());
        assert_eq!(added(&work, || find(&connection, "tag")), [0, 0, 1]);
        // Work inside work leaves the outer one awaited.
        let nested = added(&work, || {
            awaited(|| {
                awaited(|| find(&connection, "tag"));
                find(&connection, "tag");
            });
        });
        assert_eq!((nested[0], nested[2]), (2, 0));
    }
}
