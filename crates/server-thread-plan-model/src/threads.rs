//! Thread decisions: what a command decides (`plan`), what each thread command does to a thread
//! from the state read for it (`decide`, with the records it reads in `work`), what the queue
//! commands decide (`control`), what the pull request watch and link commands decide and which
//! queued wakes stay current (`watches`), how a linked pull request's snapshot follows its host
//! and what the pull request sync and watches decide of the links they read
//! (`pull_request_snapshot`, `pull_request_sync`, `pull_request_watch`), when the watches ask the
//! host again (`pull_request_cadence`), and the palette visit a
//! thread open records (`opens`).

pub mod continuations;
pub mod control;
pub mod decide;
pub mod opens;
pub mod plan;
pub mod pull_request_cadence;
pub mod pull_request_snapshot;
pub mod pull_request_sync;
pub mod pull_request_watch;
pub mod watches;
pub mod work;
