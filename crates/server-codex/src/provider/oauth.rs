//! A managed instance's ChatGPT sign-in (`CodexChatGptAuth.ts`): OAuth with PKCE against
//! OpenAI's issuer, a loopback callback, the ID token checked against the issuer's keys, and the
//! renewal and sign-out of the saved connection.
//!
//! Every step that reads or changes the connection holds its lock ([`Store::lock`]): a sign-in
//! holds it for the whole browser wait, so a token read of the same instance waits for it.
//! Errors say what to do in words for the person, never with a token.

mod callback;
mod jwt;
mod registration;
mod selection;
pub use selection::Candidate;

pub use callback::{CallbackServer, callback_url, page};
pub use jwt::{Claims, Rejected, verify};
pub use registration::{Registration, RegistrationStore, Registrations};

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::{Value, json};
use tern_server_wire::encoding::{base64url_encode, sha256_base64url};
use url::Url;

use super::chatgpt::{Failure, REQUIRED_SCOPE, Record, Renew, Store};
use super::managed::EnvironmentId;

/// The resource the tokens are for.
pub const RESOURCE: &str = "https://api.openai.com/v1";
/// Where OpenAI's sign-in describes itself.
pub const DISCOVERY_URL: &str = "https://auth.openai.com/.well-known/openid-configuration";
const ISSUER: &str = "https://auth.openai.com";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// How long the issuer's keys are reused before they are read again.
const KEYS_TTL_MS: i64 = 10 * 60 * 1000;
const PROFILE_METHOD: &str = "chatgpt-profile:";
const CHANGE_ACCOUNT: &str = "chatgpt-change-account";
/// The saved registrations a method list shows at most.
const LISTED_PROFILES: usize = 30;
/// The refresh errors after which the saved connection cannot be used again.
const DEAD_REFRESH: [&str; 6] = [
    "invalid_grant",
    "invalid_refresh_token",
    "token_expired",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
];
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);
const KEYS_TIMEOUT: Duration = Duration::from_secs(5);
const CODE_TIMEOUT: Duration = Duration::from_secs(60);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(20);
const REVOKE_TIMEOUT: Duration = Duration::from_secs(10);

const UNREACHABLE: &str = "Could not reach ChatGPT sign-in. Try again.";
const DECLINED: &str = "ChatGPT sign-in was declined. Sign in again when you are ready.";
const NOT_VERIFIED: &str = "ChatGPT sign-in could not be verified. Start again.";
const SHARING_OFF: &str = "Signed in with ChatGPT, but token sharing is disabled. Sign in again and enable token sharing, or use another provider.";

/// Where the sign-in is asked. A test points it at a fake server, whose origins are then not
/// held to OpenAI's (upstream's `discoveryUrl` option).
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub discovery_url: Option<String>,
    pub resource: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            discovery_url: None,
            resource: RESOURCE.to_owned(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    #[serde(default)]
    revocation_endpoint: Option<String>,
}

/// Takes a redirect URL the person pasted (`complete`): the browser that finished the sign-in
/// could not reach this computer's callback, as when the server runs on another computer.
pub type Pasted = Arc<dyn Fn(&str) -> Result<(), Failure> + Send + Sync>;

/// What a sign-in shows the person, through the registry's flow.
pub struct Interaction {
    pub flow_id: String,
    /// Shows the page to open (`ProviderAuthInteraction`), with what takes a pasted redirect.
    pub show: Box<dyn Fn(Value, Pasted) + Send + Sync>,
    /// Says the answer is being checked.
    pub verifying: Box<dyn Fn() + Send + Sync>,
}

/// A token response (`TokenResponse`).
struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    token_type: String,
    expires_in: f64,
    scope: String,
    earliest_refresh_at: Option<f64>,
}

