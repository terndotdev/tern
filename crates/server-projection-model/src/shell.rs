//! The shell's read model, apart from the tables it is read from: a shell row turned into the
//! thread shell (`thread`, over `rows`) and a read's rows into the shells it answers with
//! (`threads`), a project's row turned into its shell (`project`), the schemas their values are
//! checked with (`schemas`), the tools a tern thread names (`tools`), what the shell stream reads,
//! resumes and stops for (`stream`), the items it sends for the application events it follows
//! (`items`, over `events`), and how own mode answers what it cannot read (`answers`).

pub mod answers;
pub mod events;
pub mod items;
pub mod project;
pub mod rows;
pub mod schemas;
pub mod stream;
pub mod thread;
pub mod threads;
pub mod tools;

/// `ORCHESTRATION_V2_PROJECTION_SCHEMA_VERSION`, which every shell snapshot names.
/// `tern-server-projection` checks at compile time that it is `tern-server-store`'s
/// `baseline::SCHEMA_VERSION`.
pub const SCHEMA_VERSION: i64 = 2;
