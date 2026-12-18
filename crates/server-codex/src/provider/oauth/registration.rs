//! The ChatGPT app registrations an instance made (`codex-chatgpt-registration` in
//! `CodexChatGptAuth.ts`): one per account it connected, so a later sign-in reconnects the same
//! connection instead of making another.

use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use tern_server_store::secrets;

use super::callback::is_app_client;
use crate::provider::chatgpt::{Failure, Record};

const NAMESPACE: &str = "codex-chatgpt-registration";

/// A field saved as `null` is kept apart from one never saved.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

/// One registration (`Registration`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Registration {
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharing_enabled: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub email: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
}

impl Registration {
    /// The email the account was known by, when one was.
    pub fn email(&self) -> Option<&str> {
        self.email.as_ref().and_then(Option::as_deref)
    }

    fn valid(&self) -> bool {
        is_app_client(&self.client_id) && self.redirect_uri.as_deref().is_none_or(valid_redirect)
    }
}

/// `^http://(127.0.0.1|localhost):[1-9]\d{0,4}/auth/callback$`.
fn valid_redirect(uri: &str) -> bool {
    let Some(rest) = uri
        .strip_prefix("http://127.0.0.1:")
        .or_else(|| uri.strip_prefix("http://localhost:"))
    else {
        return false;
    };
    let Some(port) = rest.strip_suffix("/auth/callback") else {
        return false;
    };
    (1..=5).contains(&port.len())
        && !port.starts_with('0')
        && port.bytes().all(|byte| byte.is_ascii_digit())
}

/// Every registration, the last one used first.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Registrations {
    pub profiles: Vec<Registration>,
    pub last_client_id: Option<String>,
}

impl Registrations {
    pub fn find(&self, client_id: &str) -> Option<&Registration> {
        self.profiles
            .iter()
            .find(|profile| profile.client_id == client_id)
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        let saved: Self = if value.get("profiles").is_some() {
            serde_json::from_value(value).ok()?
        } else {
            // An older build saved one registration alone.
            let single: Registration = serde_json::from_value(value).ok()?;
            Self {
                last_client_id: Some(single.client_id.clone()),
                profiles: vec![single],
            }
        };
        if !saved.profiles.iter().all(Registration::valid) {
            return None;
        }
        // Each keeps the label of its place as saved; the last one used goes first.
        let mut profiles: Vec<Registration> = saved
            .profiles
            .iter()
            .enumerate()
            .map(|(index, profile)| Registration {
                connection_label: Some(
                    profile
                        .connection_label
                        .clone()
                        .unwrap_or_else(|| format!("Connection {}", index + 1)),
                ),
                ..profile.clone()
            })
            .collect();
        if let Some(last) = profiles
            .iter()
            .position(|profile| Some(&profile.client_id) == saved.last_client_id.as_ref())
        {
            let last = profiles.remove(last);
            profiles.insert(0, last);
        }
        Some(Self {
            profiles,
            last_client_id: saved.last_client_id,
        })
    }
}

/// One instance's registrations.
#[derive(Clone)]
pub struct RegistrationStore {
    secrets_dir: PathBuf,
    name: String,
}

impl RegistrationStore {
    pub fn new(secrets_dir: PathBuf, instance_id: &str) -> Self {
        Self {
            secrets_dir,
            name: secrets::credential_name(NAMESPACE, instance_id),
        }
    }

    pub async fn read(&self) -> Result<Registrations, Failure> {
        let (dir, name) = (self.secrets_dir.clone(), self.name.clone());
        let bytes = tokio::task::spawn_blocking(move || secrets::get(&dir, &name))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| {
                Failure::new(
                    "registration",
                    "Could not read the ChatGPT sign-in registration. Try again.",
                )
            })?;
        match bytes {
            None => Ok(Registrations::default()),
            Some(bytes) => Registrations::decode(&bytes).ok_or_else(|| {
                Failure::new(
                    "registration",
                    "The saved ChatGPT sign-in registration is invalid.",
                )
            }),
        }
    }

    async fn write(&self, saved: &Registrations, failure: Failure) -> Result<(), Failure> {
        let (dir, name) = (self.secrets_dir.clone(), self.name.clone());
        let bytes = serde_json::to_vec(saved).map_err(|_| failure.clone())?;
        tokio::task::spawn_blocking(move || secrets::set(&dir, &name, &bytes))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(failure)
    }

    /// `saveRegistration`: `profile` first and last used, with the label it had or the first
    /// free `Connection <n>`.
    pub async fn save(&self, mut profile: Registration) -> Result<(), Failure> {
        let saved = self.read().await?;
        let mut number = saved.profiles.len() + 1;
        while saved
            .profiles
            .iter()
            .any(|entry| entry.connection_label.as_deref() == Some(&format!("Connection {number}")))
        {
            number += 1;
        }
        profile.connection_label = saved
            .find(&profile.client_id)
            .and_then(|entry| entry.connection_label.clone())
            .or(profile.connection_label)
            .or_else(|| Some(format!("Connection {number}")));
        let client_id = profile.client_id.clone();
        let mut profiles = vec![profile];
        profiles.extend(
            saved
                .profiles
                .into_iter()
                .filter(|entry| entry.client_id != client_id),
        );
        self.write(
            &Registrations {
                profiles,
                last_client_id: Some(client_id),
            },
            Failure::new(
                "registration",
                "Could not save the ChatGPT sign-in registration. Try again.",
            ),
        )
        .await
    }

    /// Fill gaps before clearing a session. A failed renewal is not
    /// a new sign-in and must preserve order and the reconnect hint.
    pub(super) async fn remember(&self, record: &Record) -> Result<(), Failure> {
        let mut saved = self.read().await?;
        let Some(profile) = saved
            .profiles
            .iter_mut()
            .find(|p| p.client_id == record.client_id)
        else {
            return Ok(());
        };
        if profile.subject.is_some() && profile.email.is_some() {
            return Ok(());
        }
        profile
            .subject
            .get_or_insert_with(|| record.subject.clone());
        profile.email.get_or_insert_with(|| record.email.clone());
        self.write(
            &saved,
            Failure::new(
                "registration",
                "Could not save the ChatGPT sign-in registration. Try again.",
            ),
        )
        .await
    }

    /// Forgets `client_id`'s registration; the next one becomes the last used if it was.
    pub async fn remove(&self, saved: Registrations, client_id: &str) -> Result<(), Failure> {
        let profiles: Vec<Registration> = saved
            .profiles
            .into_iter()
            .filter(|entry| entry.client_id != client_id)
            .collect();
        let last_client_id = if saved.last_client_id.as_deref() == Some(client_id) {
            profiles.first().map(|profile| profile.client_id.clone())
        } else {
            saved.last_client_id
        };
        self.write(
            &Registrations {
                profiles,
                last_client_id,
            },
            Failure::new(
                "removeMethod",
                "Could not remove the saved ChatGPT connection. Try again.",
            ),
        )
        .await
    }
}
