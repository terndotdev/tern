//! Reads the saved ChatGPT profile for a live Codex grant. The provider auth
//! service serializes refreshes and commits renewed credentials to this store.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::json;
use tern_server_codex::managed_token::{Error, Request, Token};

use crate::store::secrets;

const NAMESPACE: &str = "codex-chatgpt";
const REQUIRED_SCOPE: &str = "chatgpt.tokens.use.direct";
const REFRESH_WINDOW_MS: f64 = 60_000.0;

pub(super) type Renew =
    Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<(), Error>> + Send + Sync>;

pub(super) struct Credentials {
    directory: PathBuf,
    renew: Renew,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    client_id: String,
    access_token: String,
    expires_at: f64,
    earliest_refresh_at: Option<f64>,
    scopes: Vec<String>,
    subject: String,
    id_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Saved {
    Profiles {
        #[serde(rename = "activeClientId")]
        active: Option<String>,
        sessions: Vec<Profile>,
    },
    Single(Profile),
}

impl Credentials {
    pub(super) fn new(directory: PathBuf, renew: Renew) -> Self {
        Self { directory, renew }
    }

    pub(super) async fn access(&self, request: Request) -> Result<Token, Error> {
        let instance = request.instance_id().to_owned();
        let expected = request.profile_key().to_owned();
        let profile = self.read(instance.clone(), expected.clone()).await?;
        let now = now_ms();
        if profile.expires_at - now > REFRESH_WINDOW_MS {
            return Token::new(profile.access_token);
        }
        if profile
            .earliest_refresh_at
            .is_some_and(|earliest| earliest > now)
        {
            return profile.token_if_current(now);
        }
        (self.renew)(instance.clone(), expected.clone()).await?;
        self.read(instance, expected)
            .await?
            .token_if_current(now_ms())
    }

    async fn read(&self, instance: String, expected: String) -> Result<Profile, Error> {
        let directory = self.directory.clone();
        tokio::task::spawn_blocking(move || read_profile(&directory, &instance, &expected))
            .await
            .map_err(|_| Error)?
    }
}

impl Profile {
    fn key(&self) -> Result<String, Error> {
        let fields = serde_json::to_vec(&json!([self.client_id, self.subject, self.id_token]))
            .map_err(|_| Error)?;
        Ok(tern_server_wire::encoding::sha256_hex(&fields))
    }

    fn token_if_current(self, now: f64) -> Result<Token, Error> {
        if self.expires_at <= now {
            return Err(Error);
        }
        Token::new(self.access_token)
    }
}

fn read_profile(directory: &Path, instance: &str, expected: &str) -> Result<Profile, Error> {
    let name = secrets::credential_name(NAMESPACE, instance);
    let contents = secrets::get(directory, &name)
        .map_err(|_| Error)?
        .ok_or(Error)?;
    let saved: Saved = serde_json::from_slice(&contents).map_err(|_| Error)?;
    let profile = match saved {
        Saved::Profiles { active, sessions } => {
            let active = active.ok_or(Error)?;
            sessions
                .into_iter()
                .find(|entry| entry.client_id == active)
                .ok_or(Error)?
        }
        Saved::Single(profile) => profile,
    };
    if profile.key()? != expected || !profile.scopes.iter().any(|scope| scope == REQUIRED_SCOPE) {
        return Err(Error);
    }
    Ok(profile)
}

fn now_ms() -> f64 {
    jiff::Timestamp::now().as_millisecond() as f64
}