impl Tokens {
    fn decode(raw: &Value) -> Option<Self> {
        let text = |key: &str| raw[key].as_str().map(str::to_owned);
        // An optional field may be left out, but not sent as anything but text.
        let optional = |key: &str| match raw.get(key) {
            None => Some(None),
            Some(Value::String(text)) => Some(Some(text.clone())),
            Some(_) => None,
        };
        let access_token = text("access_token")?;
        let refresh_token = optional("refresh_token")?;
        let id_token = optional("id_token")?;
        let expires_in = raw["expires_in"]
            .as_f64()
            .filter(|seconds| *seconds > 0.0 && seconds.fract() == 0.0)?;
        let earliest_refresh_at = match raw.get("earliest_refresh_at") {
            None => None,
            Some(Value::Number(seconds)) => seconds.as_f64().map(|seconds| seconds * 1000.0),
            Some(Value::String(date)) => date
                .parse::<jiff::Timestamp>()
                .ok()
                .map(|time| time.as_millisecond() as f64),
            Some(_) => return None,
        };
        if access_token.is_empty() || refresh_token.as_deref() == Some("") {
            return None;
        }
        Some(Self {
            access_token,
            refresh_token,
            id_token,
            token_type: text("token_type")?,
            expires_in,
            scope: text("scope")?,
            earliest_refresh_at,
        })
    }

    fn scopes(&self) -> Vec<String> {
        self.scope.split_whitespace().map(str::to_owned).collect()
    }

    fn bearer(&self) -> bool {
        self.token_type.eq_ignore_ascii_case("bearer")
    }
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn random_token(size: usize) -> Result<String, Failure> {
    let mut bytes = vec![0_u8; size];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Failure::new("start", "Could not start sign-in. Try again."))?;
    Ok(base64url_encode(&bytes))
}

/// A request's status and body, or nothing when it did not complete.
async fn send(
    url: String,
    form: Option<Vec<(&'static str, String)>>,
    timeout: Duration,
) -> Option<(u16, String)> {
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .http_status_as_error(false)
            .build()
            .into();
        let mut response = match form {
            Some(form) => agent
                .post(&url)
                .header("accept", "application/json")
                .send_form(form),
            None => agent.get(&url).call(),
        }
        .ok()?;
        let status = response.status().as_u16();
        let body = response.body_mut().read_to_string().ok()?;
        Some((status, body))
    })
    .await
    .ok()
    .flatten()
}

fn same_origin(url: &str, issuer: &str) -> bool {
    Url::parse(url).is_ok_and(|url| url.origin().ascii_serialization() == issuer)
}

/// One managed instance's ChatGPT sign-in and its saved connection.
pub struct ChatGptAuth {
    store: Store,
    registrations: RegistrationStore,
    endpoints: Endpoints,
    environment_id: EnvironmentId,
    discovery: Mutex<Option<Discovery>>,
    /// The issuer's keys and when they are read again.
    keys: Mutex<Option<(Value, i64)>>,
}

impl ChatGptAuth {
    pub fn new(
        secrets_dir: PathBuf,
        instance_id: &str,
        endpoints: Endpoints,
        environment_id: EnvironmentId,
    ) -> Arc<Self> {
        Arc::new(Self {
            store: Store::new(secrets_dir.clone(), instance_id),
            registrations: RegistrationStore::new(secrets_dir, instance_id),
            endpoints,
            environment_id,
            discovery: Mutex::default(),
            keys: Mutex::default(),
        })
    }

    /// The saved connection.
    pub fn store(&self) -> &Store {
        &self.store
    }

