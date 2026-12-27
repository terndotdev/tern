//! The count on tern's app icon: the threads with a desktop notification the
//! user has not seen yet, and the questions and pauses of workflow runs that
//! have one.
//!
//! Ported from how `ThreadNotificationCoordinator.tsx` keeps its `pending`
//! notifications, one per thread tag, and hands their number to
//! `setNotificationBadge`, which `apps/desktop/src/ipc/methods/notificationBadge.ts`
//! puts on the Dock. A thread counts once however many notifications it
//! sent, and leaves the count when the user sees that thread.

use std::collections::BTreeSet;

/// What is counted: threads, and what workflow runs need of the user. Each is
/// named by its key (`ServerThread::key` and `ServerRun::need_key` in
/// `tern-connections`), since ids repeat across servers.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Badge(BTreeSet<String>);

impl Badge {
    /// Counts what a notification was shown for. Whether the count changed.
    pub fn notified(&mut self, key: &str) -> bool {
        self.0.insert(key.to_owned())
    }

    /// Whether this thread or workflow need still has an unseen alert.
    pub fn contains(&self, key: &str) -> bool {
        self.0.contains(key)
    }

    /// Clears the count when the notification mode changes.
    pub fn seen(&mut self) -> bool {
        let changed = !self.0.is_empty();
        self.0.clear();
        changed
    }

    /// Stops counting what `gone` names, as when the user mutes a thread,
    /// removes a server or decided a workflow's question, and says what that
    /// was.
    pub fn forget(&mut self, gone: impl Fn(&str) -> bool) -> Vec<String> {
        let (gone, kept) = std::mem::take(&mut self.0)
            .into_iter()
            .partition::<BTreeSet<_>, _>(|key| gone(key));
        self.0 = kept;
        gone.into_iter().collect()
    }

    pub fn count(&self) -> usize {
        self.0.len()
    }

    /// What the Dock icon shows: the count, or nothing at zero.
    pub fn label(&self) -> Option<String> {
        (self.count() > 0).then(|| self.count().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_counts_once_however_often_it_notifies() {
        let mut badge = Badge::default();
        assert!(badge.notified("ws://a#1"));
        assert!(!badge.notified("ws://a#1"));
        assert!(badge.notified("ws://a#2"));
        assert_eq!(badge.label().as_deref(), Some("2"));
    }

    #[test]
    fn changing_mode_clears_the_count() {
        let mut badge = Badge::default();
        assert!(!badge.seen());
        badge.notified("ws://a#1");
        assert!(badge.seen());
        assert_eq!(badge.label(), None);
    }

    #[test]
    fn visiting_one_run_removes_its_needs_but_keeps_other_runs_and_threads() {
        use crate::present::DismissToasts;
        let mut badge = Badge::default();
        for key in [
            "a#1",
            "b#1",
            "a#workflow#1#question:x",
            "a#workflow#1#question:y",
            "a#workflow#10#paused:z",
        ] {
            badge.notified(key);
        }
        let run = DismissToasts::Run("a#workflow#1".into());
        assert_eq!(badge.forget(|key| run.matches(key)).len(), 2);
        assert_eq!(badge.count(), 3);
        assert!(badge.contains("a#workflow#10#paused:z"));
        badge.forget(|key| key == "a#1");
        assert!(!badge.contains("a#1"));
        assert!(badge.contains("b#1"));
        assert_eq!(badge.count(), 2);
    }

    #[test]
    fn a_muted_thread_or_a_removed_server_leaves_the_count() {
        let mut badge = Badge::default();
        badge.notified("ws://a#1");
        badge.notified("ws://a#2");
        badge.notified("ws://b#1");
        assert_eq!(badge.forget(|key| key == "ws://a#2"), ["ws://a#2"]);
        assert_eq!(badge.forget(|key| key.starts_with("ws://b#")), ["ws://b#1"]);
        assert!(badge.forget(|key| key.starts_with("ws://b#")).is_empty());
        assert_eq!(badge.count(), 1);
    }
}
