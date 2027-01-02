//! Auth in own mode: the sessions, pairing links and WebSocket tickets own mode issues, and
//! the checks every socket and authenticated route runs, as upstream's `SessionStore`,
//! `PairingGrantStore` and `EnvironmentAuth` do (`apps/server/src/auth`).
//!
//! - **Sessions** are rows in `auth_sessions` with a token signed by
//!   `secrets/server-signing-key.bin` (HMAC-SHA256 over the base64url claims). Checking one
//!   reads its row every time ([`crate::verify`]), since the `t3` CLI and `tern-server
//!   auth` write rows from another process.
//! - **Pairing links** (`pairing`) are one-time codes in `auth_pairing_links`, spent by the
//!   token exchange (`http`).
//! - **DPoP proofs** that authenticate a socket, a route or a renewal are recorded as replay
//!   markers in the secrets folder (`dpop-proof-<hash>.bin`), so each works once.
//! - **Revocation and expiry** close the session's sockets: [`Access::invalidated`] wakes
//!   when a row changes through this process and when the row's expiry passes.
//! - **Paired devices** (`devices`) are listed, revoked and let in by a local administrator
//!   (`admin`), and each ends its own session when it signs out (`http`).
//!
//! What is not here yet: the other access management routes (`GET /api/auth/session`, pairing
//! link revocation, connect devices), the access stream, browser session cookies, startup
//! pairing links and MCP OAuth. See `docs/server-orchestration.md` ("Auth in own mode").

pub mod admin;
pub mod client;
pub mod devices;
pub mod http;
pub mod pairing;

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rusqlite::OptionalExtension;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value, json};
use tokio::sync::broadcast;

use crate::dpop::Proof;
use crate::{
    self as auth, Cause, Failure, Refusal, SIGNING_KEY, SessionRow, Sessions, Undecided, Upgrade,
    Verified,
};
pub use client::Client;
use tern_server_store::db::Database;
use tern_server_store::secrets;
use tern_server_wire::encoding::{base64url_encode, sha256_base64url};
use tern_server_wire::time::iso;

/// `AuthStandardClientScopes`: what a pairing link grants unless told otherwise.
pub const STANDARD_SCOPES: &[&str] = &[
    "orchestration:read",
    "orchestration:operate",
    "settings:write",
    "providers:manage",
    "environment:maintain",
    "preview:operate",
    "diagnostics:read",
    "terminal:read",
    "terminal:operate",
    "source-control:write",
    "filesystem:read",
    "filesystem:write",
    "relay:read",
    "access:read",
    "access:write",
    "relay:write",
];

/// `AuthGrantScope`: every scope but `review:write`, which no client may be granted.
pub const GRANT_SCOPES: &[&str] = &[
    "orchestration:read",
    "orchestration:operate",
    "settings:write",
    "providers:manage",
    "environment:maintain",
    "preview:operate",
    "diagnostics:read",
    "terminal:read",
    "terminal:operate",
    "filesystem:read",
    "filesystem:write",
    "source-control:write",
    "access:read",
    "access:write",
    "relay:read",
    "relay:write",
    "relay:configure",
];

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// `DEFAULT_SESSION_TTL`.
pub const SESSION_TTL_MS: i64 = 30 * DAY_MS;
/// A DPoP session's token lasts an hour (`RENEWABLE_ACCESS_TOKEN_TTL`) ...
pub const RENEWABLE_TOKEN_TTL_MS: i64 = 60 * 60 * 1000;
/// ... and renews while its row's 30 days last (`RENEWABLE_SESSION_WINDOW`).
pub const RENEWAL_WINDOW_MS: i64 = 30 * DAY_MS;
/// `DEFAULT_WEBSOCKET_TOKEN_TTL`.
pub const TICKET_TTL_MS: i64 = 5 * 60 * 1000;
/// `DPOP_REPLAY_MARKER_PREFIX`.
const REPLAY_MARKER_PREFIX: &str = "dpop-proof-";
/// `REPLAY_MARKER_MAX_AGE`: a proof older than this fails its time check anyway.
const REPLAY_MARKER_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// How often old markers are pruned.
pub const REPLAY_MARKER_PRUNE_EVERY: Duration = Duration::from_secs(60 * 60);
/// The subject `t3 auth session issue` gives a session (`DEFAULT_SESSION_SUBJECT`).
pub const CLI_SUBJECT: &str = "cli-issued-session";
/// The subject of the session tern's app gets from the own mode it starts (`--app-session`).
pub const APP_SUBJECT: &str = "tern-app-session";

