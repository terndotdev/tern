//! Device authorization for the GitHub App configured on this server.

use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_server_store::settings::Settings;
use tern_server_wire::github::account_name;
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout_at};

use super::credentials::{Token, token};
use super::{Api, Client, Error, Host, Http};
use hyper::{Method, header::HeaderValue};

const HOST: &str = "github.com";
const VERIFY_URL: &str = "https://github.com/login/device";
const TOKEN_PATH: &str = "/login/oauth/access_token";

type SignInResult = Result<String, Value>;

pub(super) struct AppSignIn {
    client_id: String,
    settings: Arc<Settings>,
    pending: Mutex<Option<Pending>>,
    refresh: Mutex<()>,
}

struct Pending {
    task: JoinHandle<()>,
    result: watch::Receiver<Option<SignInResult>>,
}

async fn wait_for_sign_in(result: &mut watch::Receiver<Option<SignInResult>>) -> SignInResult {
    let cancelled = || failure("cancelled", "GitHub App sign-in was cancelled.");
    result
        .wait_for(Option::is_some)
        .await
        .map_err(|_| cancelled())?
        .clone()
        .ok_or_else(cancelled)?
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    access_token: String,
    access_token_expires_at: Option<i64>,
    refresh_token: Option<String>,
    refresh_token_expires_at: Option<i64>,
}

fn failure(reason: &str, detail: &str) -> Value {
    json!({
        "_tag": "SourceControlSignInError", "provider": "github", "host": HOST,
        "reason": reason, "detail": detail
    })
}

impl Session {
    fn from_grant(grant: &Value) -> Option<Self> {
        let access_token = grant["access_token"].as_str()?;
        token(access_token)?;
        let expiry = |key: &str| {
            grant[key].as_i64().map(|secs| {
                Timestamp::now()
                    .as_millisecond()
                    .saturating_add(secs.saturating_mul(1000))
            })
        };
        Some(Self {
            access_token: access_token.into(),
            access_token_expires_at: expiry("expires_in"),
            refresh_token: grant["refresh_token"]
                .as_str()
                .filter(|value| token(value).is_some())
                .map(str::to_owned),
            refresh_token_expires_at: expiry("refresh_token_expires_in"),
        })
    }
}

impl AppSignIn {
    pub(super) fn new(client_id: String, settings: Arc<Settings>) -> Self {
        Self {
            client_id,
            settings,
            pending: Mutex::default(),
            refresh: Mutex::default(),
        }
    }

    async fn saved(&self) -> Option<String> {
        let settings = self.settings.clone();
        tokio::task::spawn_blocking(move || settings.github_session())
            .await
            .ok()?
    }

    pub(super) async fn token(&self, http: &Http, host: &Host) -> Result<Option<Token>, Error> {
        let _refresh = self.refresh.lock().await;
        let Some(raw) = self.saved().await else {
            return Ok(None);
        };
        let refused = || Error::Authentication(host.clone());
        let session: Session = serde_json::from_str(&raw).map_err(|_| refused())?;
        let now = Timestamp::now().as_millisecond();
        if session
            .access_token_expires_at
            .is_none_or(|expires| expires > now + 300_000)
        {
            return token(&session.access_token).map(Some).ok_or_else(refused);
        }
        let refresh = session.refresh_token.as_deref().filter(|_| {
            session
                .refresh_token_expires_at
                .is_none_or(|expires| expires > now)
        });
        let Some(refresh) = refresh else {
            if session
                .access_token_expires_at
                .is_some_and(|expires| expires > now)
            {
                return token(&session.access_token).map(Some).ok_or_else(refused);
            }
            self.save(Some(&raw), None).await?;
            return Ok(None);
        };
        let grant = http
            .oauth(
                TOKEN_PATH,
                &[
                    ("client_id", &self.client_id),
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh),
                ],
            )
            .await?;
        if grant["error"] == "bad_refresh_token" {
            self.save(Some(&raw), None).await?;
            return Ok(None);
        }
        let next = Session::from_grant(&grant).ok_or_else(refused)?;
        if self.save(Some(&raw), Some(&next)).await? {
            return Ok(token(&next.access_token));
        }
        // A sign-out or a new sign-in won the write race.
        Ok(self
            .saved()
            .await
            .and_then(|raw| serde_json::from_str::<Session>(&raw).ok())
            .and_then(|session| token(&session.access_token)))
    }

    async fn save(&self, expected: Option<&str>, session: Option<&Session>) -> Result<bool, Error> {
        let value = session
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| Error::InvalidRequest)?;
        self.settings
            .replace_github_session(expected, value.as_deref())
            .await
            .map_err(|_| Error::SessionSave)
    }
}

