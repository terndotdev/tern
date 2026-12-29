//! Own mode's database: upstream's `statev2.sqlite`, opened read-write with
//! upstream's pragmas (`persistence/Sqlite.ts`) on upstream's schema.
//!
//! - Rust never migrates the file. It opens only a file whose migration
//!   ledger is the baseline's (`store::baseline`), and gives a new folder
//!   the schema and ledger recorded from a scratch upstream at the baseline.
//! - One connection writes, behind a lock, so commands commit one at a time.
//!   Other processes may still write, as the `t3` CLI does next to upstream,
//!   so the connection waits on their locks as upstream's does.
//! - Reads that may take a while, such as a thread's snapshot, run on a small
//!   pool of query-only connections, so they hold no write behind them. Each
//!   commit is announced (`changes`), which is how streams learn of events.

use std::collections::BTreeMap;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::baseline::{self, Mismatch};
use crate::work::Work;
use crate::{ReadError, Snapshot, Source};

pub const FILE_NAME: &str = "statev2.sqlite";

/// The schema, ledger and projection metadata of a new database, recorded
/// from a scratch upstream at the baseline by
/// `scripts/record-store-baseline.py`.
const SCHEMA: &str = include_str!("baseline/statev2-baseline.sql");

/// The CLI and the server write from separate processes; wait rather than
/// fail on their locks.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// `WAL_SIZE_LIMIT_BYTES` in upstream's `persistence/Sqlite.ts`.
const WAL_SIZE_LIMIT_BYTES: i64 = 128 * 1024 * 1024;

#[derive(Debug)]
pub enum OpenError {
    /// The file's schema is not the baseline's, so Rust cannot write it.
    Mismatch(PathBuf, Mismatch),
    Sqlite(PathBuf, rusqlite::Error),
    Io(PathBuf, std::io::Error),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mismatch(path, mismatch) => {
                write!(
                    f,
                    "{} does not match tern's baseline: {mismatch}",
                    path.display()
                )
            }
            Self::Sqlite(path, error) => write!(f, "cannot open {}: {error}", path.display()),
            Self::Io(path, error) => write!(f, "cannot open {}: {error}", path.display()),
        }
    }
}

impl std::error::Error for OpenError {}

pub struct Database {
    path: PathBuf,
    connection: Mutex<Connection>,
    /// Query-only connections a read borrows and gives back.
    readers: Mutex<Vec<Connection>>,
    /// Counts this process's commits.
    changes: tokio::sync::watch::Sender<u64>,
    /// The payload keys this process's recent events carried as `undefined`, by sequence.
    undefined: Mutex<BTreeMap<i64, Vec<&'static str>>>,
    /// What its connections did, when a benchmark asks for it.
    work: Option<Arc<Work>>,
}

/// The readers kept open between reads.
const KEPT_READERS: usize = 4;
/// Recent events whose `undefined` keys are kept for live subscriptions.
const KEPT_UNDEFINED: usize = 4096;

// Preserve the database API's error type while aborting before using a
// connection or pool that may have been left mid-operation.
fn lock_error() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ABORT),
        Some(
            "Database lock poisoned. Restart the server to reopen the database before retrying."
                .into(),
        ),
    )
}

/// Runs `work` in one transaction, committed when it returns `Ok` and rolled back otherwise.
///
/// A panic in `work` rolls back too and goes on in the caller. The rollback leaves the connection
/// as it was before `work`, so the lock is let go of unpoisoned: one panic must not end every
/// later command until the server restarts. A connection that did not roll back stays poisoned.
fn transact<T, E: From<rusqlite::Error>>(
    mut connection: MutexGuard<'_, Connection>,
    behavior: TransactionBehavior,
    work: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
) -> Result<T, E> {
    let transaction = connection.transaction_with_behavior(behavior)?;
    match catch_unwind(AssertUnwindSafe(|| work(&transaction))) {
        Ok(done) => {
            let value = done?;
            transaction.commit()?;
            Ok(value)
        }
        Err(panic) => {
            if transaction.rollback().is_ok() {
                drop(connection);
            }
            resume_unwind(panic)
        }
    }
}