/// What a session is issued with (`SessionStore.issue`).
pub struct Issue<'a> {
    pub subject: &'a str,
    pub scopes: &'a [String],
    /// `bearer-access-token` or `dpop-access-token`.
    pub method: &'a str,
    pub ttl_ms: i64,
    /// A renewable session's row lasts this long, and its token [`Issue::ttl_ms`].
    pub renewal_window_ms: Option<i64>,
    pub proof_key: Option<&'a str>,
    pub client: &'a Client,
}

/// A session just issued.
#[derive(Debug, Clone)]
pub struct Issued {
    pub session_id: String,
    pub token: String,
    /// When the token expires.
    pub expires_at_ms: i64,
    pub scopes: Vec<String>,
    pub proof_key: Option<String>,
}

/// Why an operation failed.
#[derive(Debug)]
pub enum Error {
    /// The credential is refused, as upstream refuses it.
    Refused(Refusal),
    /// Reading or writing the store failed.
    Store(String),
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.to_string())
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Store(error.to_string())
    }
}

fn refused(cause: Cause) -> Error {
    Error::Refused(Refusal::new(cause))
}

/// An MCP client session `/mcp` admitted (`McpClientSession`).
pub struct McpClient {
    pub session_id: String,
    pub label: String,
    /// `read-only`, or the runtime mode its writes are capped at.
    pub access: String,
}

pub struct Access {
    db: Arc<Database>,
    secrets_dir: PathBuf,
    key: Mutex<Option<Arc<[u8]>>>,
    /// Session ids whose rows changed through this process: revoked, renewed or replaced.
    changes: broadcast::Sender<String>,
    /// Sockets open per session, for `last_connected_at`.
    connected: Mutex<HashMap<String, usize>>,
}

impl Access {
    pub fn new(db: Arc<Database>, state_dir: &Path) -> Arc<Self> {
        Arc::new(Self {
            db,
            secrets_dir: secrets::dir(state_dir),
            key: Mutex::new(None),
            changes: broadcast::channel(256).0,
            connected: Mutex::new(HashMap::new()),
        })
    }

    /// The key that signs session tokens and tickets, made on first use.
    fn key(&self) -> io::Result<Arc<[u8]>> {
        let mut key = self.key.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(key) = key.as_ref() {
            return Ok(key.clone());
        }
        let loaded: Arc<[u8]> = secrets::get_or_create(&self.secrets_dir, SIGNING_KEY, 32)?.into();
        *key = Some(loaded.clone());
        Ok(loaded)
    }

