//! Google Antigravity's driver (upstream's `AntigravityDriver.ts`, with tern's existing mode from
//! `bridge/src/antigravityLocal.ts`).
//!
//! - [`settings`]: the instance's settings and the folders they give.
//! - [`probe`]: what a check reads without a session, and the versions this server refuses.
//! - [`installation`]: the executable a managed instance runs.

// The driver that uses these lands in the next part of step 18o.
#![allow(dead_code)]

pub(crate) mod installation;
pub(crate) mod probe;
pub(crate) mod settings;

use std::sync::{Mutex, MutexGuard};

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
