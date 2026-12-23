//! What runs in each Claude home (`CLAUDE_CONFIG_DIR`), so a probe of a Claude account never
//! shares its folder with a turn or with another probe.
//!
//! Claude Code renews the sign-in of the home it runs in, and the refresh token a renewal leaves
//! works once. An account's probe is therefore left to finish ([`crate::pipe::Probe::finish`]),
//! and only starts where nothing else may be renewing the same sign-in. tern reads no credential
//! to decide this: it goes by what it runs itself.
//!
//! - **Turns** ([`Homes::turn`]) run beside each other and beside the checks. One that starts
//!   while an account's probe runs waits for it, at most [`TURN_WAIT`].
//! - **Checks** ([`Homes::check`]), the provider registry's probes of an instance, run beside
//!   turns, since the status of the instance in use is read while it works.
//! - **Account probes** ([`Homes::account`]) run alone.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;

/// How long a turn waits for an account's probe in its home. A probe takes a few seconds; one
/// that hangs must not keep the user from their thread.
pub const TURN_WAIT: Duration = Duration::from_secs(30);

/// What runs in one home.
#[derive(Debug, Default)]
struct Running {
    turns: usize,
    checks: usize,
    account: bool,
}

impl Running {
    fn idle(&self) -> bool {
        self.turns == 0 && self.checks == 0 && !self.account
    }
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Turn,
    Check,
    Account,
}

/// What runs in each Claude home, shared by the adapter's sessions and the provider registry.
#[derive(Debug, Default)]
pub struct Homes {
    running: Mutex<HashMap<PathBuf, Running>>,
    changed: Notify,
}

/// A turn runs in the home, so its account cannot be probed now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnRuns;

/// Something running in a home, until it is dropped.
#[derive(Debug)]
pub struct Hold {
    homes: Arc<Homes>,
    home: PathBuf,
    kind: Kind,
}

impl Hold {
    /// Whether it is in `home`.
    pub fn is_in(&self, home: &str) -> bool {
        self.home == key(home)
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        {
            let mut running = self.homes.lock();
            if let Some(found) = running.get_mut(&self.home) {
                match self.kind {
                    Kind::Turn => found.turns -= 1,
                    Kind::Check => found.checks -= 1,
                    Kind::Account => found.account = false,
                }
                if found.idle() {
                    running.remove(&self.home);
                }
            }
        }
        self.homes.changed.notify_waiters();
    }
}

/// The folder `home` names, however it is written.
fn key(home: &str) -> PathBuf {
    tern_server_files::canonicalize(home).unwrap_or_else(|_| PathBuf::from(home))
}

impl Homes {
    fn lock(&self) -> MutexGuard<'_, HashMap<PathBuf, Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes `kind` in `home` unless `refuse` says what runs there keeps it out.
    fn take<E>(
        self: &Arc<Self>,
        home: &Path,
        kind: Kind,
        refuse: impl FnOnce(&Running) -> Option<E>,
    ) -> Result<Hold, E> {
        let mut running = self.lock();
        let found = running.entry(home.to_path_buf()).or_default();
        if let Some(refused) = refuse(found) {
            return Err(refused);
        }
        match kind {
            Kind::Turn => found.turns += 1,
            Kind::Check => found.checks += 1,
            Kind::Account => found.account = true,
        }
        Ok(Hold {
            homes: self.clone(),
            home: home.to_path_buf(),
            kind,
        })
    }

    /// A turn that runs in `home` from now on, whatever else does.
    pub fn turn(self: &Arc<Self>, home: &str) -> Hold {
        let taken = self.take(&key(home), Kind::Turn, |_| None::<std::convert::Infallible>);
        match taken {
            Ok(hold) => hold,
            Err(never) => match never {},
        }
    }

