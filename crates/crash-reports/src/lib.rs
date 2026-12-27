//! Reports of the runs of tern that ended unexpectedly, kept on this computer
//! and sent nowhere (docs/crash-reports.md).
//!
//! While tern runs, a [`Session`] keeps a marker file in the reports' folder
//! with what the run looks like. Its panic hook writes down each panic, and
//! its signal or exception handler a crash of native code. A run that ends as
//! it should takes them all away. The next launch turns what an earlier run
//! left into a [`Report`], and shows the ones nobody read yet, with what the
//! system itself wrote about the crash ([`SystemReports`]).
//!
//! Everything is told where to read and write: this crate never looks up the
//! home folder or tern's own.

mod issue;
mod memory;
mod native;
mod panics;
mod quit_signals;
mod redact;
mod report;
mod screen;
mod session;
mod store;
mod system_reports;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use native::Crash;
pub use panics::Panic;
pub use redact::Redactor;
pub use report::{Cause, Report, Run};
pub use screen::{Page, Screen};
pub use session::{Build, Session};
pub use store::{complete, mark_read, unread};
pub use system_reports::{SystemReport, SystemReports};
