//! Keeps provider work off an installation while it changes (`ProviderInstallationGate.ts`):
//! work on an instance runs alongside other work, and an update of the installation behind it
//! waits for that work to finish while new work waits for the update.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

/// Each instance's gate. Instances are few and configured, so gates last as long as the server.
#[derive(Default)]
pub struct Gate {
    gates: Mutex<HashMap<String, Arc<RwLock<()>>>>,
}

/// Held while work runs on an instance.
pub struct Work {
    _held: OwnedRwLockReadGuard<()>,
}

/// Held while an installation update runs.
pub struct Update {
    _held: Vec<OwnedRwLockWriteGuard<()>>,
}

impl Gate {
    fn gate(&self, instance_id: &str) -> Arc<RwLock<()>> {
        self.gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(instance_id.to_owned())
            .or_default()
            .clone()
    }

    /// Waits until no update of `instance_id`'s installation runs or waits. Tokio's lock is
    /// fair, so work that comes after a waiting update waits behind it.
    pub async fn execute(&self, instance_id: &str) -> Work {
        Work {
            _held: self.gate(instance_id).read_owned().await,
        }
    }

    /// Waits for the work running on `instance_ids` to finish, and holds new work back. The
    /// gates are taken in one order, so two updates sharing instances never wait on each other.
    pub async fn update(&self, instance_ids: &[String]) -> Update {
        let ordered: BTreeSet<&String> = instance_ids.iter().collect();
        let mut held = Vec::with_capacity(ordered.len());
        for instance_id in ordered {
            held.push(self.gate(instance_id).write_owned().await);
        }
        Update { _held: held }
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;

    use super::*;

    #[tokio::test]
    async fn an_update_waits_for_running_work_and_holds_new_work_back() {
        let gate = Gate::default();
        let codex = ["codex".to_owned()];
        let running = gate.execute("codex").await;
        // Polled once each, the update queues first and the later work behind it.
        let mut update = Box::pin(gate.update(&codex));
        assert!(update.as_mut().now_or_never().is_none());
        let mut later = Box::pin(gate.execute("codex"));
        assert!(later.as_mut().now_or_never().is_none());
        // Other instances are not held.
        assert!(gate.execute("claudeAgent").now_or_never().is_some());

        drop(running);
        assert!(
            later.as_mut().now_or_never().is_none(),
            "new work went ahead of the waiting update"
        );
        let held = update
            .as_mut()
            .now_or_never()
            .expect("the update runs once the work before it ends");
        assert!(
            later.as_mut().now_or_never().is_none(),
            "new work ran during the update"
        );

        drop(held);
        assert!(
            later.as_mut().now_or_never().is_some(),
            "new work runs once the update ends"
        );
    }
}