impl Database {
    /// Opens `statev2.sqlite` in `state_dir`, creating it from the recorded
    /// schema when the folder has none. Hold the owner lock first.
    pub fn open(state_dir: &Path) -> Result<Self, OpenError> {
        Self::open_counting(state_dir, Work::asked_for())
    }

    fn open_counting(state_dir: &Path, work: Option<Arc<Work>>) -> Result<Self, OpenError> {
        let path = state_dir.join(FILE_NAME);
        let sqlite = |error| OpenError::Sqlite(path.clone(), error);
        std::fs::create_dir_all(state_dir).map_err(|error| OpenError::Io(path.clone(), error))?;
        let mut connection = Connection::open(&path).map_err(sqlite)?;
        if let Some(work) = &work {
            work.count(&mut connection).map_err(sqlite)?;
        }
        configure(&connection).map_err(sqlite)?;
        if let Err(mismatch) = check(&connection).map_err(sqlite)? {
            return Err(OpenError::Mismatch(path, mismatch));
        }
        ensure_tern_columns(&connection).map_err(sqlite)?;
        refresh_statistics(&connection).map_err(sqlite)?;
        Ok(Self {
            path,
            connection: Mutex::new(connection),
            readers: Mutex::new(Vec::new()),
            changes: tokio::sync::watch::Sender::new(0),
            undefined: Mutex::new(BTreeMap::new()),
            work,
        })
    }

    /// What its connections have done, or `None` unless a benchmark asked for it (`work`).
    pub fn work(&self) -> Option<&Arc<Work>> {
        self.work.as_ref()
    }

    /// Wakes when a write commits; the value counts commits.
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// Notes the keys an event written in this process carried as `undefined`, which a live
    /// subscription sends as `null` (`threads::decide::Event::undefined`).
    pub fn note_undefined(&self, sequence: i64, keys: Vec<&'static str>) {
        let Ok(mut undefined) = self.undefined.lock() else {
            tracing::error!(
                "Cannot record event keys. Restart the server to restore live event metadata."
            );
            return;
        };
        undefined.insert(sequence, keys);
        while undefined.len() > KEPT_UNDEFINED {
            undefined.pop_first();
        }
    }

    /// The keys [`note_undefined`](Self::note_undefined) noted for an event.
    pub fn undefined_keys(&self, sequence: i64) -> Option<Vec<&'static str>> {
        let Ok(undefined) = self.undefined.lock() else {
            tracing::error!(
                "Cannot read event keys. Restart the server to restore live event metadata."
            );
            return None;
        };
        undefined.get(&sequence).cloned()
    }

    /// Runs `read` in one read transaction on a query-only connection of
    /// its own, so a long read blocks no write. It blocks, so call it off
    /// the async threads.
    pub fn snapshot<T, E: From<rusqlite::Error>>(
        &self,
        read: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let reader = self.readers.lock().map_err(|_| lock_error())?.pop();
        let mut reader = match reader {
            Some(reader) => reader,
            None => {
                let mut reader = Connection::open(&self.path)?;
                reader.busy_timeout(BUSY_TIMEOUT)?;
                reader.pragma_update(None, "query_only", true)?;
                // Counted from here: how many readers there are depends on what else reads.
                if let Some(work) = &self.work {
                    work.count(&mut reader)?;
                }
                reader
            }
        };
        let value = {
            let transaction = reader.transaction_with_behavior(TransactionBehavior::Deferred)?;
            let value = read(&transaction)?;
            transaction.commit()?;
            value
        };
        let mut readers = self.readers.lock().map_err(|_| lock_error())?;
        if readers.len() < KEPT_READERS {
            readers.push(reader);
        }
        Ok(value)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Runs `write` in one immediate transaction, committed when it returns
    /// `Ok` and rolled back otherwise, a panic included ([`transact`]). It
    /// blocks, so call it off the async threads.
    pub fn write<T, E: From<rusqlite::Error>>(
        &self,
        write: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let connection = self.connection.lock().map_err(|_| lock_error())?;
        let value = transact(connection, TransactionBehavior::Immediate, write)?;
        self.changes.send_modify(|count| *count += 1);
        Ok(value)
    }

    /// Runs `read` in one read transaction.
    pub fn read<T, E: From<rusqlite::Error>>(
        &self,
        read: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let connection = self.connection.lock().map_err(|_| lock_error())?;
        transact(connection, TransactionBehavior::Deferred, read)
    }
}

