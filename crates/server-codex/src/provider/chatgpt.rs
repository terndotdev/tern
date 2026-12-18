//! A managed instance's ChatGPT connection (`CodexChatGptAuth.ts`): the saved credentials in
//! tern's secret store, and the token a launch, the token broker and the status check use.
//!
//! One change at a time per connection: a sign-in, a renewal and every token read of the same
//! instance take its lock, so a refresh token is never spent twice.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_server_store::secrets;

/// The secret namespace of the saved connection.
pub const NAMESPACE: &str = "codex-chatgpt";
/// The scope that lets Codex use the ChatGPT subscription's token.
pub const REQUIRED_SCOPE: &str = "chatgpt.tokens.use.direct";
/// A token closer to its expiry than this is renewed first.
const REFRESH_WINDOW_MS: f64 = 60_000.0;

/// A step that failed, in words for the person (`ProviderSetupError` without the instance).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub operation: &'static str,
    pub detail: String,
}

impl Failure {
    pub fn new(operation: &'static str, detail: &str) -> Self {
        Self {
            operation,
            detail: detail.to_owned(),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

/// One saved sign-in (`CodexChatGptSession`).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub client_id: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// When the access token expires, in milliseconds.
    pub expires_at: f64,
    pub earliest_refresh_at: Option<f64>,
    pub scopes: Vec<String>,
    pub subject: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
}

impl Record {
    pub fn shares_tokens(&self) -> bool {
        self.scopes.iter().any(|scope| scope == REQUIRED_SCOPE)
    }

    /// `profileKey`: the sign-in a launch was made for. It keeps the ID token, so a renewal
    /// leaves it as it was.
    pub fn profile_key(&self) -> String {
        let fields = json!([self.client_id, self.subject, self.id_token]).to_string();
        tern_server_wire::encoding::sha256_hex(fields.as_bytes())
    }

    /// The email the row shows, trimmed.
    pub fn email(&self) -> Option<String> {
        self.email
            .as_deref()
            .map(str::trim)
            .filter(|email| !email.is_empty())
            .map(str::to_owned)
    }
}

/// The saved connections of an instance: the active one by client, and the others kept for a
/// later reconnect.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub active_client_id: Option<String>,
    pub sessions: Vec<Record>,
}

impl Saved {
    /// `read`: the active connection.
    pub fn active(&self) -> Option<&Record> {
        let active = self.active_client_id.as_deref()?;
        self.sessions
            .iter()
            .find(|record| record.client_id == active)
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        if value.get("sessions").is_some() {
            return serde_json::from_value(value).ok();
        }
        // An older build saved one connection alone.
        let record: Record = serde_json::from_value(value).ok()?;
        Some(Self {
            active_client_id: Some(record.client_id.clone()),
            sessions: vec![record],
        })
    }
}

fn now_ms() -> f64 {
    jiff::Timestamp::now().as_millisecond() as f64
}

/// The lock of each connection, by its secret's name, across the server.
fn lock_of(name: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        LazyLock::new(Mutex::default);
    LOCKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(name.to_owned())
        .or_default()
        .clone()
}

/// Renews a connection whose token is due (`access` steps 6 to 10): it saves the renewed one,
/// or fails in words for the person.
pub type Renew =
    Arc<dyn Fn(Store, Record) -> BoxFuture<'static, Result<(), Failure>> + Send + Sync>;

/// One instance's saved connection.
#[derive(Clone)]
pub struct Store {
    secrets_dir: PathBuf,
    name: String,
}

impl Store {
    pub fn new(secrets_dir: PathBuf, instance_id: &str) -> Self {
        Self {
            secrets_dir,
            name: secrets::credential_name(NAMESPACE, instance_id),
        }
    }

    /// The secret's name, which is also the connection's binding key.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The connection's lock, held across a sign-in, a renewal or a token read.
    pub async fn lock(&self) -> tokio::sync::OwnedMutexGuard<()> {
        lock_of(&self.name).lock_owned().await
    }

    pub(super) fn try_lock(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        lock_of(&self.name).try_lock_owned().ok()
    }

