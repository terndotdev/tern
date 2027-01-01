//! When tern tells each server it is in use, and what it says.
//!
//! A server checks its providers again, and with them their usage limits,
//! only while a client it can see is in use. tern reports as T3 Code's web
//! client does (`upstream/apps/web/src/lib/backgroundActivityReporter.ts`):
//! every [`REPORT_INTERVAL`], soon after the window gains or loses focus or is
//! shown or hidden, and on the first input after a quiet spell.

use std::sync::OnceLock;
use std::time::Duration;

use crate::Instant;
use jiff::Timestamp;
use tern_protocol::activity::{AppState, BackgroundScope, ClientActivityReport, ClientKind};

/// How often a report goes out while connected, as upstream sends them.
pub const REPORT_INTERVAL: Duration = Duration::from_secs(25);
/// How long a report may take. Shorter than the interval, so one that never
/// answers cannot hold up the next.
pub const REPORT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long after a change a report waits, so a burst of changes sends one.
pub const REPORT_DEBOUNCE: Duration = Duration::from_millis(250);
/// How long the server keeps a report.
const LEASE_TTL: Duration = Duration::from_secs(45);
/// How long after the last input the window still counts as in use.
const RECENT_INTERACTION: Duration = LEASE_TTL;

/// What the window is doing, as the reports describe it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Presence {
    pub visible: bool,
    pub focused: bool,
    last_interaction: Instant,
}

impl Presence {
    /// A window that just opened, which counts as used now.
    pub fn new(visible: bool, focused: bool, now: Instant) -> Self {
        Self {
            visible,
            focused,
            last_interaction: now,
        }
    }

    /// Notes input at `now`. Returns whether it should be reported, which it
    /// should when the window had not been used for a while.
    pub fn interact(&mut self, now: Instant) -> bool {
        let was_recent = self.recently_interacted(now);
        self.last_interaction = now;
        !was_recent
    }

    fn recently_interacted(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_interaction) <= RECENT_INTERACTION
    }

    /// The report of this window as of `now`, which is `observed_at`.
    pub fn report(&self, now: Instant, observed_at: Timestamp) -> ClientActivityReport {
        ClientActivityReport {
            client_id: client_id().to_owned(),
            client_kind: ClientKind::DesktopRenderer,
            visible: self.visible,
            focused: self.focused,
            recently_interacted: self.recently_interacted(now),
            app_state: if self.visible {
                AppState::Active
            } else {
                AppState::Background
            },
            scopes: vec![BackgroundScope::ProviderStatus],
            ttl_ms: LEASE_TTL.as_millis() as u64,
            observed_at: observed_at.to_string(),
        }
    }
}

/// Names this run of tern to the servers. The server keeps one report per
/// client and connection, and a report lapses on its own, so a new name each
/// launch leaves nothing behind.
fn client_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| format!("tern-{}", uuid::Uuid::new_v4()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(presence: &Presence, now: Instant) -> ClientActivityReport {
        presence.report(now, Timestamp::UNIX_EPOCH)
    }

    #[test]
    fn a_new_window_counts_as_used() {
        let start = Instant::now();
        let presence = Presence::new(true, false, start);
        assert!(report(&presence, start).recently_interacted);
        assert!(report(&presence, start + RECENT_INTERACTION).recently_interacted);
    }

    #[test]
    fn use_lapses_after_the_lease() {
        let start = Instant::now();
        let presence = Presence::new(true, false, start);
        let later = start + RECENT_INTERACTION + Duration::from_secs(1);
        assert!(!report(&presence, later).recently_interacted);
    }

    #[test]
    fn only_input_after_a_quiet_spell_is_reported() {
        let start = Instant::now();
        let mut presence = Presence::new(true, false, start);
        assert!(!presence.interact(start + Duration::from_secs(10)));
        // Each input moves the spell along.
        assert!(!presence.interact(start + Duration::from_secs(50)));
        let quiet = start + Duration::from_secs(50) + RECENT_INTERACTION + Duration::from_secs(1);
        assert!(presence.interact(quiet));
        assert!(report(&presence, quiet).recently_interacted);
    }

    #[test]
    fn a_hidden_window_is_in_the_background() {
        let start = Instant::now();
        let shown = report(&Presence::new(true, true, start), start);
        let hidden = report(&Presence::new(false, false, start), start);
        assert_eq!(shown.app_state, AppState::Active);
        assert!(shown.visible && shown.focused);
        assert_eq!(hidden.app_state, AppState::Background);
        assert!(!hidden.visible && !hidden.focused);
    }

    #[test]
    fn reports_ask_for_provider_checks() {
        let start = Instant::now();
        let first = report(&Presence::new(true, true, start), start);
        let second = report(&Presence::new(false, false, start), start);
        assert_eq!(first.scopes, vec![BackgroundScope::ProviderStatus]);
        assert_eq!(first.ttl_ms, 45_000);
        // One name for the whole run.
        assert_eq!(first.client_id, second.client_id);
    }
}
