//! The work board at the top of the sidebar: where each thread of the
//! project on screen stands (`work`), and the open GitHub issues of its
//! repository, each with the thread working on it (`issues`, read as
//! `read` says). It knows nothing about the UI.

pub mod issues;
pub mod read;
#[cfg(any(test, feature = "testing", debug_assertions))]
pub mod testing;
pub mod work;
