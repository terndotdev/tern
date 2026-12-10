//! Redeeming a banked usage reset (`consumeResetCredit` in `CodexDriver.ts`, with
//! `resetCreditCoordinator.ts`): one redemption at a time per login folder, which instances
//! sharing it share; a key OpenAI deduplicates on, kept until an outcome so a retry after a
//! timeout spends no second credit; then the row checked again until it shows the new limits.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::Value;

use crate::snapshot::ManagedSnapshot;

/// The key of a redemption that has not had its outcome yet, by login folder.
type Pending = Arc<tokio::sync::Mutex<Option<String>>>;

fn account(key: &str) -> Pending {
    static ACCOUNTS: LazyLock<Mutex<HashMap<String, Pending>>> = LazyLock::new(Mutex::default);
    ACCOUNTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(key.to_owned())
        .or_default()
        .clone()
}

/// `redeem`: `consume` with the account's pending key, or a new one; the key is forgotten once
/// an outcome comes back.
pub(super) async fn redeem<E>(
    account_key: &str,
    consume: impl FnOnce(String) -> BoxFuture<'static, Result<String, E>>,
) -> Result<String, E> {
    let pending = account(account_key);
    let mut key = pending.lock().await;
    let idempotency_key = key
        .get_or_insert_with(|| uuid::Uuid::new_v4().to_string())
        .clone();
    let outcome = consume(idempotency_key).await?;
    *key = None;
    Ok(outcome)
}

/// `refreshAfterRedemption`: whether the row shows the limits after a reset, checked up to four
/// times, a second apart and doubling.
pub(super) async fn confirmed(outcome: &str, snapshot: &ManagedSnapshot) -> bool {
    let before = snapshot.get()["usageLimits"]["checkedAt"].clone();
    let fresh = |row: &Value| {
        outcome != "reset"
            || (!row["usageLimits"].is_null()
                && row["usageLimits"]["checkedAt"] != before
                && row["usageLimits"]["unavailable"]["reason"] != "probeFailed")
    };
    let mut wait = Duration::from_secs(1);
    for attempt in 0..4 {
        if attempt > 0 {
            tokio::time::sleep(wait).await;
            wait *= 2;
        }
        if fresh(&snapshot.refresh().await) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_redemption_without_an_outcome_retries_with_the_same_key() {
        let account = format!("account-{}", uuid::Uuid::new_v4());
        let first = Arc::new(Mutex::new(String::new()));
        let seen = first.clone();
        let failed: Result<String, ()> = redeem(&account, move |key| {
            *seen.lock().unwrap() = key;
            Box::pin(async { Err(()) })
        })
        .await;
        assert!(failed.is_err());
        let retried = Arc::new(Mutex::new(String::new()));
        let seen = retried.clone();
        let outcome: Result<String, ()> = redeem(&account, move |key| {
            *seen.lock().unwrap() = key;
            Box::pin(async { Ok("reset".to_owned()) })
        })
        .await;
        assert_eq!(outcome, Ok("reset".to_owned()));
        assert_eq!(*first.lock().unwrap(), *retried.lock().unwrap());
        let next = Arc::new(Mutex::new(String::new()));
        let seen = next.clone();
        let _: Result<String, ()> = redeem(&account, move |key| {
            *seen.lock().unwrap() = key;
            Box::pin(async { Ok("noCredit".to_owned()) })
        })
        .await;
        assert_ne!(*next.lock().unwrap(), *retried.lock().unwrap());
    }
}
