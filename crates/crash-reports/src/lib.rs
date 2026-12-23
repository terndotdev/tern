//! Reports of the runs of tern that ended unexpectedly, kept on this computer
//! and sent nowhere (docs/crash-reports.md).
//!
//! While tern runs, a [`Session`] keeps a marker file in the reports' folder
//! with what the run looks like, and its panic hook writes down each panic.
//! A run that ends as it should takes both away. The next launch turns what an
//! earlier run left into a [`Report`], and shows the ones nobody read yet.
//!
//! Everything is told where to read and write: this crate never looks up the
//! home folder or tern's own.

mod memory;
mod panics;
mod quit_signals;
mod redact;
mod report;
mod screen;
mod session;
mod store;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use panics::Panic;
pub use redact::Redactor;
pub use report::{Cause, Report, Run};
pub use screen::{Page, Screen};
pub use session::{Build, Session};
pub use store::{mark_read, unread};
