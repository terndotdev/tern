//! A database file that recorded fixture rows are written to, read through the [`Source`] the
//! ported reads take, as own mode's database is.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use rusqlite::{Connection, types::Value as Sql};
use serde_json::Value;

use tern_server_store::db::{Database, FILE_NAME};
use tern_server_store::{ReadError, Snapshot, Source};

pub type Fixture<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A new database at the baseline under `dir`, and the connection that writes it.
pub fn create(dir: &Path) -> Fixture<(Reader, Connection)> {
    Database::open(dir)?;
    let path = dir.join(FILE_NAME);
    let writer = Connection::open(&path)?;
    writer.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    Ok((Reader(path), writer))
}

/// Reads the file, each read in one transaction.
pub struct Reader(pub PathBuf);

impl Source for Reader {
    fn view<T>(
        &self,
        read: impl FnOnce(&Snapshot<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, ReadError> {
        let connection = Connection::open(&self.0)?;
        let transaction = connection.unchecked_transaction()?;
        let value = read(&Snapshot::owned(&transaction))?;
        transaction.commit()?;
        Ok(value)
    }
}

/// [`Reader`] as a shell stream follows it: a commit reaches the stream once the test says so
/// ([`Live::committed`]).
#[derive(Clone)]
pub struct Live {
    reader: std::sync::Arc<Reader>,
    commits: std::sync::Arc<tokio::sync::watch::Sender<u64>>,
}

impl Live {
    pub fn new(path: PathBuf) -> Self {
        Self {
            reader: std::sync::Arc::new(Reader(path)),
            commits: std::sync::Arc::new(tokio::sync::watch::channel(0).0),
        }
    }

    /// Tells the streams following it that something was committed.
    pub fn committed(&self) {
        self.commits.send_modify(|count| *count += 1);
    }
}

impl Source for Live {
    fn view<T>(
        &self,
        read: impl FnOnce(&Snapshot<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, ReadError> {
        self.reader.view(read)
    }
}

impl tern_server_projection::shell::stream::Feed for Live {
    type Commits = tokio::sync::watch::Receiver<u64>;

    fn commits(&self) -> Self::Commits {
        self.commits.subscribe()
    }
}

/// Insert recorded rows in their original order so triggers see parent rows first.
pub fn insert(writer: &Connection, table: &str, rows: &Value) -> Fixture<()> {
    for row in rows.as_array().ok_or("expected an array of rows")? {
        let row = row.as_object().ok_or("expected a row object")?;
        let columns: Vec<&str> = row.keys().map(String::as_str).collect();
        let sql = format!(
            "INSERT INTO {table} ({}) VALUES ({})",
            columns.join(", "),
            vec!["?"; columns.len()].join(", ")
        );
        let values = row.values().map(sql_value).collect::<Fixture<Vec<_>>>()?;
        writer.execute(&sql, rusqlite::params_from_iter(values))?;
    }
    Ok(())
}

fn sql_value(value: &Value) -> Fixture<Sql> {
    Ok(match value {
        Value::Null => Sql::Null,
        Value::Number(n) => match n.as_i64() {
            Some(integer) => Sql::Integer(integer),
            None => Sql::Real(n.as_f64().ok_or("expected a real number")?),
        },
        Value::String(text) => Sql::Text(text.clone()),
        _ => return Err("expected a scalar column".into()),
    })
}
