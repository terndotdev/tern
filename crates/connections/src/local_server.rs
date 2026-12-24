//! The server on this Mac: the `tern-server` tern runs on its own folder
//! (`crate::front`), how tern keeps it among the servers it follows, and when
//! it starts it again.
//!
//! tern keeps this Mac's server under a loopback origin on [`home_port`],
//! as earlier versions saved the server they paired with on this Mac, so
//! that entry keeps its place. The server itself listens on a port the
//! system picks and gives tern a session each time it starts, so the token
//! saved for the entry is a placeholder that is never sent.

use std::time::Duration;

/// The port this Mac's server is kept under when no earlier one named
/// another.
pub const DEFAULT_PORT: u16 = 3773;
/// The token saved for this Mac's server, which is never sent: tern dials
/// its server with the session it gives at each start.
pub const PLACEHOLDER_TOKEN: &str = "tern-server";

/// The port this Mac's server is kept under: the one an earlier version
/// saved it under, else [`DEFAULT_PORT`].
pub fn home_port(remembered: Option<u16>) -> u16 {
    remembered.unwrap_or(DEFAULT_PORT)
}

/// The origin this Mac's server is kept under.
pub fn home_origin(home_port: u16) -> String {
    format!("ws://127.0.0.1:{home_port}")
}

/// Whether an origin is a server on this Mac: the rule that lets tern reach
/// one without encryption.
pub use tern_core::transport::is_loopback;

/// How long a server that ran this long counts as having run well, so its
/// next crash starts the count again.
const STABLE_RUN: Duration = Duration::from_secs(60);
/// How many crashes in a row tern restarts the server after.
const MAX_RESTARTS: u32 = 5;
/// The wait before the first restart. Each next one waits twice as long.
const FIRST_RESTART_DELAY: Duration = Duration::from_secs(1);

/// When to start a server tern runs again after it exits on its own.
#[derive(Debug, Default)]
pub struct Restarts {
    /// Exits in a row, each soon after its start.
    crashes: u32,
}

impl Restarts {
    /// The wait before starting the server again after it exited, having run
    /// for `ran_for`, or `None` once it keeps crashing.
    pub fn after_exit(&mut self, ran_for: Duration) -> Option<Duration> {
        if ran_for >= STABLE_RUN {
            self.crashes = 0;
        }
        self.crashes += 1;
        (self.crashes <= MAX_RESTARTS).then(|| FIRST_RESTART_DELAY * (1 << (self.crashes - 1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crashing_server_is_restarted_less_often_then_left() {
        let mut restarts = Restarts::default();
        let quick = Duration::from_secs(2);
        let waits: Vec<_> = (0..6).map(|_| restarts.after_exit(quick)).collect();
        assert_eq!(
            waits,
            [
                Some(Duration::from_secs(1)),
                Some(Duration::from_secs(2)),
                Some(Duration::from_secs(4)),
                Some(Duration::from_secs(8)),
                Some(Duration::from_secs(16)),
                None,
            ]
        );
    }

    #[test]
    fn a_server_that_ran_well_starts_the_count_again() {
        let mut restarts = Restarts::default();
        for _ in 0..4 {
            restarts.after_exit(Duration::from_secs(1));
        }
        assert_eq!(
            restarts.after_exit(Duration::from_secs(600)),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn this_macs_server_keeps_the_port_an_earlier_version_saved_it_under() {
        assert_eq!(home_origin(home_port(None)), "ws://127.0.0.1:3773");
        assert_eq!(home_origin(home_port(Some(59527))), "ws://127.0.0.1:59527");
    }
}