    /// Every saved connection.
    pub async fn saved(&self) -> Result<Saved, Failure> {
        let (dir, name) = (self.secrets_dir.clone(), self.name.clone());
        let bytes = tokio::task::spawn_blocking(move || secrets::get(&dir, &name))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| Failure::new("read", "Could not read the saved ChatGPT connection."))?;
        match bytes {
            None => Ok(Saved::default()),
            Some(bytes) => Saved::decode(&bytes).ok_or_else(|| {
                Failure::new(
                    "read",
                    "The saved ChatGPT connection is invalid. Sign in again.",
                )
            }),
        }
    }

    /// The active connection.
    pub async fn read(&self) -> Result<Option<Record>, Failure> {
        Ok(self.saved().await?.active().cloned())
    }

    /// Saves `saved`.
    pub async fn write(&self, saved: &Saved) -> Result<(), Failure> {
        let failed = || Failure::new("save", "Could not save the ChatGPT connection.");
        let (dir, name) = (self.secrets_dir.clone(), self.name.clone());
        let bytes = serde_json::to_vec(saved).map_err(|_| failed())?;
        tokio::task::spawn_blocking(move || secrets::set(&dir, &name, &bytes))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(failed)
    }

    /// `save`: `record` in place of its client's, made the active one when `activate`.
    pub async fn save(&self, record: Record, activate: bool) -> Result<(), Failure> {
        let mut saved = self.saved().await?;
        if activate {
            saved.active_client_id = Some(record.client_id.clone());
        }
        if let Some(session) = saved
            .sessions
            .iter_mut()
            .find(|s| s.client_id == record.client_id)
        {
            *session = record;
        } else {
            saved.sessions.push(record);
        }
        self.write(&saved).await
    }

    /// Forget just the expired registration, even during a late renewal
    /// for a turn that began before the user switched.
    pub(super) async fn clear(&self, client: &str) -> Result<(), Failure> {
        let mut saved = self.saved().await?;
        saved.sessions.retain(|s| s.client_id != client);
        if saved.active_client_id.as_deref() == Some(client) {
            saved.active_client_id = None;
        }
        if !saved.sessions.is_empty() {
            return self.write(&saved).await;
        }
        let (dir, name) = (self.secrets_dir.clone(), self.name.clone());
        tokio::task::spawn_blocking(move || secrets::remove(&dir, &name))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| {
                Failure::new(
                    "disconnect",
                    "Could not clear the ChatGPT connection. Try again.",
                )
            })
    }
    /// `access`: the active connection with a token good for at least a minute, renewed with
    /// `renew` when due. `expected` is the profile a launch was made for, which must not have
    /// changed meanwhile.
    pub async fn access(&self, expected: Option<&str>, renew: &Renew) -> Result<Record, Failure> {
        let _locked = self.lock().await;
        let record = self
            .read()
            .await?
            .ok_or_else(|| Failure::new("access", "Sign in with ChatGPT to use managed Codex."))?;
        if expected.is_some_and(|expected| record.profile_key() != expected) {
            return Err(Failure::new(
                "access",
                "The ChatGPT connection changed. Start a new session.",
            ));
        }
        self.fresh(record, renew).await
    }

    /// Caller holds the connection lock. A renewal can never change the
    /// current selection, nor return the active client's token by mistake.
    pub(super) async fn fresh(&self, record: Record, renew: &Renew) -> Result<Record, Failure> {
        if !record.shares_tokens() {
            return Err(Failure::new(
                "sharing",
                "Token sharing is disabled. Sign in with ChatGPT and enable token sharing.",
            ));
        }
        let now = now_ms();
        if record.expires_at - now > REFRESH_WINDOW_MS {
            return Ok(record);
        }
        if record
            .earliest_refresh_at
            .is_some_and(|earliest| earliest > now)
        {
            if record.expires_at > now {
                return Ok(record);
            }
            return Err(Failure::new(
                "refresh",
                "ChatGPT cannot renew this connection yet. Try again shortly.",
            ));
        }
        let key = record.profile_key();
        renew(self.clone(), record).await?;
        let renewed = self
            .saved()
            .await?
            .sessions
            .into_iter()
            .find(|s| s.profile_key() == key)
            .ok_or_else(|| Failure::new("access", "Sign in with ChatGPT to use managed Codex."))?;
        if !renewed.shares_tokens() {
            return Err(Failure::new(
                "sharing",
                "ChatGPT token sharing is no longer enabled. Sign in again.",
            ));
        }
        Ok(renewed)
    }
}

