//! The work board: where each thread of the project on screen stands
//! (`work`), and the open GitHub issues of its repository, each with the
//! thread working on it (`issues`, read as `read` says), the counts over
//! them (`summary`), and where the board shows (`spot`). It knows nothing
//! about the UI.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod issues;
pub mod read;
pub mod spot;
pub mod summary;
#[cfg(any(test, feature = "testing", debug_assertions))]
pub mod testing;
pub mod work;
