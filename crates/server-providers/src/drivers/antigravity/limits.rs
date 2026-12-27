//! When Antigravity's usage limits are read and which account they belong to
//! (`attachAntigravityUsageLimits` in tern's bridge): once for each signed-in account, after an
//! explicit check, on a usage refresh, and when a window resets (the registry's own timer). A
//! reading for another account is never shown: an account switch drops the limits, and a read
//! during which the account changed is thrown away.
//!
//! Only the browser sign-ins have limits to read; an API key or Agent Platform has none.

use std::sync::Arc;

use serde_json::Value;

use super::usage::{self, TokenProfile};
use super::{Core, lock};
use crate::snapshot::{ManagedSnapshot, UsageProbe};
use crate::usage_limits::{Unavailable, make_unavailable};

/// The account the shown limits were read for, and the one the first read already ran for.
#[derive(Debug, Default)]
pub(crate) struct State {
    account: Option<String>,
    initial_probed: Option<String>,
    /// A check that was not a held-back periodic one ran: read the limits after it.
    pub after_check: bool,
}

/// Whether the instance has usage limits to read.
pub(crate) fn reads_usage(core: &Core) -> bool {
    !core.managed() || core.settings.auth.uses_browser()
}

fn usable(snapshot: &Value) -> bool {
    snapshot["enabled"] == true
        && snapshot["installed"] == true
        && snapshot["auth"]["status"] != "unauthenticated"
}

/// `resolveAccount`: the signed-in account, from the existing mode's last read or the managed
/// profile's token file.
///
/// A token file that is there but cannot be read or parsed is one agy is rewriting: the account
/// the limits were read for still stands, so a publish meanwhile keeps them. Only a missing file
/// means no sign-in.
fn account(core: &Core) -> Option<String> {
    if !core.managed() {
        return lock(&core.local_auth).account_key.clone();
    }
    let raw = match std::fs::read(token_path(core)?) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return lock(&core.usage).account.clone(),
    };
    match super::probe::parse_stored_token(&String::from_utf8_lossy(&raw)) {
        Some(auth) => auth.account_key,
        None => lock(&core.usage).account.clone(),
    }
}

fn token_path(core: &Core) -> Option<std::path::PathBuf> {
    if core.settings.managed_google() {
        return match core.settings.google_storage()? {
            super::settings::GoogleStorage::Single(path) => Some(path),
            super::settings::GoogleStorage::UnifiedOrMixed => None,
        };
    }
    Some(
        core.settings
            .profile
            .join("antigravity-cli/antigravity-oauth-token"),
    )
}

/// `accountKeyFor`.
fn key(account: &str) -> Option<String> {
    let trimmed = account.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_lowercase())
}

/// Whether a snapshot about to be published keeps the limits shown now.
pub(crate) fn keeps(core: &Core, next: &Value) -> bool {
    if !reads_usage(core) || !usable(next) {
        return false;
    }
    let Some(account) = account(core) else {
        return false;
    };
    let shown = lock(&core.usage).account.clone();
    shown.is_none() || key(&account).is_none() || shown == key(&account)
}

/// Drops the limits and what they were read for.
fn clear(core: &Core) {
    let after_check = lock(&core.usage).after_check;
    *lock(&core.usage) = State {
        after_check,
        ..State::default()
    };
    if let Some(snapshot) = core.snapshot() {
        snapshot.modify(|current| {
            current
                .as_object_mut()
                .and_then(|object| object.shift_remove("usageLimits"))
                .is_some()
        });
    }
}

/// Follows the instance's snapshot: the first read for each account, the read after a check,
/// and no limits once the instance cannot show them.
pub(crate) fn follow(core: &Arc<Core>, snapshot: &Arc<ManagedSnapshot>) {
    if !reads_usage(core) {
        return;
    }
    let mut changes = snapshot.subscribe();
    let (weak_core, weak_snapshot) = (Arc::downgrade(core), Arc::downgrade(snapshot));
    let task = tokio::spawn(async move {
        loop {
            let current = changes.borrow_and_update().clone();
            let (Some(core), Some(snapshot)) = (weak_core.upgrade(), weak_snapshot.upgrade())
            else {
                return;
            };
            if changed(&core, &current) {
                tokio::spawn(async move { snapshot.refresh_usage().await });
            }
            drop(core);
            if changes.changed().await.is_err() {
                return;
            }
        }
    });
    lock(&core.tasks).push(task.abort_handle());
}