/// Where the account's ChatGPT catalog is read.
pub const MODELS_URL: &str = "https://api.openai.com/v1/models";

/// `GET /v1/models` with the access token (`chatGptModels`), within 15 seconds: the catalog's
/// JSON, or why it could not be read.
pub async fn fetch_catalog(url: String, access_token: String) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(15)))
            .http_status_as_error(false)
            .build()
            .into();
        let mut response = agent
            .get(&url)
            .header("authorization", &format!("Bearer {access_token}"))
            .call()
            .map_err(|error| error.to_string())?;
        if response.status() != 200 {
            return Err(format!("ChatGPT answered {}", response.status()));
        }
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|error| error.to_string())?;
        serde_json::from_str(&text).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(client: &str, expires_in: f64, scope: &str) -> Record {
        Record {
            client_id: client.into(),
            access_token: "fixture-token".into(),
            refresh_token: Some("fixture-refresh".into()),
            expires_at: now_ms() + expires_in,
            earliest_refresh_at: None,
            scopes: vec![scope.into()],
            subject: "fixture-subject".into(),
            email: Some(" me@example.test ".into()),
            id_token: None,
            issuer: None,
        }
    }

    fn renewing(token: &'static str) -> Renew {
        Arc::new(move |store: Store, mut record: Record| {
            Box::pin(async move {
                record.access_token = token.into();
                record.expires_at = now_ms() + 3_600_000.0;
                store.save(record, true).await
            })
        })
    }

    fn failing() -> Renew {
        Arc::new(|_, _| Box::pin(async { panic!("a fresh token is not renewed") }))
    }

    #[tokio::test]
    async fn access_hands_out_only_the_launchs_current_shared_connection() {
        let scratch = tempfile::tempdir().unwrap();
        let store = Store::new(scratch.path().into(), "codex");
        let missing = store.access(None, &failing()).await.unwrap_err();
        assert_eq!(missing.detail, "Sign in with ChatGPT to use managed Codex.");

        let fresh = record("oaiapp_a", 120_000.0, REQUIRED_SCOPE);
        // An older build's single record reads as the active one.
        let dir = scratch.path().to_owned();
        secrets::set(&dir, store.name(), &serde_json::to_vec(&fresh).unwrap()).unwrap();
        let read = store
            .access(Some(&fresh.profile_key()), &failing())
            .await
            .unwrap();
        assert_eq!(read.email().as_deref(), Some("me@example.test"));
        let changed = store
            .access(Some(&"0".repeat(64)), &failing())
            .await
            .unwrap_err();
        assert_eq!(
            changed.detail,
            "The ChatGPT connection changed. Start a new session."
        );

        store
            .write(&Saved {
                active_client_id: Some("oaiapp_a".into()),
                sessions: vec![record("oaiapp_a", 120_000.0, "openid")],
            })
            .await
            .unwrap();
        assert_eq!(
            store.access(None, &failing()).await.unwrap_err().operation,
            "sharing"
        );
    }

    #[tokio::test]
    async fn a_due_token_is_renewed_unless_it_cannot_be_yet() {
        let scratch = tempfile::tempdir().unwrap();
        let store = Store::new(scratch.path().into(), "work");
        let due = record("oaiapp_a", 10_000.0, REQUIRED_SCOPE);
        let key = due.profile_key();
        store
            .write(&Saved {
                active_client_id: Some("oaiapp_a".into()),
                sessions: vec![due.clone()],
            })
            .await
            .unwrap();
        let renewed = store
            .access(Some(&key), &renewing("renewed"))
            .await
            .unwrap();
        assert_eq!(renewed.access_token, "renewed");
        assert_eq!(renewed.profile_key(), key);

        let mut waiting = record("oaiapp_a", -1.0, REQUIRED_SCOPE);
        waiting.earliest_refresh_at = Some(now_ms() + 60_000.0);
        store.save(waiting, true).await.unwrap();
        assert_eq!(
            store.access(None, &failing()).await.unwrap_err().detail,
            "ChatGPT cannot renew this connection yet. Try again shortly."
        );
        std::fs::write(scratch.path().join(format!("{}.bin", store.name())), b"{").unwrap();
        assert_eq!(
            store.read().await.unwrap_err().detail,
            "The saved ChatGPT connection is invalid. Sign in again."
        );
    }
}
