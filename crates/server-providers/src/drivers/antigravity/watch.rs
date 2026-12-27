//! Follow external sign-ins where the CLI runs. The driver already knows the
//! instance's environment and can read its store without prompting.

use std::sync::Arc;
use std::time::Duration;

use super::{Core, LocalAuth, catalog, lock};

const POLL: Duration = Duration::from_secs(2);

impl Core {
    /// A switch may have no signed-out interval. Invalidate the old model
    /// load before publishing the next account, also on a manual refresh.
    pub(super) fn update_local_account(&self, auth: LocalAuth) {
        let signed_in = auth.authenticated;
        let changed = {
            let mut current = lock(&self.local_auth);
            let changed = current.authenticated && !current.same_account(&auth);
            *current = auth;
            changed
        };
        if changed {
            lock(&self.latch).reset();
            self.clear_account();
        }
        if signed_in {
            catalog::trigger_initial(self);
        }
    }
}

pub(super) fn follow(core: &Arc<Core>) {
    if core.managed() || !core.status.enabled() {
        return;
    }
    let weak = Arc::downgrade(core);
    let task = tokio::spawn(async move {
        loop {
            tokio::time::sleep(POLL).await;
            let Some(core) = weak.upgrade() else { return };
            let Some(snapshot) = core.snapshot() else {
                return;
            };
            let settings = core.host.background_settings();
            if !core
                .host
                .background
                .wants_provider_status(&core.id, &settings)
                || snapshot.awaiting_first_check()
                || snapshot.get()["installed"] != true
                || core.sign_in_decided_by_user()
            {
                continue;
            }
            // Never launch agy just to poll. A difference requests a serialized
            // check, which re-reads the store instead of applying a stale read.
            let auth = core.read_local_auth().await;
            if !core.sign_in_decided_by_user() && !lock(&core.local_auth).same_account(&auth) {
                snapshot.refresh().await;
            }
        }
    });
    lock(&core.tasks).push(task.abort_handle());
}
