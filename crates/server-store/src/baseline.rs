//! The schema own mode's database holds: upstream's at `UPSTREAM_REF`.
//!
//! Rust reads and writes upstream's tables as they are, so it opens a file
//! only while the file's migration ledger is the baseline's and its
//! projections were written by a projection version Rust knows. `ledger.txt` is recorded from
//! a scratch upstream by `scripts/record-store-baseline.py`.

use std::fmt;

use rusqlite::{Connection, OptionalExtension};

const LEDGER: &str = include_str!("ledger.txt");

/// `ORCHESTRATION_V2_PROJECTION_SCHEMA_VERSION` in upstream's
/// `orchestration-v2/ProjectionStore.ts`.
pub const PROJECTION_SCHEMA_VERSION: i64 = 2;

/// `ORCHESTRATION_V2_PROJECTION_SCHEMA_VERSION`, which every shell snapshot names.
pub const SCHEMA_VERSION: i64 = 2;

/// The version of upstream's server package (`apps/server/package.json`) at the baseline,
/// which own mode reports as its own since it speaks that server's protocol. The baseline
/// bump PR updates it.
pub const SERVER_VERSION: &str = "0.1.13";

/// The migrations at the baseline, by id, as `effect_sql_migrations` records
/// them.
pub fn ledger() -> impl Iterator<Item = (i64, &'static str)> {
    LEDGER.lines().map(|line| {
        #[expect(
            clippy::expect_used,
            reason = "the bundled ledger test verifies every line has a space and a name"
        )]
        let (id, name) = line
            .split_once(' ')
            .expect("ledger.txt has `<id> <name>` lines");
        #[expect(
            clippy::expect_used,
            reason = "the bundled ledger test verifies every ID parses as i64"
        )]
        let id = id.parse().expect("ledger.txt ids are numbers");
        (id, name)
    })
}

/// Why a file is not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mismatch {
    /// The file's migration ledger is not the baseline's: an older or newer
    /// upstream migrated it, or a fork with migrations of its own. `head` is
    /// the file's last migration.
    Ledger { head: Option<(i64, String)> },
    /// The projections carry no version, or one newer than tern knows.
    ProjectionVersion(Option<i64>),
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ledger { head } => {
                #[expect(
                    clippy::expect_used,
                    reason = "the bundled ledger test verifies there is at least one valid entry"
                )]
                let (id, name) = ledger().last().expect("the ledger is not empty");
                match head {
                    Some((head, head_name)) => write!(
                        f,
                        "its migrations end at {head} {head_name}, tern's baseline at {id} {name}"
                    ),
                    None => write!(
                        f,
                        "it has no migrations, tern's baseline ends at {id} {name}"
                    ),
                }
            }
            Self::ProjectionVersion(Some(version)) => write!(
                f,
                "its projections are version {version}, tern knows up to {PROJECTION_SCHEMA_VERSION}"
            ),
            Self::ProjectionVersion(None) => write!(f, "its projections carry no version"),
        }
    }
}