    async fn discover(&self) -> Result<Discovery, Failure> {
        if let Some(found) = self
            .discovery
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return Ok(found);
        }
        let url = self
            .endpoints
            .discovery_url
            .clone()
            .unwrap_or_else(|| DISCOVERY_URL.to_owned());
        let found: Discovery = send(url, None, DISCOVERY_TIMEOUT)
            .await
            .filter(|(status, _)| (200..300).contains(status))
            .and_then(|(_, body)| serde_json::from_str(&body).ok())
            .ok_or_else(|| Failure::new("discover", UNREACHABLE))?;
        let endpoints = [
            Some(&found.authorization_endpoint),
            Some(&found.token_endpoint),
            Some(&found.jwks_uri),
            found.revocation_endpoint.as_ref(),
        ];
        if self.endpoints.discovery_url.is_none()
            && (found.issuer != ISSUER
                || endpoints
                    .into_iter()
                    .flatten()
                    .any(|url| !same_origin(url, &found.issuer)))
        {
            return Err(Failure::new(
                "discover",
                "ChatGPT sign-in configuration could not be verified.",
            ));
        }
        *self
            .discovery
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(found.clone());
        Ok(found)
    }

    async fn fetch_keys(&self, jwks_uri: &str) -> Option<Value> {
        let keys: Value = send(jwks_uri.to_owned(), None, KEYS_TIMEOUT)
            .await
            .filter(|(status, _)| *status == 200)
            .and_then(|(_, body)| serde_json::from_str(&body).ok())
            .filter(|keys: &Value| keys["keys"].is_array())?;
        *self.keys.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((keys.clone(), now_ms() + KEYS_TTL_MS));
        Some(keys)
    }

    /// The token's claims, checked with the issuer's keys; a key the saved set lacks reads the
    /// set again once, for a rotation.
    async fn verify_id_token(
        &self,
        token: &str,
        audience: &str,
        discovery: &Discovery,
    ) -> Option<Claims> {
        let check = |keys: &Value| {
            let now = now_ms() as f64 / 1000.0;
            verify(token, keys, &discovery.issuer, audience, now)
        };
        let cached = self
            .keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .filter(|(_, expires)| *expires > now_ms());
        if let Some((keys, _)) = cached {
            match check(&keys) {
                Err(Rejected::KeyNotFound) => {}
                checked => return checked.ok(),
            }
        }
        let keys = self.fetch_keys(&discovery.jwks_uri).await?;
        check(&keys).ok()
    }

    /// `exchange`: a token request, with OAuth's errors in words for the person.
    async fn exchange(
        &self,
        form: Vec<(&'static str, String)>,
        timeout: Duration,
    ) -> Result<Tokens, Failure> {
        let discovery = self.discover().await?;
        let grant = form
            .iter()
            .find(|(key, _)| *key == "grant_type")
            .map(|(_, grant)| grant.clone())
            .unwrap_or_default();
        let client = form
            .iter()
            .find(|(key, _)| *key == "client_id")
            .map(|(_, value)| value.clone());
        let unavailable = || {
            Failure::new(
                "exchange",
                "ChatGPT sign-in is temporarily unavailable. Try again.",
            )
        };
        let (status, body) = send(discovery.token_endpoint, Some(form), timeout)
            .await
            .ok_or_else(unavailable)?;
        let raw: Value = serde_json::from_str(&body).map_err(|_| unavailable())?;
        if !(200..300).contains(&status) {
            let error = raw["error"].as_str().ok_or_else(|| {
                Failure::new(
                    "exchange",
                    "ChatGPT did not accept this sign-in. Try again.",
                )
            })?;
            if grant == "refresh_token" && DEAD_REFRESH.contains(&error) {
                if let Some(client) = client {
                    self.remove(&client).await?;
                }
                return Err(Failure::new(
                    "refresh",
                    "Your ChatGPT connection expired or was disconnected. Sign in again.",
                ));
            }
            if error == "invalid_client" {
                return Err(Failure::new(
                    "client",
                    "OpenAI rejected this app's client registration. Check the ChatGPT connection configuration.",
                ));
            }
            if grant == "authorization_code" && error == "invalid_grant" {
                return Err(Failure::new(
                    "code-expired",
                    "This sign-in code expired. Start again.",
                ));
            }
            return Err(Failure::new(
                "exchange",
                if error == "access_denied" {
                    DECLINED
                } else {
                    "ChatGPT could not complete sign-in. Try again."
                },
            ));
        }
        Tokens::decode(&raw).ok_or_else(|| {
            Failure::new(
                "exchange",
                "ChatGPT returned an invalid token response. Sign in again.",
            )
        })
    }

    /// `remove`: one connection forgotten, after its account is written on its
    /// registration so a reconnect knows it.
    async fn remove(&self, client: &str) -> Result<(), Failure> {
        if let Some(credentials) = self
            .store
            .saved()
            .await?
            .sessions
            .into_iter()
            .find(|s| s.client_id == client)
        {
            let saved = self.registrations.read().await?;
            if let Some(profile) = saved
                .find(&credentials.client_id)
                .filter(|profile| profile.subject.is_none() || profile.email.is_none())
            {
                self.registrations
                    .save(Registration {
                        subject: Some(credentials.subject.clone()),
                        email: Some(credentials.email.clone()),
                        ..profile.clone()
                    })
                    .await?;
            }
        }
        self.store.clear(client).await
    }

    /// `access` steps 6 to 10: a due token renewed and saved.
    async fn renew(&self, record: Record) -> Result<(), Failure> {
        let Some(refresh_token) = record.refresh_token.clone() else {
            self.remove(&record.client_id).await?;
            return Err(Failure::new(
                "refresh",
                "Your ChatGPT connection expired. Sign in again.",
            ));
        };
        let form = vec![
            ("grant_type", "refresh_token".to_owned()),
            ("client_id", record.client_id.clone()),
            ("refresh_token", refresh_token),
            ("resource", self.endpoints.resource.clone()),
        ];
        let tokens = self
            .exchange(form, REFRESH_TIMEOUT)
            .await
            .map_err(|failure| {
                if failure.operation == "client" {
                    failure
                } else {
                    Failure::new(
                        "refresh",
                        "Could not renew the ChatGPT connection. Retry, or sign in again.",
                    )
                }
            })?;
        if tokens.refresh_token.is_none() || !tokens.bearer() {
            return Err(Failure::new(
                "refresh",
                "ChatGPT returned an invalid renewal. Sign in again.",
            ));
        }
        let scopes = tokens.scopes();
        let renewed = Record {
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            expires_at: (now_ms() as f64) + tokens.expires_in * 1000.0,
            earliest_refresh_at: tokens.earliest_refresh_at,
            scopes,
            ..record
        };
        self.store.save(renewed, false).await
    }

    /// `access`: the active connection with a token good for at least a minute, renewed when
    /// due. `expected` is the profile a launch was made for. It runs to the end even when its
    /// caller stops waiting, so a spent refresh token is always replaced by the new one.
    pub async fn access(self: &Arc<Self>, expected: Option<&str>) -> Result<Record, Failure> {
        let this = self.clone();
        let expected = expected.map(str::to_owned);
        let task = tokio::spawn(async move {
            this.store
                .access(expected.as_deref(), &this.renewal())
                .await
        });
        task.await.unwrap_or_else(|_| {
            Err(Failure::new(
                "refresh",
                "Could not renew the ChatGPT connection. Retry, or sign in again.",
            ))
        })
    }

    fn renewal(self: &Arc<Self>) -> Renew {
        let this = self.clone();
        Arc::new(move |_, record| {
            let this = this.clone();
            Box::pin(async move { this.renew(record).await })
        })
    }

    /// Keep registration order independent of the active connection.
    pub async fn methods(&self) -> Result<Vec<Value>, Failure> {
        let saved = self.registrations.read().await?;
        let sessions = self.store.saved().await?;
        let current_id = sessions
            .active()
            .map(|active| active.client_id.clone())
            .or_else(|| saved.last_client_id.clone());
        let current = current_id.as_deref().and_then(|id| saved.find(id));
        let mut first = json!({
            "id": "chatgpt",
            "name": "Sign in with ChatGPT",
            "description": current.and_then(Registration::email).map(|email| format!("Reconnect {email}.")),
            "type": "agent",
        });
        if let Some(email) = current.and_then(Registration::email) {
            first["accountEmail"] = json!(email);
        }
        let mut methods = vec![
            first,
            json!({
                "id": CHANGE_ACCOUNT,
                "name": "Use a different ChatGPT account",
                "description": "Register a connection for another ChatGPT account.",
                "type": "agent",
            }),
        ];
        for profile in saved.profiles.iter().take(LISTED_PROFILES) {
            let has_tokens = sessions
                .sessions
                .iter()
                .any(|session| session.client_id == profile.client_id);
            let mut method = json!({
                "id": format!("{PROFILE_METHOD}{}", profile.client_id),
                "canRemove": profile.subject.is_none() && !has_tokens,
                "name": format!(
                    "{} · {}",
                    profile.email().unwrap_or("ChatGPT account"),
                    profile.connection_label.as_deref().unwrap_or_default()
                ),
                "description": "Reuse this account's original sign-in registration.",
                "type": "agent",
            });
            if let Some(email) = profile.email() {
                method["accountEmail"] = json!(email);
            }
            methods.push(method);
        }
        Ok(methods)
    }

    /// Runs a sign-in with `method`, from the page it shows to the saved connection.
    pub async fn authenticate(
        &self,
        method: &str,
        interaction: Interaction,
    ) -> Result<(), Failure> {
        let _locked = self.store.lock().await;
        let discovery = self.discover().await?;
        let sessions = self.store.saved().await?;
        let previous = sessions.active().cloned();
        let registrations = self.registrations.read().await?;
        let selected = method
            .strip_prefix(PROFILE_METHOD)
            .map(str::to_owned)
            .or_else(|| previous.as_ref().map(|record| record.client_id.clone()))
            .or_else(|| registrations.last_client_id.clone());
        let saved_registration = selected
            .as_deref()
            .filter(|_| method != CHANGE_ACCOUNT)
            .and_then(|id| registrations.find(id))
            .cloned();
        // A registration made on `localhost` cannot change its callback; a new one is made on
        // 127.0.0.1, which keeps the verified account.
        let legacy = saved_registration
            .as_ref()
            .and_then(|profile| profile.redirect_uri.as_deref())
            .is_some_and(|uri| uri.contains("//localhost:"));
        let registered = saved_registration
            .as_ref()
            .filter(|_| !legacy)
            .map(|profile| profile.client_id.clone());
        let selected_tokens = selected.as_deref().and_then(|id| {
            sessions
                .sessions
                .iter()
                .find(|session| session.client_id == id)
                .cloned()
        });
        let state = random_token(32)?;
        let nonce = random_token(32)?;
        let verifier = random_token(64)?;
        let page_nonce = random_token(24)?;
        let mut server = CallbackServer::start(state.clone()).await.map_err(|_| {
            Failure::new(
                "callback",
                "Could not start the local sign-in callback. Try again.",
            )
        })?;
        // Only the port may change between attempts; the token request sends this exact URI.
        let redirect_uri = format!("http://127.0.0.1:{}/auth/callback", server.port);
        let environment_id = (self.environment_id)()
            .map_err(|_| Failure::new("start", "Could not start sign-in. Try again."))?;
        let mut url = Url::parse(&discovery.authorization_endpoint).map_err(|_| {
            Failure::new(
                "discover",
                "ChatGPT sign-in configuration could not be verified.",
            )
        })?;
        {
            let mut query = url.query_pairs_mut();
            query.clear();
            match &registered {
                Some(client_id) => {
                    query.append_pair("client_id", client_id);
                    if let Some(email) = saved_registration.as_ref().and_then(Registration::email) {
                        query.append_pair("login_hint", email);
                    }
                    if let Some(hint) = selected_tokens
                        .as_ref()
                        .and_then(|tokens| tokens.id_token.as_deref())
                    {
                        query.append_pair("id_token_hint", hint);
                    }
                    let consent = saved_registration
                        .as_ref()
                        .is_some_and(|profile| profile.sharing_enabled == Some(false))
                        || selected_tokens
                            .as_ref()
                            .is_some_and(|tokens| !tokens.shares_tokens());
                    if consent {
                        query.append_pair("prompt", "consent");
                    }
                }
                None => {
                    query.append_pair("client_id", "dynamic_agent_client");
                    // The name OpenAI shows for the connection in ChatGPT's settings.
                    query.append_pair("agent_name_hint", "tern");
                }
            }
            query
                .append_pair("ext_agent_host_id", &format!("urn:uuid:{environment_id}"))
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", &redirect_uri)
                .append_pair("scope", SCOPE)
                .append_pair("resource", &self.endpoints.resource)
                .append_pair("state", &state)
                .append_pair("nonce", &nonce)
                .append_pair("code_challenge_method", "S256")
                .append_pair("code_challenge", &sha256_base64url(verifier.as_bytes()));
        }
        // The redirect lands on this computer's callback, or the person pastes it: one is taken.
        let (paste, mut pasted) = tokio::sync::oneshot::channel::<Url>();
        let paste: Pasted = {
            let paste = Mutex::new(Some(paste));
            let (redirect_uri, state) = (redirect_uri.clone(), state.clone());
            Arc::new(move |value: &str| {
                let not_ours = || {
                    Failure::new(
                        "complete",
                        "This redirect URL does not belong to the active ChatGPT sign-in.",
                    )
                };
                let returned = callback_url(value, &redirect_uri, &state).ok_or_else(not_ours)?;
                let paste = paste
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
                    .ok_or_else(not_ours)?;
                paste.send(returned).map_err(|_| not_ours())
            })
        };
        (interaction.show)(
            json!({
                "type": "browser",
                "id": interaction.flow_id,
                "url": url.to_string(),
                "requiresConsent": false,
                "acceptsCallback": true,
            }),
            paste,
        );
        let (returned, callback) = tokio::select! {
            callback = server.next() => {
                let callback = callback.ok_or_else(|| {
                    Failure::new("callback", "ChatGPT sign-in could not be completed.")
                })?;
                (callback.url.clone(), Some(callback))
            }
            Ok(returned) = &mut pasted => (returned, None),
        };
        let result = self
            .finish(SignIn {
                returned: &returned,
                state: &state,
                nonce: &nonce,
                verifier: &verifier,
                redirect_uri: &redirect_uri,
                registered: registered.as_deref(),
                saved_registration: saved_registration.as_ref(),
                previous: previous.as_ref(),
                registrations: &registrations,
                discovery: &discovery,
                interaction: &interaction,
            })
            .await;
        // A pasted redirect's browser already showed ChatGPT's own page.
        if let Some(callback) = callback {
            callback.respond(page(result.is_ok(), &page_nonce)).await;
        }
        result
    }

    /// What the browser brought back, turned into the saved connection.
    async fn finish(&self, sign_in: SignIn<'_>) -> Result<(), Failure> {
        let param = |key: &str| {
            sign_in
                .returned
                .query_pairs()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.into_owned())
        };
        if param("state").as_deref() != Some(sign_in.state) {
            return Err(Failure::new("callback", NOT_VERIFIED));
        }
        if let Some(error) = param("error") {
            return Err(Failure::new(
                "callback",
                if error == "access_denied" {
                    DECLINED
                } else {
                    "ChatGPT sign-in could not be completed. Start again."
                },
            ));
        }
        let code = param("code").filter(|code| !code.is_empty());
        let returned_client = param("client_id");
        let client_id = sign_in
            .registered
            .map(str::to_owned)
            .or(returned_client.clone())
            .filter(|client| !client.is_empty());
        let mismatch = sign_in.registered.is_some()
            && returned_client.is_some()
            && returned_client.as_deref() != sign_in.registered;
        let (Some(code), Some(client_id)) = (code, client_id) else {
            return Err(incomplete());
        };
        if !client_id.starts_with("oaiapp_") || mismatch {
            return Err(incomplete());
        }
        (sign_in.interaction.verifying)();
        let form = vec![
            ("grant_type", "authorization_code".to_owned()),
            ("client_id", client_id.clone()),
            ("code", code),
            ("code_verifier", sign_in.verifier.to_owned()),
            ("redirect_uri", sign_in.redirect_uri.to_owned()),
            ("resource", self.endpoints.resource.clone()),
        ];
        let tokens = match self.exchange(form, CODE_TIMEOUT).await {
            Ok(tokens) => tokens,
            Err(failure) if failure.operation == "code-expired" => {
                if sign_in.registered.is_none() {
                    self.registrations
                        .save(Registration {
                            client_id: client_id.clone(),
                            redirect_uri: Some(sign_in.redirect_uri.to_owned()),
                            ..Registration::default()
                        })
                        .await?;
                }
                return Err(Failure::new(
                    "exchange",
                    "This sign-in code expired. Reconnect the saved ChatGPT profile to start a fresh sign-in.",
                ));
            }
            Err(failure) => return Err(failure),
        };
        let Some(id_token) = tokens.id_token.clone().filter(|token| !token.is_empty()) else {
            return Err(Failure::new(
                "verify",
                "ChatGPT did not return a verified identity. Sign in again.",
            ));
        };
        let claims = self
            .verify_id_token(&id_token, &client_id, sign_in.discovery)
            .await
            .filter(|claims| claims.nonce == Some(json!(sign_in.nonce)))
            .ok_or_else(|| Failure::new("verify", NOT_VERIFIED))?;
        let expected_subject = sign_in
            .saved_registration
            .and_then(|profile| profile.subject.clone())
            .or_else(|| {
                sign_in
                    .previous
                    .filter(|previous| Some(previous.client_id.as_str()) == sign_in.registered)
                    .map(|previous| previous.subject.clone())
            });
        if sign_in.registered.is_some()
            && expected_subject.is_some_and(|expected| expected != claims.subject)
        {
            return Err(Failure::new(
                "verify",
                "This sign-in returned a different ChatGPT account. Use the different-account sign-in option instead. Your saved connection is unchanged.",
            ));
        }
        if let Some(known) = sign_in.registrations.find(&client_id) {
            let moved = known
                .redirect_uri
                .as_deref()
                .is_some_and(|original| !same_callback(original, sign_in.redirect_uri));
            let other_account = known
                .subject
                .as_ref()
                .is_some_and(|subject| *subject != claims.subject);
            if moved || other_account {
                return Err(Failure::new(
                    "verify",
                    "ChatGPT returned a conflicting account registration. Start again.",
                ));
            }
        }
        if !tokens.bearer() {
            return Err(Failure::new(
                "verify",
                "ChatGPT returned an unsupported connection. Sign in again.",
            ));
        }
        let scopes = tokens.scopes();
        let shares = scopes.iter().any(|scope| scope == REQUIRED_SCOPE);
        self.registrations
            .save(Registration {
                client_id: client_id.clone(),
                redirect_uri: Some(sign_in.redirect_uri.to_owned()),
                sharing_enabled: Some(shares),
                subject: Some(claims.subject.clone()),
                email: Some(claims.email.clone()),
                connection_label: None,
            })
            .await?;
        let nothing_active = self.store.read().await?.is_none();
        self.store
            .save(
                Record {
                    client_id: client_id.clone(),
                    access_token: tokens.access_token.clone(),
                    id_token: Some(id_token),
                    issuer: Some(sign_in.discovery.issuer.clone()),
                    refresh_token: tokens.refresh_token.clone(),
                    expires_at: (now_ms() as f64) + tokens.expires_in * 1000.0,
                    earliest_refresh_at: tokens.earliest_refresh_at,
                    scopes,
                    subject: claims.subject,
                    email: claims.email,
                },
                shares || nothing_active,
            )
            .await?;
        if !shares {
            let replaced = sign_in
                .previous
                .is_some_and(|previous| previous.client_id != client_id);
            return Err(Failure::new(
                "sharing",
                if replaced {
                    "Token sharing was not enabled for the new account. Your existing ChatGPT connection is unchanged."
                } else {
                    SHARING_OFF
                },
            ));
        }
        Ok(())
    }

    /// Signs out: the refresh token revoked when OpenAI confirms it, then the connection
    /// forgotten. The answer is what the person reads when the revocation was not confirmed.
    pub async fn logout(&self) -> Result<Option<String>, Failure> {
        let _locked = self.store.lock().await;
        let credentials = self.store.read().await?;
        let mut confirmed = true;
        if let Some((refresh_token, client_id)) = credentials.as_ref().and_then(|record| {
            record
                .refresh_token
                .clone()
                .map(|token| (token, record.client_id.clone()))
        }) {
            for attempt in 0..3 {
                let (accepted, retry) =
                    tokio::time::timeout(REVOKE_TIMEOUT, self.revoke(&refresh_token, &client_id))
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or((false, true));
                confirmed = accepted;
                if confirmed || !retry || attempt == 2 {
                    break;
                }
                let wait = if attempt == 0 { 250 } else { 1000 };
                tokio::time::sleep(Duration::from_millis(wait)).await;
            }
        }
        if let Some(credentials) = credentials {
            self.remove(&credentials.client_id).await?;
        }
        Ok((!confirmed).then(|| {
            "Signed out locally. Remote revocation could not be confirmed. Disconnect the app in ChatGPT Settings."
                .to_owned()
        }))
    }

    /// One revocation: whether OpenAI confirmed it, and whether another try may.
    async fn revoke(&self, refresh_token: &str, client_id: &str) -> Option<(bool, bool)> {
        let discovery = self.discover().await.ok()?;
        let Some(endpoint) = discovery.revocation_endpoint else {
            return Some((false, false));
        };
        let form = vec![
            ("token", refresh_token.to_owned()),
            ("token_type_hint", "refresh_token".to_owned()),
            ("client_id", client_id.to_owned()),
        ];
        let (status, _) = send(endpoint, Some(form), REVOKE_TIMEOUT).await?;
        Some((status == 200, status >= 500))
    }

    /// Forgets a saved registration that never completed a sign-in.
    pub async fn remove_method(&self, method: &str) -> Result<(), Failure> {
        let _locked = self.store.lock().await;
        let saved = self.registrations.read().await?;
        let sessions = self.store.saved().await?;
        let removable = saved
            .profiles
            .iter()
            .find(|profile| format!("{PROFILE_METHOD}{}", profile.client_id) == method)
            .filter(|profile| {
                profile.subject.is_none()
                    && !sessions
                        .sessions
                        .iter()
                        .any(|session| session.client_id == profile.client_id)
            })
            .map(|profile| profile.client_id.clone());
        let Some(client_id) = removable else {
            return Err(Failure::new(
                "removeMethod",
                "Only incomplete ChatGPT connections can be removed.",
            ));
        };
        self.registrations.remove(saved, &client_id).await
    }
}

fn incomplete() -> Failure {
    Failure::new(
        "callback",
        "ChatGPT registration is incomplete. Start sign-in again.",
    )
}

/// Whether two callback addresses differ only in their port.
fn same_callback(original: &str, current: &str) -> bool {
    match (Url::parse(original), Url::parse(current)) {
        (Ok(original), Ok(current)) => {
            original.scheme() == current.scheme()
                && original.host_str() == current.host_str()
                && original.path() == current.path()
        }
        _ => false,
    }
}

/// What a sign-in knows when the browser comes back.
struct SignIn<'a> {
    returned: &'a Url,
    state: &'a str,
    nonce: &'a str,
    verifier: &'a str,
    redirect_uri: &'a str,
    registered: Option<&'a str>,
    saved_registration: Option<&'a Registration>,
    previous: Option<&'a Record>,
    registrations: &'a Registrations,
    discovery: &'a Discovery,
    interaction: &'a Interaction,
}

#[cfg(test)]
mod tests;
