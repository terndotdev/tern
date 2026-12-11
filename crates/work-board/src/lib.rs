//! The work board at the top of the sidebar: where each thread of the
//! project on screen stands (`work`), and the queue of work to come, which
//! the coordinating thread writes to a file (`queue`). It knows nothing
//! about the UI.

pub mod issues;
pub mod queue;
#[cfg(any(test, feature = "testing", debug_assertions))]
pub mod testing;
pub mod work;
