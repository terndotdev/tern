//! The alerts the user has not seen yet: the threads with a desktop
//! notification, and the questions and pauses of workflow runs that have one.
//! The dots in the sidebar and the count on the app's icon both read it, so
//! they always agree.
//!
//! The threads are counted as `ThreadNotificationCoordinator.tsx` keeps its
//! `pending` notifications, one per thread tag, and hands their number to
//! `setNotificationBadge`, which `apps/desktop/src/ipc/methods/notificationBadge.ts`
//! puts on the Dock. A thread counts once however many notifications it sent.
//! Upstream clears them all when the user comes back to the app. tern keeps
//! each until the user sees what it is about (`docs/notifications.md`).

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

    /// Whether what `key` names has a notification the user has not seen.
    pub fn contains(&self, key: &str) -> bool {
        self.0.contains(key)
    }

    /// Whether [`Self::forget`] would take anything out.
    pub fn any(&self, gone: impl Fn(&str) -> bool) -> bool {
        self.0.iter().any(|key| gone(key))
    }

    /// Stops counting what `gone` names, as when the user sees or mutes a
    /// thread, removes a server or decided a workflow's question, and says
    /// what that was.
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
    fn each_thread_counts_until_it_is_seen() {
        let mut badge = Badge::default();
        badge.notified("ws://a#1");
        badge.notified("ws://a#2");
        assert_eq!(badge.forget(|key| key == "ws://a#1"), ["ws://a#1"]);
        assert!(!badge.contains("ws://a#1"));
        assert!(badge.contains("ws://a#2"));
        assert_eq!(badge.label().as_deref(), Some("1"));
        badge.forget(|key| key == "ws://a#2");
        assert_eq!(badge.label(), None);
    }

    #[test]
    fn a_muted_thread_or_a_removed_server_leaves_the_count() {
        let mut badge = Badge::default();
        badge.notified("ws://a#1");
        badge.notified("ws://a#2");
        badge.notified("ws://b#1");
        assert_eq!(badge.forget(|key| key == "ws://a#2"), ["ws://a#2"]);
        assert!(badge.any(|key| key.starts_with("ws://b#")));
        assert_eq!(badge.forget(|key| key.starts_with("ws://b#")), ["ws://b#1"]);
        assert!(!badge.any(|key| key.starts_with("ws://b#")));
        assert!(badge.forget(|key| key.starts_with("ws://b#")).is_empty());
        assert_eq!(badge.count(), 1);
    }
}