    /// A turn about to start in `home`: no account's probe starts there from now on, and the
    /// answer comes once the one running ended, or after [`TURN_WAIT`].
    pub async fn turn_after_probe(self: &Arc<Self>, home: &str) -> Hold {
        let hold = self.turn(home);
        let ended = async {
            loop {
                let changed = self.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if !self
                    .lock()
                    .get(&hold.home)
                    .is_some_and(|found| found.account)
                {
                    return;
                }
                changed.await;
            }
        };
        if tokio::time::timeout(TURN_WAIT, ended).await.is_err() {
            tracing::warn!("a Claude account's probe did not end; the turn starts beside it");
        }
        hold
    }

    /// A check of an instance in `home`, once no account's probe runs there.
    pub async fn check(self: &Arc<Self>, home: &str) -> Hold {
        self.wait_for(home, Kind::Check, |found| found.account.then_some(None))
            .await
            .unwrap_or_else(|TurnRuns| unreachable!("a check runs beside turns"))
    }

    /// An account's probe in `home`, once no other probe runs there, or why not now.
    pub async fn account(self: &Arc<Self>, home: &str) -> Result<Hold, TurnRuns> {
        self.wait_for(home, Kind::Account, |found| {
            if found.turns > 0 {
                return Some(Some(TurnRuns));
            }
            (found.account || found.checks > 0).then_some(None)
        })
        .await
    }

    /// Takes `kind` in `home` once `refuse` lets it: `Some(None)` waits for a change and
    /// `Some(Some(_))` gives up.
    async fn wait_for(
        self: &Arc<Self>,
        home: &str,
        kind: Kind,
        refuse: impl Fn(&Running) -> Option<Option<TurnRuns>>,
    ) -> Result<Hold, TurnRuns> {
        let home = key(home);
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            // Listening before the look, so a change between the two is not missed.
            changed.as_mut().enable();
            match self.take(&home, kind, &refuse) {
                Ok(hold) => return Ok(hold),
                Err(Some(refused)) => return Err(refused),
                Err(None) => changed.await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;

    use super::*;

    #[tokio::test]
    async fn an_account_is_probed_alone_and_never_beside_a_turn() {
        let homes = Arc::new(Homes::default());
        let first = homes.account("/a").await.unwrap();
        // Another home is its own.
        drop(homes.account("/b").await.unwrap());
        // One probe per folder: the second waits for the first.
        let mut second = Box::pin(homes.account("/a"));
        assert!(second.as_mut().now_or_never().is_none());
        drop(first);
        let second = second.await.unwrap();
        drop(second);

        let turn = homes.turn("/a");
        let beside = homes.turn("/a");
        drop(turn);
        assert_eq!(homes.account("/a").await.err(), Some(TurnRuns));
        // A check of the instance in use runs beside its turn.
        drop(homes.check("/a").await);
        drop(beside);
        // A probe waits for a check, which a turn may have joined meanwhile.
        let check = homes.check("/a").await;
        let mut probe = Box::pin(homes.account("/a"));
        assert!(probe.as_mut().now_or_never().is_none());
        let turn = homes.turn("/a");
        drop(check);
        assert_eq!(probe.await.err(), Some(TurnRuns));
        drop(turn);
        assert!(homes.lock().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_turn_waits_for_an_accounts_probe_but_not_for_good() {
        let homes = Arc::new(Homes::default());
        let probe = homes.account("/a").await.unwrap();
        let mut turn = Box::pin(homes.turn_after_probe("/a"));
        assert!(turn.as_mut().now_or_never().is_none());
        drop(probe);
        drop(turn.await);

        let hung = homes.account("/a").await.unwrap();
        let started = tokio::time::Instant::now();
        let turn = homes.turn_after_probe("/a").await;
        assert_eq!(started.elapsed(), TURN_WAIT);
        drop((turn, hung));
        assert!(homes.lock().is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_home_is_the_same_however_it_is_written() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let link = scratch.path().join("link");
        std::os::unix::fs::symlink(&home, &link).unwrap();
        let homes = Arc::new(Homes::default());
        let turn = homes.turn(&home.display().to_string());
        assert!(turn.is_in(&format!("{}/", home.display())));
        let refused = homes.account(&link.display().to_string()).await;
        assert_eq!(refused.err(), Some(TurnRuns));
    }
}