impl Client {
    pub(in crate::source_control) async fn app_sign_in(
        &self,
        method: &str,
        input: &Value,
    ) -> Result<Value, Value> {
        let app = self
            .app
            .as_ref()
            .filter(|_| {
                input["provider"] == "github"
                    && input["host"]
                        .as_str()
                        .and_then(|host| Host::parse(host).ok())
                        .is_some_and(|host| host.as_str() == HOST)
            })
            .ok_or_else(|| {
                failure(
                    "unsupported",
                    "GitHub App sign-in is unavailable for this host.",
                )
            })?;
        match method {
            "sourceControl.signInStart" => self.start_sign_in(app).await,
            "sourceControl.signInWait" => {
                let mut result = app
                    .pending
                    .lock()
                    .await
                    .as_ref()
                    .map(|pending| pending.result.clone())
                    .ok_or_else(|| failure("not-started", "Start GitHub App sign-in first."))?;
                wait_for_sign_in(&mut result)
                    .await
                    .map(|account| json!({"account": account}))
            }
            "sourceControl.signInCancel" => {
                app.pending.lock().await.take();
                Ok(Value::Null)
            }
            _ => Err(failure(
                "unsupported",
                "Unknown GitHub App sign-in operation.",
            )),
        }
    }

    async fn start_sign_in(&self, app: &AppSignIn) -> Result<Value, Value> {
        let mut pending = app.pending.lock().await;
        let code = self
            .http
            .oauth("/login/device/code", &[("client_id", &app.client_id)])
            .await
            .map_err(|_| failure("failed", "Could not reach GitHub to start sign-in."))?;
        let device = code["device_code"]
            .as_str()
            .filter(|code| token(code).is_some());
        let user = code["user_code"].as_str().filter(|code| account_name(code));
        let expires = code["expires_in"]
            .as_u64()
            .filter(|secs| (1..=1800).contains(secs));
        let (Some(device), Some(user), Some(expires)) = (device, user, expires) else {
            return Err(failure(
                "failed",
                "GitHub did not return a usable sign-in code.",
            ));
        };
        let initial = code["interval"].as_u64().unwrap_or(5).clamp(1, expires);
        let expected = app.saved().await;
        let device = device.to_owned();
        let (send, result) = watch::channel(None);
        let client = self.clone();
        let deadline = Instant::now() + Duration::from_secs(expires);
        let task = tokio::spawn(async move {
            let result = timeout_at(
                deadline,
                client.poll_sign_in(&device, initial, expected.as_deref()),
            )
            .await
            .unwrap_or_else(|_| Err(failure("expired", "The GitHub sign-in code expired.")));
            send.send_replace(Some(result));
        });
        *pending = Some(Pending { task, result });
        Ok(json!({
            "userCode": user, "verificationUri": VERIFY_URL,
            "expiresAt": Timestamp::now().as_millisecond() + expires as i64 * 1000
        }))
    }

    async fn poll_sign_in(
        &self,
        device: &str,
        mut interval: u64,
        expected: Option<&str>,
    ) -> SignInResult {
        let app = self
            .app
            .as_ref()
            .ok_or_else(|| failure("not-started", "Start GitHub App sign-in first."))?;
        loop {
            sleep_until(Instant::now() + Duration::from_secs(interval)).await;
            let Ok(grant) = self
                .http
                .oauth(
                    TOKEN_PATH,
                    &[
                        ("client_id", &app.client_id),
                        ("device_code", device),
                        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                    ],
                )
                .await
            else {
                continue;
            };
            match grant["error"].as_str() {
                Some("authorization_pending") => continue,
                Some("slow_down") => {
                    interval = grant["interval"]
                        .as_u64()
                        .unwrap_or(interval + 5)
                        .max(interval + 5)
                        .min(1800);
                    continue;
                }
                Some("expired_token") => {
                    return Err(failure("expired", "The GitHub sign-in code expired."));
                }
                Some("access_denied") => {
                    return Err(failure("denied", "Sign-in was cancelled on GitHub."));
                }
                _ => {}
            }
            let session = Session::from_grant(&grant)
                .ok_or_else(|| failure("failed", "GitHub did not authorize the app."))?;
            let account = self
                .app_account(&session)
                .await
                .map_err(|_| failure("failed", "Could not check the GitHub account."))?;
            match app.save(expected, Some(&session)).await {
                Ok(true) => return Ok(account),
                Ok(false) => return Err(failure("cancelled", "The saved GitHub sign-in changed.")),
                Err(_) => return Err(failure("failed", "Could not save the GitHub App sign-in.")),
            }
        }
    }

    async fn app_account(&self, session: &Session) -> Result<String, Error> {
        let host = Host::parse(HOST)?;
        let mut authorization = HeaderValue::from_str(&format!("Bearer {}", session.access_token))
            .map_err(|_| Error::InvalidRequest)?;
        authorization.set_sensitive(true);
        let response = self
            .http
            .send(
                host.uri(Api::Rest("/user"))?,
                Method::GET,
                authorization,
                None,
                64 * 1024,
            )
            .await?
            .checked(&host, false)?;
        response.body["login"]
            .as_str()
            .filter(|login| account_name(login))
            .map(str::to_owned)
            .ok_or(Error::InvalidJson)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closed_sign_in_watch_distinguishes_cancellation_from_a_final_result() {
        let (send, mut receive) = watch::channel(None);
        drop(send);
        assert_eq!(
            wait_for_sign_in(&mut receive).await.unwrap_err()["reason"],
            "cancelled"
        );
        let (send, mut receive) = watch::channel(None);
        send.send_replace(Some(Ok("example".into())));
        drop(send);
        assert_eq!(wait_for_sign_in(&mut receive).await.unwrap(), "example");
    }
}
