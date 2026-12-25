//! Scheduled tasks: their schedules in plain words, when they run next, the
//! schedule a form describes, and the calls that change a task. Workflow runs:
//! what a server said of them, and what the user asks of them. And the threads
//! agents started, which the Workflows page lists among the runs.

pub mod coordination;
pub mod entries;
pub mod schedule;
pub mod server;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod workflows;