/// Checks the file against the baseline. Run it inside a read transaction,
/// so the check and the reads after it see the same schema.
pub fn check(connection: &Connection) -> rusqlite::Result<Result<(), Mismatch>> {
    let has_ledger = connection
        .query_row(
            "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'effect_sql_migrations'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !has_ledger {
        return Ok(Err(Mismatch::Ledger { head: None }));
    }
    let mut statement = connection
        .prepare("SELECT migration_id, name FROM effect_sql_migrations ORDER BY migration_id")?;
    let recorded = statement
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let matches = recorded.len() == ledger().count()
        && recorded
            .iter()
            .zip(ledger())
            .all(|((id, name), (baseline_id, baseline_name))| {
                *id == baseline_id && name == baseline_name
            });
    if !matches {
        return Ok(Err(Mismatch::Ledger {
            head: recorded.last().cloned(),
        }));
    }
    // A new database records version 1 until upstream commits its first
    // event (`Migrations/OrchestrationV2/Foundation.ts`), and upstream at the
    // baseline reads rows written at either version, so Rust does too.
    let version: Option<i64> = connection
        .query_row(
            "SELECT schema_version FROM orchestration_v2_projection_metadata \
             WHERE projection_name = 'thread-projections'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match version {
        Some(version) if (1..=PROJECTION_SCHEMA_VERSION).contains(&version) => Ok(()),
        other => Err(Mismatch::ProjectionVersion(other)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_ledger_has_valid_ordered_entries() {
        let expected: Vec<_> = include_str!("ledger.txt")
            .lines()
            .enumerate()
            .map(|(index, line)| {
                let mut fields = line.splitn(2, ' ');
                let id = fields.next().unwrap().parse::<i64>();
                assert!(id.is_ok(), "invalid migration ID on line {}", index + 1);
                let name = fields.next().expect("bundled entry has a name field");
                assert!(
                    !name.trim().is_empty(),
                    "missing name on line {}",
                    index + 1
                );
                (id.unwrap(), name)
            })
            .collect();

        assert!(!expected.is_empty());
        assert!(expected.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert_eq!(ledger().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn check_accepts_the_recorded_baseline_at_both_projection_versions() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("baseline/statev2-baseline.sql"))
            .unwrap();

        assert_eq!(check(&db).unwrap(), Ok(()));

        db.execute(
            "UPDATE orchestration_v2_projection_metadata SET schema_version = 2",
            [],
        )
        .unwrap();
        assert_eq!(check(&db).unwrap(), Ok(()));
    }

    #[test]
    fn check_rejects_missing_and_mismatched_migrations() {
        let db = Connection::open_in_memory().unwrap();
        let missing = check(&db).unwrap().unwrap_err();
        assert_eq!(missing, Mismatch::Ledger { head: None });
        assert_eq!(
            missing.to_string(),
            "it has no migrations, tern's baseline ends at 120 PeerLinkReachabilityErrors"
        );

        db.execute_batch(include_str!("baseline/statev2-baseline.sql"))
            .unwrap();
        db.execute(
            "UPDATE effect_sql_migrations SET name = 'DifferentMigration' WHERE migration_id = 1",
            [],
        )
        .unwrap();
        let different = check(&db).unwrap().unwrap_err();
        assert_eq!(
            different,
            Mismatch::Ledger {
                head: Some((120, "PeerLinkReachabilityErrors".into()))
            }
        );
        assert_eq!(
            different.to_string(),
            "its migrations end at 120 PeerLinkReachabilityErrors, tern's baseline at 120 PeerLinkReachabilityErrors"
        );

        db.execute(
            "UPDATE effect_sql_migrations SET name = X'FF' WHERE migration_id = 1",
            [],
        )
        .unwrap();
        assert!(matches!(
            check(&db),
            Err(rusqlite::Error::InvalidColumnType(
                1,
                _,
                rusqlite::types::Type::Blob
            ))
        ));
    }

    #[test]
    fn check_reports_missing_and_unsupported_projection_versions() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("baseline/statev2-baseline.sql"))
            .unwrap();
        db.execute(
            "UPDATE orchestration_v2_projection_metadata SET schema_version = 3",
            [],
        )
        .unwrap();
        let unsupported = check(&db).unwrap().unwrap_err();
        assert_eq!(unsupported, Mismatch::ProjectionVersion(Some(3)));
        assert_eq!(
            unsupported.to_string(),
            "its projections are version 3, tern knows up to 2"
        );

        db.execute("DELETE FROM orchestration_v2_projection_metadata", [])
            .unwrap();
        let missing = check(&db).unwrap().unwrap_err();
        assert_eq!(missing, Mismatch::ProjectionVersion(None));
        assert_eq!(missing.to_string(), "its projections carry no version");
    }
}
