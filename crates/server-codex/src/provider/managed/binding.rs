//! A managed process may finish the turns it already owns after selection
//! changes. A sign-out, in contrast, invalidates the entire process.

use crate::Session;
use std::sync::{Arc, Mutex, PoisonError, Weak};

#[derive(Default)]
struct State {
    retired: bool,
    revoked: bool,
    running: usize,
    session: Weak<Session>,
}

#[derive(Clone, Default)]
pub struct Binding(Arc<Mutex<State>>);

impl std::fmt::Debug for Binding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Binding").finish_non_exhaustive()
    }
}

pub(crate) struct Running(Binding);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.state().running -= 1;
    }
}

impl Binding {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn attach(&self, session: &Arc<Session>) -> bool {
        let mut state = self.state();
        if state.revoked || state.retired {
            return false;
        }
        state.session = Arc::downgrade(session);
        true
    }

    pub(crate) fn accepts_turns(&self) -> bool {
        let state = self.state();
        !state.retired && !state.revoked
    }

    pub(crate) fn start(&self) -> Option<Running> {
        let mut state = self.state();
        if state.retired || state.revoked {
            return None;
        }
        state.running += 1;
        Some(Running(self.clone()))
    }

    /// Whether this process can ask for a token, and whether it is
    /// permitted to use a registration that is no longer active.
    pub(in crate::provider) fn access(&self) -> Option<bool> {
        let state = self.state();
        if state.revoked || (state.retired && state.running == 0) {
            return None;
        }
        Some(state.retired)
    }

    pub(crate) fn revoked(&self) -> bool {
        self.state().revoked
    }

    pub fn retire(&self) {
        self.state().retired = true;
    }

    pub fn revoke(&self) {
        let session = {
            let mut state = self.state();
            state.revoked = true;
            state.session.upgrade()
        };
        if let Some(session) = session {
            session.client().stop();
        }
    }
}

#[test]
fn a_retired_launch_only_keeps_existing_turns_until_revocation() {
    let binding = Binding::default();
    let one = binding.start().unwrap();
    let two = binding.start().unwrap();
    assert_eq!(binding.access(), Some(false));
    binding.retire();
    assert!(binding.start().is_none());
    drop(one);
    assert_eq!(binding.access(), Some(true));
    binding.revoke();
    assert_eq!(binding.access(), None);
    drop(two);
    assert_eq!(binding.access(), None);
}
