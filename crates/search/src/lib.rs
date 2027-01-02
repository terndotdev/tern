//! Search: the command palette's ranking of commands, threads and projects,
//! the text search of the files in the folder of the thread on screen, and
//! search's text (`text`).
//! The file picker's matching stays in `tern_core::file_picker`, as the
//! composer's `@` menu finds files with it too.

pub mod palette;
pub mod project_search;
#[cfg(feature = "testing")]
pub mod testing;
pub mod text;
