//! Scheduled tasks: their schedules in plain words, when they run next, the
//! schedule a form describes, and the calls that change a task.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod schedule;
pub mod server;
#[cfg(feature = "testing")]
pub mod testing;
