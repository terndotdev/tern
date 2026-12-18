//! Thread decisions: what a command decides (`plan`), what each thread command does to a thread
//! from the state read for it (`decide`, with the records it reads in `work`), what the queue
//! commands decide (`control`), what stopping and interrupting a thread's work decides (`stop`),
//! what answering a runtime request decides (`respond`), what automatic settlement decides
//! (`settlement`), what usage-limit recovery decides (`limit_recovery`), what the pull request
//! watch and link commands decide and which queued wakes stay current (`watches`), what the pull
//! request sync and watches decide of the links they read (`pull_request_sync`,
//! `pull_request_watch`), what a delegated task's progress, result and delivery decide
//! (`delegation`), what a thread launch and its workspace preparation decide of what they read
//! (`launch`, `workspace`), what the thread tools agents call decide of what they read
//! (`agents`), and the palette visit a thread open records (`opens`).

pub mod agents;
pub mod control;
pub mod decide;
pub mod delegation;
pub mod launch;
pub mod limit_recovery;
pub mod opens;
pub mod plan;
pub mod pull_request_sync;
pub mod pull_request_watch;
pub mod respond;
pub mod settlement;
pub mod stop;
pub mod watches;
pub mod work;
pub mod workspace;
