//! The work board: the open GitHub issues of the project on screen and its
//! open pull requests, each with the thread working on it (`issues`,
//! `pulls`, read as `read` says), where that thread stands (`work`), the
//! counts over them (`summary`), and where the board shows (`spot`). It
//! knows nothing about the UI.

pub mod issues;
pub mod pulls;
pub mod read;
pub mod spot;
pub mod summary;
#[cfg(any(test, feature = "testing", debug_assertions))]
pub mod testing;
pub mod work;