impl Source for Database {
    /// A read on a query-only connection ([`Database::snapshot`]).
    fn view<T>(
        &self,
        read: impl FnOnce(&Snapshot<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, ReadError> {
        self.snapshot(|transaction| Ok(read(&Snapshot::owned(transaction))?))
    }
}

/// Upstream's pragmas, in its order. A file with no tables yet gets
/// incremental vacuum and the recorded schema.
fn configure(connection: &Connection) -> rusqlite::Result<()> {
    connection.busy_timeout(BUSY_TIMEOUT)?;
    connection.pragma_update(None, "foreign_keys", true)?;
    let tables: i64 = connection.query_row(
        "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table'",
        [],
        |row| row.get(0),
    )?;
    let empty = tables == 0;
    if empty {
        connection.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
    }
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "checkpoint_fullfsync", true)?;
    connection.pragma_update(None, "temp_store", "MEMORY")?;
    connection.pragma_update(None, "journal_size_limit", WAL_SIZE_LIMIT_BYTES)?;
    if empty {
        connection.execute_batch(&format!("BEGIN IMMEDIATE;\n{SCHEMA}\nCOMMIT;"))?;
    }
    Ok(())
}

fn check(connection: &Connection) -> rusqlite::Result<Result<(), Mismatch>> {
    connection.execute_batch("BEGIN DEFERRED;")?;
    let result = baseline::check(connection);
    connection.execute_batch("COMMIT;")?;
    result
}

/// tern's additions, installed after the baseline check so its recorded ledger stays intact: a
/// project's defaults, a workflow step's checkpoint (`server-scheduled`'s `workflows::store`),
/// what a workflow's schedule starts and when (`workflows::triggers`), the agents a person gave a
/// run's steps (`workflows::agents`), the definition a run keeps (`workflows::definitions`), the
/// title a person gave a run and when they pinned it, and the turns after which a step's agent
/// waited for its background work (`workflows::store`).
const TERN_COLUMNS: [(&str, &str); 9] = [
    ("projection_projects", "tern_fallback_model_selection_json"),
    ("projection_projects", "tern_default_runtime_mode"),
    ("workflow_steps", "tern_checkpoint_json"),
    ("workflow_triggers", "tern_trigger_json"),
    ("workflow_runs", "tern_agents_json"),
    ("workflow_runs", "tern_definition_json"),
    ("workflow_runs", "tern_title"),
    ("workflow_runs", "tern_pinned_at"),
    ("workflow_steps", "tern_waits_json"),
];

fn ensure_tern_columns(connection: &Connection) -> rusqlite::Result<()> {
    let transaction = Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
    for (table, column) in TERN_COLUMNS {
        let exists: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            [table, column],
            |row| row.get(0),
        )?;
        if !exists {
            transaction.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT"), [])?;
        }
    }
    transaction.commit()
}

