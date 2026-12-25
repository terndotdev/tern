//! The read model: the orchestration reads ported from upstream, which own mode serves over its
//! database: the shell stream and its thread and project rows (`shell`), thread search
//! (`search`), turn items (`turn_item`), repository identities and the project enrichment that
//! keeps them (`identity`, `enrich`); the threads agents started, as graphs (`coordination`,
//! tern's own); the shell's RPCs over them (`shell_reads`); a thread's
//! reads (`reads`); the V1 transcript import those reads ensure first (`legacy`); a message's composer
//! context as it is stored and as the provider reads it (`composer_context`); and the thread
//! row the writers read and write (`thread`).
//!
//! Each read answers only where it answers exactly as upstream would, and says why it cannot
//! otherwise, so own mode refuses with upstream's error for the method and a cause that names
//! what is not ported.

pub mod coordination;
pub mod enrich;
pub mod identity;
pub mod legacy;
pub mod limit_recovery;
pub mod reads;
pub mod search;
pub mod shell;
pub mod shell_reads;
pub mod thread;
pub mod turn_item;

pub use tern_server_projection_model::composer_context;