    /// `<base64url claims>.<base64url HMAC>`, as `PayloadSigner` signs.
    fn sign(&self, claims: &Map<String, Value>) -> io::Result<String> {
        let payload = base64url_encode(Value::Object(claims.clone()).to_string().as_bytes());
        let key = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, &self.key()?);
        let tag = aws_lc_rs::hmac::sign(&key, payload.as_bytes());
        Ok(format!("{payload}.{}", base64url_encode(tag.as_ref())))
    }

    /// `SessionStore.issue`: writes the row and signs its token.
    pub fn issue(&self, input: &Issue<'_>, now_ms: i64) -> Result<Issued, Error> {
        let session_id = uuid::Uuid::new_v4().to_string();
        let expires_at_ms = now_ms + input.ttl_ms;
        let row_expires_at_ms = input
            .renewal_window_ms
            .map_or(expires_at_ms, |window| now_ms + window);
        // The claims in `SessionClaims`'s order, as its encoder writes them.
        let mut claims = Map::new();
        claims.insert("v".into(), json!(1));
        claims.insert("kind".into(), json!("session"));
        claims.insert("sid".into(), json!(session_id));
        claims.insert("sub".into(), json!(input.subject));
        claims.insert("scopes".into(), json!(input.scopes));
        claims.insert("method".into(), json!(input.method));
        if let Some(key) = input.proof_key {
            claims.insert("jkt".into(), json!(key));
        }
        if input.renewal_window_ms.is_some() {
            claims.insert("rnw".into(), json!(1));
        }
        claims.insert("iat".into(), json!(now_ms));
        claims.insert("exp".into(), json!(expires_at_ms));
        let token = self.sign(&claims)?;
        let client = input.client;
        self.db.write(|transaction| {
            transaction.execute(
                "INSERT INTO auth_sessions (session_id, subject, scopes, method, client_label, \
                 client_ip_address, client_user_agent, client_device_type, client_os, \
                 client_browser, issued_at, expires_at, revoked_at, proof_key_thumbprint) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, ?13)",
                rusqlite::params![
                    session_id,
                    input.subject,
                    json!(input.scopes).to_string(),
                    input.method,
                    client.label,
                    client.ip_address,
                    client.user_agent,
                    client.device_type,
                    client.os,
                    client.browser,
                    iso(now_ms),
                    iso(row_expires_at_ms),
                    input.proof_key,
                ],
            )
        })?;
        Ok(Issued {
            session_id,
            token,
            expires_at_ms,
            scopes: input.scopes.to_vec(),
            proof_key: input.proof_key.map(str::to_owned),
        })
    }

    /// A session as `t3 auth session issue` makes one: the standard scopes for 30 days, for
    /// development and tests.
    pub fn issue_cli_session(&self, label: &str, now_ms: i64) -> Result<Issued, Error> {
        let scopes: Vec<String> = STANDARD_SCOPES.iter().map(|&scope| scope.into()).collect();
        let client = Client {
            label: Some(label.to_owned()),
            device_type: "bot".into(),
            ..Client::default()
        };
        self.issue(
            &Issue {
                subject: CLI_SUBJECT,
                scopes: &scopes,
                method: "bearer-access-token",
                ttl_ms: SESSION_TTL_MS,
                renewal_window_ms: None,
                proof_key: None,
                client: &client,
            },
            now_ms,
        )
    }

    /// The session tern's app connects with to the own mode it started: the standard scopes for
    /// 30 days. The app asks for one at every start and keeps it only for that run, so the
    /// sessions earlier starts got are revoked first.
    pub fn issue_app_session(&self, now_ms: i64) -> Result<Issued, Error> {
        let earlier: Vec<String> = self.db.read(|transaction| {
            transaction
                .prepare(
                    "SELECT session_id FROM auth_sessions WHERE subject = ?1 \
                     AND revoked_at IS NULL",
                )?
                .query_map([APP_SUBJECT], |row| row.get(0))?
                .collect()
        })?;
        for session_id in earlier {
            self.revoke(&session_id, now_ms)?;
        }
        let scopes: Vec<String> = STANDARD_SCOPES.iter().map(|&scope| scope.into()).collect();
        let client = Client {
            label: Some("tern".to_owned()),
            device_type: "desktop".into(),
            ..Client::default()
        };
        self.issue(
            &Issue {
                subject: APP_SUBJECT,
                scopes: &scopes,
                method: "bearer-access-token",
                ttl_ms: SESSION_TTL_MS,
                renewal_window_ms: None,
                proof_key: None,
                client: &client,
            },
            now_ms,
        )
    }

    /// `SessionStore.renew`: a renewable DPoP session's next token, bound to the key that
    /// signed `proof`, which it records. The row's expiry moves to a new window.
    pub fn renew(&self, token: &str, proof: &Proof, now_ms: i64) -> Result<Issued, Error> {
        let claims = auth::session_claims(token, self).map_err(failure)?;
        // The token's own expiry is ignored: the row's is the renewal window.
        if !claims.renewable || claims.jkt.as_deref() != Some(proof.thumbprint.as_str()) {
            return Err(refused(Cause::NotRenewable));
        }
        let row = self
            .row(&claims.session_id)
            .map_err(|_| Error::Store("the session row did not read".into()))?
            .ok_or_else(|| refused(Cause::UnknownSession))?;
        if row.revoked {
            return Err(refused(Cause::Revoked));
        }
        if row.expires_at_ms <= now_ms {
            return Err(refused(Cause::SessionExpired));
        }
        self.consume(proof, now_ms)?;
        let expires_at_ms = now_ms + RENEWABLE_TOKEN_TTL_MS;
        let extended = self.db.write(|transaction| {
            transaction.execute(
                "UPDATE auth_sessions SET expires_at = ?1 WHERE session_id = ?2 \
                 AND revoked_at IS NULL AND expires_at > ?3",
                rusqlite::params![
                    iso(now_ms + RENEWAL_WINDOW_MS),
                    claims.session_id,
                    iso(now_ms)
                ],
            )
        })?;
        // A revoke can land between the read above and the update.
        if extended == 0 {
            return Err(refused(Cause::NotRenewable));
        }
        // Decoding keeps only the schema's claims, in its order; the encoder writes them so.
        let mut renewed = Map::new();
        for key in [
            "v", "kind", "sid", "sub", "scopes", "method", "jkt", "rtc", "plk", "rnw",
        ] {
            if let Some(value) = claims.claims.get(key) {
                renewed.insert(key.into(), value.clone());
            }
        }
        renewed.insert("iat".into(), json!(now_ms));
        renewed.insert("exp".into(), json!(expires_at_ms));
        let token = self.sign(&renewed)?;
        let _ = self.changes.send(claims.session_id.clone());
        Ok(Issued {
            session_id: claims.session_id,
            token,
            expires_at_ms,
            scopes: row.scopes,
            proof_key: Some(proof.thumbprint.clone()),
        })
    }

    /// `SessionStore.issueWebSocketToken`: a five-minute ticket for `session_id`, for the route
    /// `audience` names, bound to `proof_key` when given.
    pub fn issue_ticket(
        &self,
        session_id: &str,
        audience: Option<&str>,
        proof_key: Option<&str>,
        now_ms: i64,
    ) -> Result<(String, i64), Error> {
        let expires_at_ms = now_ms + TICKET_TTL_MS;
        let mut claims = Map::new();
        claims.insert("v".into(), json!(1));
        claims.insert("kind".into(), json!("websocket"));
        claims.insert("sid".into(), json!(session_id));
        if let Some(audience) = audience {
            claims.insert("aud".into(), json!(audience));
        }
        if let Some(key) = proof_key {
            claims.insert("jkt".into(), json!(key));
        }
        claims.insert("iat".into(), json!(now_ms));
        claims.insert("exp".into(), json!(expires_at_ms));
        Ok((self.sign(&claims)?, expires_at_ms))
    }

    /// Records a proof so it cannot be used again, as `checkRequestDpopProof`'s `consume`
    /// does: a marker named for its key and `jti`, made only if none exists.
    pub fn consume(&self, proof: &Proof, now_ms: i64) -> Result<(), Error> {
        let key = sha256_base64url(format!("{}:{}", proof.thumbprint, proof.jti).as_bytes());
        let marker = format!(
            "thumbprint={}\njti={}\niat={}\nconsumedAt={}",
            proof.thumbprint,
            proof.jti,
            proof.iat,
            iso(now_ms)
        );
        match secrets::create(
            &self.secrets_dir,
            &format!("{REPLAY_MARKER_PREFIX}{key}"),
            marker.as_bytes(),
        ) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                Err(refused(Cause::Replay))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// `pruneExpiredReplayMarkers`: removes replay markers older than a day. Returns how many.
    pub fn prune_replay_markers(&self) -> usize {
        let Ok(entries) = std::fs::read_dir(&self.secrets_dir) else {
            return 0;
        };
        let cutoff = std::time::SystemTime::now() - REPLAY_MARKER_MAX_AGE;
        entries
            .flatten()
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with(REPLAY_MARKER_PREFIX)
                    && name.ends_with(".bin")
                    && entry
                        .metadata()
                        .and_then(|metadata| metadata.modified())
                        .is_ok_and(|modified| modified < cutoff)
                    && std::fs::remove_file(entry.path()).is_ok()
            })
            .count()
    }

    /// Authenticates a socket upgrade (`authenticateWebSocketUpgrade`) and records the proof it
    /// carried. What Rust cannot decide as upstream would, such as a cookie, is refused.
    pub fn authenticate_upgrade(&self, upgrade: &Upgrade, now_ms: i64) -> Result<Verified, Error> {
        let (verified, proof) = auth::verify_proven(upgrade, self, now_ms).map_err(failure)?;
        if let Some(proof) = proof {
            self.consume(&proof, now_ms)?;
        }
        Ok(verified)
    }

    /// Authenticates a media request to `method`, such as the device hub's
    /// (`authenticateMediaRequest`): a media ticket or the request's credential, its proof
    /// recorded.
    pub fn authenticate_media(
        &self,
        upgrade: &Upgrade,
        method: &str,
        now_ms: i64,
    ) -> Result<Verified, Error> {
        let (verified, proof) =
            auth::verify_media(upgrade, self, now_ms, method).map_err(failure)?;
        if let Some(proof) = proof {
            self.consume(&proof, now_ms)?;
        }
        Ok(verified)
    }

    /// Authenticates an HTTP request to `method` (`authenticateRequest`), recording its proof.
    /// Returns the session's proof key too, which a ticket for `/ws` binds.
    pub fn authenticate_request(
        &self,
        upgrade: &Upgrade,
        method: &str,
        now_ms: i64,
    ) -> Result<(Verified, Option<String>), Error> {
        let (verified, proof) =
            auth::verify_request(upgrade, self, now_ms, method).map_err(failure)?;
        let key = match proof {
            Some(proof) => {
                self.consume(&proof, now_ms)?;
                Some(proof.thumbprint)
            }
            None => None,
        };
        Ok((verified, key))
    }

    /// `authenticateMcpClient`: an MCP client session's bearer token, for `/mcp`. `None` for any
    /// other credential. A peer link's session is refused, since own mode has no linked
    /// environments.
    pub fn authenticate_mcp_client(&self, token: &str, now_ms: i64) -> Option<McpClient> {
        let (verified, claims) = auth::verify_session_token(token, self, now_ms).ok()?;
        let method = claims.claims.get("method").and_then(Value::as_str);
        if claims.subject != auth::MCP_CLIENT_SUBJECT
            || method != Some("bearer-access-token")
            || claims.peer_link
        {
            return None;
        }
        let label: Option<String> = self
            .db
            .read(|transaction| {
                transaction
                    .query_row(
                        "SELECT client_label FROM auth_sessions WHERE session_id = ?1",
                        [&verified.session_id],
                        |row| row.get(0),
                    )
                    .optional()
            })
            .ok()
            .flatten()
            .flatten();
        let access = if verified
            .scopes
            .iter()
            .any(|scope| scope == "orchestration:operate")
        {
            claims
                .claims
                .get("rtc")
                .and_then(Value::as_str)
                .unwrap_or("approval-required")
                .to_owned()
        } else {
            "read-only".to_owned()
        };
        Some(McpClient {
            session_id: verified.session_id,
            label: label.unwrap_or_else(|| "MCP client".to_owned()),
            access,
        })
    }

    /// Whether a session is the one tern's app got from the own mode it runs. One that cannot be
    /// read is not.
    pub fn is_app_session(&self, session_id: &str) -> bool {
        let subject = self.db.snapshot(|transaction| {
            transaction
                .query_row(
                    "SELECT subject FROM auth_sessions WHERE session_id = ?1 \
                     AND revoked_at IS NULL",
                    [session_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()
        });
        subject
            .inspect_err(|error| tracing::warn!(%error, "could not read whose session asks"))
            .is_ok_and(|subject| subject.as_deref() == Some(APP_SUBJECT))
    }

    /// `clientSessionLabel`: what others read a client session is called: its label, or its browser
    /// and system. A session that cannot be read has no better name than what it is.
    pub fn client_name(&self, session_id: &str) -> String {
        let named = |row: &rusqlite::Row<'_>| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        };
        let client = self.db.snapshot(|transaction| {
            transaction
                .query_row(
                    "SELECT client_label, client_browser, client_os FROM auth_sessions \
                     WHERE session_id = ?1",
                    [session_id],
                    named,
                )
                .optional()
        });
        let (label, browser, os) = client
            .inspect_err(|error| tracing::warn!(%error, "could not read a client's name"))
            .ok()
            .flatten()
            .unwrap_or_default();
        name(label, browser, os)
    }

    /// Whether a session may still be used, and with it what it was handed, such as an asset's
    /// address. One that cannot be read may not.
    pub fn is_live(&self, session_id: &str, now_ms: i64) -> bool {
        match self.row(session_id) {
            Ok(row) => row.is_some_and(|row| !row.revoked && row.expires_at_ms > now_ms),
            Err(why) => {
                tracing::warn!(?why, "could not read whether a session is live");
                false
            }
        }
    }

    /// `SessionStore.revoke`: marks the session revoked and closes its sockets. False when it
    /// was revoked already or is unknown.
    pub fn revoke(&self, session_id: &str, now_ms: i64) -> Result<bool, Error> {
        let revoked = self.db.write(|transaction| {
            transaction.execute(
                "UPDATE auth_sessions SET revoked_at = ?1 WHERE session_id = ?2 \
                 AND revoked_at IS NULL",
                rusqlite::params![iso(now_ms), session_id],
            )
        })?;
        if revoked > 0 {
            let _ = self.changes.send(session_id.to_owned());
        }
        Ok(revoked > 0)
    }

    /// `markConnected`: the first socket of a session records when it connected.
    pub fn mark_connected(&self, session_id: &str, now_ms: i64) {
        let first = {
            let mut connected = self
                .connected
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let count = connected.entry(session_id.to_owned()).or_default();
            *count += 1;
            *count == 1
        };
        if first {
            let written = self.db.write(|transaction| {
                transaction.execute(
                    "UPDATE auth_sessions SET last_connected_at = ?1 WHERE session_id = ?2 \
                     AND revoked_at IS NULL",
                    rusqlite::params![iso(now_ms), session_id],
                )
            });
            if let Err(error) = written {
                tracing::warn!(%error, "could not record a session's connection");
            }
        }
    }

    pub fn mark_disconnected(&self, session_id: &str) {
        let mut connected = self
            .connected
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = connected.get_mut(session_id) {
            *count -= 1;
            if *count == 0 {
                connected.remove(session_id);
            }
        }
    }

    /// Resolves once the session can no longer hold a socket (`awaitInvalidation`): its row is
    /// gone or revoked, or its expiry passed. Revocations through this process wake it at once;
    /// one written by another process is seen when the row's expiry comes or the next change
    /// through this process wakes it.
    pub async fn invalidated(self: Arc<Self>, session_id: String) {
        // Subscribe before reading: a revocation can race with the upgrade.
        let mut changes = self.changes.subscribe();
        loop {
            let access = self.clone();
            let id = session_id.clone();
            let row = tokio::task::spawn_blocking(move || access.row(&id)).await;
            let Ok(Ok(Some(row))) = row else { return };
            if row.revoked {
                return;
            }
            let now_ms = jiff::Timestamp::now().as_millisecond();
            let remaining = row.expires_at_ms - now_ms;
            if remaining <= 0 {
                return;
            }
            let sleep = tokio::time::sleep(Duration::from_millis(remaining as u64));
            tokio::pin!(sleep);
            loop {
                tokio::select! {
                    () = &mut sleep => break,
                    change = changes.recv() => match change {
                        Ok(id) if id == session_id => break,
                        Ok(_) => {}
                        Err(broadcast::error::RecvError::Lagged(_)) => break,
                        Err(broadcast::error::RecvError::Closed) => return,
                    },
                }
            }
        }
    }
}

/// What a client is called: its label, or its browser and system, or what it is.
fn name(label: Option<String>, browser: Option<String>, os: Option<String>) -> String {
    label.unwrap_or_else(|| {
        let parts: Vec<String> = [browser, os].into_iter().flatten().collect();
        if parts.is_empty() {
            "tern client".to_owned()
        } else {
            parts.join(" on ")
        }
    })
}

/// A verification failure as own mode answers it: what Rust cannot decide is refused.
fn failure(failure: Failure) -> Error {
    match failure {
        Failure::Refused(refusal) => Error::Refused(refusal),
        Failure::Undecided(Undecided::Store | Undecided::Row) => {
            Error::Store("the session store did not read".into())
        }
        Failure::Undecided(_) => refused(Cause::BadSignature),
    }
}

impl Sessions for Access {
    fn signing_key(&self) -> Result<Arc<[u8]>, Undecided> {
        self.key().map_err(|_| Undecided::Store)
    }

    fn row(&self, session_id: &str) -> Result<Option<SessionRow>, Undecided> {
        let columns = self
            .db
            .snapshot(|transaction| {
                transaction
                    .query_row(
                        "SELECT session_id, subject, scopes, method, client_label, \
                         client_ip_address, client_user_agent, client_device_type, client_os, \
                         client_browser, issued_at, expires_at, last_connected_at, revoked_at \
                         FROM auth_sessions WHERE session_id = ?1",
                        [session_id],
                        |row| (0..14).map(|i| row.get::<_, SqlValue>(i)).collect(),
                    )
                    .optional()
            })
            .map_err(|_: rusqlite::Error| Undecided::Store)?;
        columns
            .map(|columns: Vec<SqlValue>| auth::decode_row(&columns).ok_or(Undecided::Row))
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_start_of_the_app_revokes_the_session_the_last_one_got() {
        let state = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open(state.path()).unwrap());
        let access = Access::new(db.clone(), state.path());
        let cli = access.issue_cli_session("cli", 1).unwrap();
        let first = access.issue_app_session(1).unwrap();
        let second = access.issue_app_session(2).unwrap();
        let revoked = |session: &str| -> bool {
            db.read(|transaction| {
                transaction.query_row(
                    "SELECT revoked_at IS NOT NULL FROM auth_sessions WHERE session_id = ?1",
                    [session],
                    |row| row.get(0),
                )
            })
            .unwrap()
        };
        assert!(revoked(&first.session_id));
        assert!(!revoked(&second.session_id));
        assert!(!revoked(&cli.session_id), "other sessions stay");
    }

    #[test]
    fn a_client_is_called_by_its_label_or_its_browser_and_system() {
        let state = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open(state.path()).unwrap());
        let access = Access::new(db, state.path());
        let name = |label: Option<&str>, browser: Option<&str>, os: Option<&str>| {
            let client = Client {
                label: label.map(str::to_owned),
                browser: browser.map(str::to_owned),
                os: os.map(str::to_owned),
                ..Client::default()
            };
            let issued = access.issue(
                &Issue {
                    subject: "client",
                    scopes: &[],
                    method: "bearer-access-token",
                    ttl_ms: 1_000,
                    renewal_window_ms: None,
                    proof_key: None,
                    client: &client,
                },
                1,
            );
            access.client_name(&issued.unwrap().session_id)
        };
        assert_eq!(name(Some("Desk"), Some("Safari"), Some("macOS")), "Desk");
        assert_eq!(name(None, Some("Safari"), Some("macOS")), "Safari on macOS");
        assert_eq!(name(None, None, Some("macOS")), "macOS");
        assert_eq!(name(None, None, None), "tern client");
        assert_eq!(access.client_name("gone"), "tern client");
    }

    #[test]
    fn a_proof_is_accepted_once_and_old_markers_are_pruned() {
        let state = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open(state.path()).unwrap());
        let access = Access::new(db, state.path());
        let proof = Proof {
            thumbprint: "key".into(),
            jti: "proof-1".into(),
            iat: 0,
        };
        access.consume(&proof, 0).unwrap();
        assert!(matches!(
            access.consume(&proof, 0),
            Err(Error::Refused(refusal)) if refusal.cause == Cause::Replay
        ));
        assert_eq!(access.prune_replay_markers(), 0);
        for entry in std::fs::read_dir(secrets::dir(state.path()))
            .unwrap()
            .flatten()
        {
            let old = std::time::SystemTime::now() - REPLAY_MARKER_MAX_AGE * 2;
            std::fs::File::options()
                .write(true)
                .open(entry.path())
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        assert_eq!(access.prune_replay_markers(), 1);
        access.consume(&proof, 0).unwrap();
    }
}
