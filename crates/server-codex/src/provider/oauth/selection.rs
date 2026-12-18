//! Manual selection of an already authenticated ChatGPT registration.
//!
//! OpenAI binds a workspace to the issued dynamic client ID, not the email
//! or subject (https://developers.openai.com/siwc/token-sharing-open-source/profiles-and-sessions).
//! The sign-in exchange verifies the ID token's signature, issuer, audience,
//! expiry and nonce before storing that client and subject in both protected
//! records. The retained ID token is historical evidence, not a bearer or a
//! new login. Check those bindings again independently of current API access.

use super::{ChatGptAuth, Failure, Record, Registration, SHARING_OFF, jwt};
use crate::provider::{chatgpt, models};
use std::sync::Arc;

pub struct Candidate {
    previous: Option<String>,
    record: Record,
}

impl Candidate {
    /// Verified registration metadata for the provider snapshot.
    pub fn identity(&self) -> (&str, Option<String>) {
        (&self.record.client_id, self.record.email())
    }
}

fn changed() -> Failure {
    Failure::new(
        "select",
        "The ChatGPT connection changed. Choose the account again.",
    )
}

fn missing() -> Failure {
    Failure::new(
        "select",
        "Could not verify this ChatGPT account and workspace. Sign in again.",
    )
}

fn bound(profile: &Registration, record: &Record) -> bool {
    profile.client_id == record.client_id
        && profile.subject.as_deref() == Some(record.subject.as_str())
        && !record.subject.trim().is_empty()
        && profile.sharing_enabled != Some(false)
        && jwt::matches_saved_identity(record)
}

/// Only a saved profile ID can identify a manual switch target.
pub fn selected_client(method: &str) -> Result<&str, Failure> {
    method
        .strip_prefix(super::PROFILE_METHOD)
        .filter(|id| super::callback::is_app_client(id))
        .ok_or_else(missing)
}

impl ChatGptAuth {
    fn verified(&self, profile: &Registration, record: &Record) -> bool {
        bound(profile, record)
            && (self.endpoints.discovery_url.is_some()
                || record.issuer.as_deref() == Some(super::ISSUER))
    }

    pub(super) fn account_list(
        &self,
        saved: &super::Registrations,
        sessions: &chatgpt::Saved,
    ) -> Vec<serde_json::Value> {
        let current = sessions.active();
        saved
            .profiles
            .iter()
            .map(|profile| {
                let client = &profile.client_id;
                let active = current.is_some_and(|record| record.client_id == *client);
                let session = sessions
                    .sessions
                    .iter()
                    .find(|record| record.client_id == *client);
                let selectable = !active
                    && session.is_some_and(|record| {
                        record.shares_tokens() && self.verified(profile, record)
                    });
                let label = profile.connection_label.as_deref().unwrap_or_default();
                let email = profile
                    .email()
                    .or_else(|| session.and_then(|s| s.email.as_deref()));
                let name = email
                    .filter(|s| !s.trim().is_empty())
                    .map_or_else(|| label.to_owned(), |email| format!("{email} · {label}"));
                serde_json::json!({
                    "methodId": format!("{}{client}",super::PROFILE_METHOD),
                    "displayName": name, "active":active, "canSelect":selectable
                })
            })
            .collect()
    }

    async fn registered(&self, client: &str) -> Result<Record, Failure> {
        let registrations = self.registrations.read().await?;
        let mut profiles = registrations
            .profiles
            .iter()
            .filter(|r| r.client_id == client);
        let profile = profiles.next().ok_or_else(missing)?;
        let mut sessions = self
            .store
            .saved()
            .await?
            .sessions
            .into_iter()
            .filter(|r| r.client_id == client);
        let record = sessions.next().ok_or_else(missing)?;
        if profiles.next().is_some()
            || sessions.next().is_some()
            || !self.verified(profile, &record)
        {
            return Err(missing());
        }
        Ok(record)
    }

    /// Only a live broker grant for an already admitted turn may ask
    /// for its original profile. A removed session can never be recreated.
    pub async fn grant_token(
        self: &Arc<Self>,
        grant: crate::provider::managed::TokenGrant,
    ) -> Result<String, Failure> {
        let this = self.clone();

        tokio::spawn(async move {
            let _locked = this.store.lock().await;
            let saved = this.store.saved().await?;
            let retired = grant.binding.access().ok_or_else(changed)?;
            let record = if retired {
                saved
                    .sessions
                    .iter()
                    .find(|s| s.profile_key() == grant.profile)
            } else {
                saved.active().filter(|s| s.profile_key() == grant.profile)
            }
            .ok_or_else(changed)?
            .clone();
            Ok(this
                .store
                .fresh(record, &this.renewal())
                .await?
                .access_token)
        })
        .await
        .map_err(|_| changed())?
    }

    /// Check the exact registration and its own grant before making it
    /// active. Only renewal needs the store lock, never catalog discovery.
    pub async fn candidate(
        self: &Arc<Self>,
        client: &str,
        models_url: &str,
    ) -> Result<Candidate, Failure> {
        let this = self.clone();
        let client = client.to_owned();
        let candidate = tokio::spawn(async move {
            let _locked = this.store.lock().await;
            let previous = this.store.read().await?.map(|s| s.profile_key());
            let record = this.registered(&client).await?;
            let record = this.store.fresh(record, &this.renewal()).await?;
            Ok::<_, Failure>(Candidate { previous, record })
        })
        .await
        .map_err(|_| changed())??;
        let unavailable = || {
            Failure::new(
                "select",
                "Could not access this ChatGPT workspace. Check its sharing permission and try again.",
            )
        };
        let catalog =
            chatgpt::fetch_catalog(models_url.to_owned(), candidate.record.access_token.clone())
                .await
                .map_err(|_| unavailable())?;
        if models::chatgpt_models(&catalog, &[]).is_none_or(|models| models.is_empty()) {
            return Err(unavailable());
        }
        Ok(candidate)
    }

    /// Recheck after the network round trip. Keep even an intervening
    /// renewal of another account, changing only the active pointer.
    pub async fn activate(&self, candidate: Candidate) -> Result<bool, Failure> {
        let _locked = self.store.try_lock().ok_or_else(changed)?;
        let client = &candidate.record.client_id;
        let record = self.registered(client).await?;
        let mut saved = self.store.saved().await?;
        if saved.active().map(Record::profile_key) != candidate.previous
            || record != candidate.record
        {
            return Err(changed());
        }
        if !record.shares_tokens() {
            return Err(Failure::new("sharing", SHARING_OFF));
        }
        if saved.active_client_id.as_ref() == Some(client) {
            return Ok(false);
        }
        saved.active_client_id = Some(client.clone());
        self.store.write(&saved).await?;
        Ok(true)
    }
}