/// `maybeTriggerInitialProbe` and `applyUsageToSnapshot` for one change; whether to read now.
fn changed(core: &Core, snapshot: &Value) -> bool {
    let account = account(core);
    let Some(account) = account.filter(|_| usable(snapshot)) else {
        let had = snapshot.get("usageLimits").is_some() || lock(&core.usage).account.is_some();
        if had {
            clear(core);
        }
        lock(&core.usage).after_check = false;
        return false;
    };
    let key = key(&account).unwrap_or_else(|| "signed-in".into());
    let (switched, start) = {
        let mut state = lock(&core.usage);
        let switched = state.account.as_ref().is_some_and(|shown| *shown != key);
        let start = std::mem::take(&mut state.after_check)
            || switched
            || state.initial_probed.as_deref() != Some(key.as_str());
        (switched, start)
    };
    if switched {
        clear(core);
    }
    let mut state = lock(&core.usage);
    state.account = Some(key.clone());
    state.initial_probed = Some(key);
    start
}

/// `runProbeOnce`: the limits of the account signed in before and after the read, or nothing
/// when it changed meanwhile.
pub(crate) async fn read(core: &Arc<Core>) -> UsageProbe {
    let Some(snapshot) = core.snapshot() else {
        return UsageProbe::default();
    };
    let Some(before) = signed_in(core, &snapshot).await else {
        clear(core);
        return UsageProbe::default();
    };
    let probed = probe(core, &before).await;
    let Some(after) = signed_in(core, &snapshot).await else {
        clear(core);
        return UsageProbe::default();
    };
    let (before_key, after_key) = (key(&before), key(&after));
    if before_key.is_some() && after_key.is_some() && before_key != after_key {
        clear(core);
        return UsageProbe::default();
    }
    {
        let mut state = lock(&core.usage);
        state.initial_probed = after_key.clone().or(state.initial_probed.take());
        state.account = after_key;
    }
    UsageProbe {
        limits: probed,
        ..UsageProbe::default()
    }
}

/// The account signed in now, the existing mode's sign-in read again first.
async fn signed_in(core: &Core, snapshot: &ManagedSnapshot) -> Option<String> {
    let current = snapshot.get();
    if !core.managed() && current["enabled"] == true && current["installed"] == true {
        let auth = core.read_local_auth().await;
        if !core.sign_in_decided_by_user() {
            core.update_local_account(auth);
            core.publish();
        }
    }
    if !usable(&snapshot.get()) {
        return None;
    }
    account(core)
}

/// `probeUsage`: `agy usage --json` for `account`, or nothing when the sign-in is another's.
async fn probe(core: &Core, account: &str) -> Option<Value> {
    let failed = || {
        let now = tern_server_wire::time::format_iso(jiff::Timestamp::now());
        make_unavailable(&now, Unavailable::ProbeFailed, None)
    };
    let settings = &core.settings;
    if !core.managed() {
        let Ok(executable) = core.local_executable() else {
            return Some(failed());
        };
        let auth = lock(&core.local_auth).clone();
        if auth.account_key.as_deref() != Some(account) {
            return None;
        }
        let profile = auth.token_path.map(|token_path| TokenProfile {
            token_path,
            directory: None,
            account: account.to_owned(),
        });
        let env = usage::local_environment(&settings.environment, &settings.user_home);
        return Some(usage::probe_usage(&executable, env, profile).await);
    }
    let Ok(executable) = core
        .shared
        .installation
        .resolve(&settings.binary_path, &settings.environment)
        .await
    else {
        return Some(failed());
    };
    let profile = TokenProfile {
        token_path: token_path(core)?,
        directory: Some(settings.profile.clone()),
        account: account.to_owned(),
    };
    let env = usage::managed_environment(&settings.environment);
    if core.check_google_version(&executable, &env).await.is_err() {
        return Some(failed());
    }
    Some(usage::probe_usage(&executable.path, env, Some(profile)).await)
}