/// Upstream drops collected statistics at every start, so the planner uses
/// indexes by default.
fn refresh_statistics(connection: &Connection) -> rusqlite::Result<()> {
    let has_statistics = connection
        .query_row(
            "SELECT 1 FROM sqlite_schema WHERE name = 'sqlite_stat1'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if has_statistics {
        connection.execute_batch("DELETE FROM sqlite_stat1; ANALYZE sqlite_schema;")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work::awaited;

    #[test]
    fn a_new_folder_gets_the_baseline_schema_with_upstreams_pragmas() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        let (mode, vacuum, keys): (String, i64, i64) = db
            .read(|tx| {
                Ok::<_, rusqlite::Error>((
                    tx.query_row("PRAGMA journal_mode", [], |row| row.get(0))?,
                    tx.query_row("PRAGMA auto_vacuum", [], |row| row.get(0))?,
                    tx.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?,
                ))
            })
            .unwrap();
        assert_eq!((mode.as_str(), vacuum, keys), ("wal", 2, 1));
        drop(db);
        // Opening it again checks the ledger it was given.
        assert!(Database::open(dir.path()).is_ok());
    }

    #[test]
    fn a_file_off_the_baseline_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        drop(Database::open(dir.path()).unwrap());
        let connection = Connection::open(dir.path().join(FILE_NAME)).unwrap();
        connection
            .execute(
                "INSERT INTO effect_sql_migrations (migration_id, name) VALUES (9999, 'Future')",
                [],
            )
            .unwrap();
        drop(connection);
        assert!(matches!(
            Database::open(dir.path()),
            Err(OpenError::Mismatch(_, Mismatch::Ledger { .. }))
        ));
    }

    /// A file at the baseline, given the tern columns of `installed` as an older tern did, with
    /// a project, a scheduled task with its run history, and a workflow run with a step.
    fn older_database(dir: &Path, installed: &[(&str, &str)]) {
        let connection = Connection::open(dir.join(FILE_NAME)).unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        for (table, column) in installed {
            connection
                .execute(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT"), [])
                .unwrap();
        }
        connection
            .execute_batch(
                "INSERT INTO projection_projects \
             (project_id, title, workspace_root, created_at, updated_at, scripts_json, \
              default_model_selection_json, default_thread_env_mode) \
             VALUES ('existing', 'Project', '/scratch/project', 'now', 'now', '[]', \
                     '{\"instanceId\":\"codex\",\"model\":\"existing-model\"}', 'worktree'); \
             INSERT INTO scheduled_tasks \
             (task_id, title, prompt, enabled, schedule_json, project_id, \
              workspace_strategy_json, model_selection_json, runtime_mode, interaction_mode, \
              created_by, creation_source, created_at, updated_at, next_run_at, last_run_at, \
              last_run_status, last_run_error, run_count) \
             VALUES ('task', 'Daily', 'Summarize', 1, '{\"type\":\"interval\"}', 'existing', \
                     '{}', '{}', 'full-access', 'default', 'user', 'web', 'then', 'then', \
                     'later', 'earlier', 'failed', 'Run was interrupted.', 3); \
             INSERT INTO workflow_runs (run_id, workflow, version, engine_tag, idempotency_key, \
              title, status, input_json, started_at, updated_at) \
             VALUES ('run', 'review', 1, 'tern', 'k', 'Review', 'waiting', '{}', 'then', 'then'); \
             INSERT INTO workflow_steps (run_id, name, kind, status, attempts, started_at) \
             VALUES ('run', 'ask', 'agent', 'completed', 2, 'then'); \
             INSERT INTO workflow_triggers (trigger_id, next_at) VALUES ('nightly/0', 'soon');",
            )
            .unwrap();
    }

    #[test]
    fn tern_columns_are_added_to_older_files_and_keep_their_data() {
        // A file from before tern's columns, one from before the workflow checkpoint, one from
        // before workflow schedules, one from before a run's steps could take other agents, one
        // from before a run kept a definition, one from before a run could be renamed, and one
        // from before a step kept when its agent waited.
        for installed in [
            &TERN_COLUMNS[..0],
            &TERN_COLUMNS[..2],
            &TERN_COLUMNS[..3],
            &TERN_COLUMNS[..4],
            &TERN_COLUMNS[..5],
            &TERN_COLUMNS[..6],
            &TERN_COLUMNS[..8],
        ] {
            let dir = tempfile::tempdir().unwrap();
            older_database(dir.path(), installed);
            // The second open finds every column already there.
            for _ in 0..2 {
                let db = Database::open(dir.path()).unwrap();
                let kept = db
                    .read(|tx| {
                        tx.query_row(
                            "SELECT p.default_model_selection_json, p.default_thread_env_mode, \
                             p.tern_fallback_model_selection_json, p.tern_default_runtime_mode, \
                             t.last_run_status, t.last_run_error, t.run_count, t.next_run_at, \
                             s.status, s.attempts, s.tern_checkpoint_json, \
                             g.next_at, g.tern_trigger_json, r.status, r.tern_agents_json, \
                             r.tern_definition_json, r.title, r.tern_title, r.tern_pinned_at \
                             FROM projection_projects p, scheduled_tasks t, workflow_steps s, \
                               workflow_triggers g, workflow_runs r \
                             WHERE p.project_id = 'existing' AND t.task_id = 'task' \
                               AND s.run_id = 'run' AND g.trigger_id = 'nightly/0' \
                               AND r.run_id = s.run_id",
                            [],
                            |row| {
                                Ok(format!(
                                    "{} {} {:?} {:?} {} {} {} {} {} {} {:?} {} {:?} {} {:?} {:?} {} {:?} {:?}",
                                    row.get::<_, String>(0)?,
                                    row.get::<_, String>(1)?,
                                    row.get::<_, Option<String>>(2)?,
                                    row.get::<_, Option<String>>(3)?,
                                    row.get::<_, String>(4)?,
                                    row.get::<_, String>(5)?,
                                    row.get::<_, i64>(6)?,
                                    row.get::<_, String>(7)?,
                                    row.get::<_, String>(8)?,
                                    row.get::<_, i64>(9)?,
                                    row.get::<_, Option<String>>(10)?,
                                    row.get::<_, String>(11)?,
                                    row.get::<_, Option<String>>(12)?,
                                    row.get::<_, String>(13)?,
                                    row.get::<_, Option<String>>(14)?,
                                    row.get::<_, Option<String>>(15)?,
                                    row.get::<_, String>(16)?,
                                    row.get::<_, Option<String>>(17)?,
                                    row.get::<_, Option<String>>(18)?,
                                ))
                            },
                        )
                    })
                    .unwrap();
                assert_eq!(
                    kept,
                    r#"{"instanceId":"codex","model":"existing-model"} worktree None None failed Run was interrupted. 3 later completed 2 None soon None waiting None None Review None None"#
                );
            }
        }
    }

    #[test]
    fn a_failed_write_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        let failed: Result<(), rusqlite::Error> = db.write(|tx| {
            tx.execute(
                "INSERT INTO orchestration_v2_projection_metadata \
                 (projection_name, schema_version, last_sequence, updated_at) \
                 VALUES ('test', 1, 0, 'now')",
                [],
            )?;
            Err(rusqlite::Error::QueryReturnedNoRows)
        });
        assert!(failed.is_err());
        let count: i64 = db
            .read(|tx| {
                tx.query_row(
                    "SELECT COUNT(*) FROM orchestration_v2_projection_metadata \
                     WHERE projection_name = 'test'",
                    [],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn a_panicking_writer_rolls_back_and_the_next_write_goes_through() {
        // One panic while a message was handed to an agent failed every later command of every
        // thread until the server restarted, as it left the connection's lock poisoned.
        let dir = tempfile::tempdir().unwrap();
        let db = std::sync::Arc::new(Database::open(dir.path()).unwrap());
        db.write(|tx| tx.execute_batch("CREATE TABLE sample(n); INSERT INTO sample VALUES(7)"))
            .unwrap();
        let changes = db.changes();
        let writer = db.clone();
        assert!(
            std::thread::spawn(move || {
                let _: rusqlite::Result<()> = writer.write(|tx| {
                    tx.execute("UPDATE sample SET n=8", []).unwrap();
                    panic!("interrupt transaction")
                });
            })
            .join()
            .is_err()
        );
        assert!(!changes.has_changed().unwrap());
        let stored = || -> i64 {
            db.read(|tx| tx.query_row("SELECT n FROM sample", [], |row| row.get(0)))
                .unwrap()
        };
        assert_eq!(stored(), 7);
        let reader = db.clone();
        assert!(
            std::thread::spawn(move || {
                let _: rusqlite::Result<()> = reader.read(|_| panic!("interrupt read"));
            })
            .join()
            .is_err()
        );
        db.write(|tx| tx.execute("UPDATE sample SET n=9", []))
            .unwrap();
        assert_eq!(stored(), 9);
    }

    #[test]
    fn a_poisoned_connection_is_not_used_again() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        std::thread::scope(|scope| {
            assert!(
                scope
                    .spawn(|| {
                        let _connection = db.connection.lock().unwrap();
                        panic!("interrupt the connection")
                    })
                    .join()
                    .is_err()
            );
        });
        let refused = db.read(|tx| tx.execute_batch("SELECT 1")).unwrap_err();
        assert!(refused.to_string().contains("Restart"));
        assert!(db.write(|tx| tx.execute_batch("SELECT 1")).is_err());
    }

    #[test]
    fn reads_at_once_on_several_connections_are_all_counted_beside_the_servers_own() {
        /// The statements awaited, their steps and the server's own statements so far.
        fn counts(db: &Database) -> [u64; 3] {
            let text = db.work().unwrap().to_string();
            let numbers: Vec<u64> = text.split(' ').map(|n| n.parse().unwrap()).collect();
            numbers.try_into().unwrap()
        }

        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_counting(dir.path(), Some(Arc::default())).unwrap();
        let read = |tx: &Transaction<'_>| {
            tx.prepare_cached("SELECT COUNT(*) FROM sqlite_schema")?
                .query_row([], |row| row.get::<_, i64>(0))
        };
        let start = counts(&db);
        awaited(|| db.snapshot(read)).unwrap();
        let one = counts(&db);
        // The read with the begin and the end of its transaction, and not what a new connection
        // is set up with.
        assert_eq!((one[0] - start[0], one[2] - start[2]), (3, 0));

        // Each of the readers waits for the others inside its transaction, so none shares one.
        let together = std::sync::Barrier::new(KEPT_READERS + 1);
        std::thread::scope(|scope| {
            for _ in 0..KEPT_READERS {
                scope.spawn(|| {
                    awaited(|| {
                        db.snapshot(|tx| {
                            together.wait();
                            read(tx)
                        })
                    })
                    .unwrap();
                });
            }
            db.write(|tx| {
                together.wait();
                read(tx)
            })
            .unwrap();
        });
        let all = counts(&db);
        let readers = KEPT_READERS as u64;
        assert_eq!(all[0] - one[0], readers * (one[0] - start[0]));
        assert_eq!(all[1] - one[1], readers * (one[1] - start[1]));
        assert_eq!(all[2] - one[2], 3);
    }

    #[test]
    fn a_database_counts_nothing_unless_it_is_asked_to() {
        assert!(std::env::var_os("TERN_DATABASE_WORK").is_none());
        let dir = tempfile::tempdir().unwrap();
        assert!(Database::open(dir.path()).unwrap().work().is_none());
    }

    #[test]
    fn poisoned_caches_never_return_partial_entries() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        std::thread::scope(|scope| {
            assert!(
                scope
                    .spawn(|| {
                        let _guard = db.readers.lock().unwrap();
                        db.undefined.lock().unwrap().insert(1, vec!["partial"]);
                        let _keys = db.undefined.lock().unwrap();
                        panic!("interrupt caches")
                    })
                    .join()
                    .is_err()
            );
        });
        assert!(db.snapshot(|tx| tx.execute_batch("SELECT 1")).is_err());
        db.note_undefined(2, vec!["new"]);
        assert_eq!(db.undefined_keys(1), None);
        assert_eq!(db.undefined_keys(2), None);
    }
}
