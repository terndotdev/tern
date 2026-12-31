//! What tern-server keeps on disk: own mode's database (`db`) and how the ported reads see it, a
//! [`Snapshot`] of one read transaction taken from a [`Source`]; the schema the database must
//! hold (`baseline`); its maintenance in the background
//! (`maintenance`, with the purge of swept and deleted threads, `purge`); what the benchmarks count
//! of it (`work`); and the files beside
//! it: the secret store (`secrets`) and the settings file (`settings`, `settings_secrets`), with
//! the secret references its credentials can name (`secret_reference`), and the locks several
//! processes take on them (`file_lock`).

pub mod baseline;
pub mod db;
pub mod file_lock;
pub mod maintenance;
pub mod purge;
pub mod secret_reference;
pub mod secrets;
pub mod settings;
pub mod work;
pub use tern_server_settings_secrets as settings_secrets;

use std::ops::Deref;
use std::sync::Arc;

use rusqlite::Connection;

pub use baseline::Mismatch;

/// Why a read did not run.
#[derive(Debug)]
pub enum ReadError {
    Sqlite(rusqlite::Error),
}

impl From<rusqlite::Error> for ReadError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

/// A consistent view of the database: every query in one read sees the same
/// commit.
pub struct Snapshot<'a> {
    connection: &'a Connection,
}

impl<'a> Snapshot<'a> {
    /// A view through `connection`, inside a transaction its holder opened.
    pub fn owned(connection: &'a Connection) -> Self {
        Self { connection }
    }
}

impl Deref for Snapshot<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.connection
    }
}

/// Where a read that runs in one transaction gets its snapshot: own mode's
/// database (`own::db`), or a test's.
pub trait Source: Send + Sync + 'static {
    /// Runs `read` in one read transaction. It blocks, so call it off the async threads.
    fn view<T>(
        &self,
        read: impl FnOnce(&Snapshot<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, ReadError>;
}

impl<T: Source> Source for Arc<T> {
    fn view<U>(
        &self,
        read: impl FnOnce(&Snapshot<'_>) -> rusqlite::Result<U>,
    ) -> Result<U, ReadError> {
        T::view(self, read)
    }
}

/// How long the tests wait for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
#[cfg(test)]
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);
