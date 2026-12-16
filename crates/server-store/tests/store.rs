#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The baseline check own mode opens a database with, against databases built
//! from the schema recorded from a scratch upstream
//! (`src/baseline/statev2-baseline.sql`).

use rusqlite::Connection;
use tern_server_store::Mismatch;
use tern_server_store::baseline;

const BASELINE: &str = include_str!("../src/baseline/statev2-baseline.sql");

/// A new database at the baseline.
fn database() -> rusqlite::Result<Connection> {
    let connection = Connection::open_in_memory()?;
    connection.execute_batch(BASELINE)?;
    Ok(connection)
}

#[test]
fn takes_a_database_at_the_baseline() {
    assert_eq!(baseline::check(&database().unwrap()).unwrap(), Ok(()));
}

#[test]
fn refuses_a_ledger_other_than_the_baseline() {
    for (edit, head) in [
        (
            "INSERT INTO effect_sql_migrations (migration_id, name) VALUES (121, 'Newer')",
            (121, "Newer"),
        ),
        (
            "DELETE FROM effect_sql_migrations WHERE migration_id = 120",
            (119, "WorkflowRunSubject"),
        ),
        (
            "UPDATE effect_sql_migrations SET name = 'ForkOnly' WHERE migration_id = 120",
            (120, "ForkOnly"),
        ),
    ] {
        let database = database().unwrap();
        database.execute(edit, []).unwrap();
        assert_eq!(
            baseline::check(&database).unwrap(),
            Err(Mismatch::Ledger {
                head: Some((head.0, head.1.to_owned()))
            }),
            "{edit}"
        );
    }
    let empty = Connection::open_in_memory().unwrap();
    assert_eq!(
        baseline::check(&empty).unwrap(),
        Err(Mismatch::Ledger { head: None })
    );
}

#[test]
fn takes_projections_at_a_version_it_knows() {
    for (version, expected) in [
        // A new database, before its first event is committed.
        (Some(1), Ok(())),
        (Some(2), Ok(())),
        (Some(3), Err(Mismatch::ProjectionVersion(Some(3)))),
        (None, Err(Mismatch::ProjectionVersion(None))),
    ] {
        let database = database().unwrap();
        match version {
            Some(version) => database.execute(
                "UPDATE orchestration_v2_projection_metadata SET schema_version = ?1 \
                 WHERE projection_name = 'thread-projections'",
                [version],
            ),
            None => database.execute(
                "DELETE FROM orchestration_v2_projection_metadata \
                 WHERE projection_name = 'thread-projections'",
                [],
            ),
        }
        .unwrap();
        assert_eq!(baseline::check(&database).unwrap(), expected, "{version:?}");
    }
}
