//! Verifies the credential a `/ws` upgrade or an HTTP request carried, as
//! upstream does: the session the credential names and its scopes, read from
//! the signing key (`secrets/server-signing-key.bin`) and the session's
//! `auth_sessions` row ([`Sessions`], which own mode implements in
//! `own::access`). Own mode records the DPoP proofs it checked against
//! replay and closes a socket when its session is revoked or expires.
//!
//! Every check follows upstream at `UPSTREAM_REF`:
//! `authenticateWebSocketUpgrade` and `authenticateRequest` in
//! `apps/server/src/auth/EnvironmentAuth.ts`, `verify` and
//! `verifyWebSocketToken` in `SessionStore.ts`, and `verifyDpopProof` in
//! `packages/shared/src/dpop.ts`. A refusal carries the reason upstream
//! answers a refused upgrade with (401 `auth_invalid`).

pub mod access;
pub mod dpop;
pub mod remote;
pub mod scopes;
pub use tern_server_wire::encoding;

use std::sync::Arc;

use hyper::HeaderMap;
use hyper::header::{self, HeaderValue};
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value};

use dpop::{DpopFailure, ProofError};
use encoding::base64url;
use tern_server_files::wire::js_trim;

/// The secret that signs session tokens and WebSocket tickets.
pub const SIGNING_KEY: &str = "server-signing-key";

/// MCP client sessions authenticate only on `/mcp` (`MCP_CLIENT_SUBJECT`).
pub const MCP_CLIENT_SUBJECT: &str = "mcp-client";
/// Sessions of the reusable development token, which only upstream knows.
const DEV_SESSION_PREFIX: &str = "dev-auth-";
/// The route a ticket is checked for: `/ws` is the `rpc` route.
const TICKET_USE: &str = "rpc";
/// The use of a ticket for the media routes, such as the device hub.
const MEDIA_TICKET_USE: &str = "media";

/// `AuthEnvironmentScope` in `packages/contracts/src/auth.ts`.
const SCOPES: &[&str] = &[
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
    "review:write",
    "source-control:write",
    "access:read",
    "access:write",
    "relay:read",
    "relay:write",
    "relay:configure",
];
/// `ServerAuthSessionMethod`.
const SESSION_METHODS: &[&str] = &[
    "browser-session-cookie",
    "bearer-access-token",
    "dpop-access-token",
];
/// `AuthClientMetadataDeviceType`.
const DEVICE_TYPES: &[&str] = &["desktop", "mobile", "tablet", "bot", "unknown"];
/// `RuntimeMode`.
const RUNTIME_MODES: &[&str] = &[
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];

/// The latest time a JavaScript `Date` holds, in milliseconds.
const MAX_DATE_MS: f64 = 8.64e15;

/// A `/ws` upgrade request, read as upstream reads it.
#[derive(Debug, Clone)]
pub struct Upgrade {
    /// `requestUrl`: the request's absolute URL, from `Host` and
    /// `X-Forwarded-Proto`.
    url: Option<url::Url>,
    /// The first `Authorization` header; Node keeps only the first.
    authorization: Option<String>,
    /// `DPoP` headers, joined as Node joins repeated headers.
    dpop: Option<String>,
    /// A cookie that may be upstream's session cookie. Its name depends on
    /// upstream's configuration, so only upstream can tell which it reads.
    session_cookie: bool,
    /// A header Node would read as Latin-1 text but is not ASCII here.
    unreadable: bool,
}

impl Upgrade {
    /// The request's URL, as `requestUrl` builds it.
    pub fn url(&self) -> Option<&url::Url> {
        self.url.as_ref()
    }

    pub fn read(headers: &HeaderMap, path_and_query: &str) -> Self {
        let mut unreadable = false;
        let mut text = |value: &HeaderValue| match value.to_str() {
            Ok(text) => Some(text.to_owned()),
            Err(_) => {
                unreadable = true;
                None
            }
        };
        let authorization = headers.get(header::AUTHORIZATION).and_then(&mut text);
        let joined =
            |name: &str, separator: &str, text: &mut dyn FnMut(&HeaderValue) -> Option<String>| {
                let values: Vec<String> = headers.get_all(name).iter().filter_map(text).collect();
                (!values.is_empty()).then(|| values.join(separator))
            };
        let dpop = joined("dpop", ", ", &mut text);
        let forwarded_proto = joined("x-forwarded-proto", ", ", &mut text);
        let host = headers.get(header::HOST).and_then(&mut text);
        let cookie = joined("cookie", "; ", &mut text);
        let session_cookie = cookie.is_some_and(|cookie| {
            cookie.split(';').any(|pair| {
                let name = js_trim(pair.split('=').next().unwrap_or_default());
                ["tern_session", "t3_session", "t3_dev_session_"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
            })
        });
        Self {
            url: request_url(host.as_deref(), forwarded_proto.as_deref(), path_and_query),
            authorization,
            dpop,
            session_cookie,
            unreadable,
        }
    }
}

/// `requestUrl` in `apps/server/src/requestUrl.ts`: Effect's `toURL` on
/// plain HTTP, made `https` by `X-Forwarded-Proto: https`.
fn request_url(host: Option<&str>, forwarded_proto: Option<&str>, path: &str) -> Option<url::Url> {
    let protocol = if forwarded_proto == Some("https") {
        "https"
    } else {
        "http"
    };
    let base = url::Url::parse(&format!("{protocol}://{}", host.unwrap_or("localhost"))).ok()?;
    // Effect prefixes paths with `.` so a leading `//` cannot replace the host.
    match path.strip_prefix('/') {
        Some(_) => base.join(&format!(".{path}")).ok(),
        None => base.join(path).ok(),
    }
}

/// The session a credential names, as upstream verified it.
#[derive(Debug, Clone, PartialEq)]
pub struct Verified {
    pub session_id: String,
    /// Whose session it is, such as [`access::APP_SUBJECT`].
    pub subject: String,
    /// The scopes upstream gives the socket: the row's, not the token's.
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// Upstream refuses this credential.
    Refused(Refusal),
    /// Rust cannot decide as upstream would, which own mode refuses (`own::access`).
    Undecided(Undecided),
}

/// Why Rust cannot decide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Undecided {
    /// A cookie that may be upstream's session cookie came along.
    Cookie,
    /// A header was not ASCII.
    Unreadable,
    /// The reusable development token, which only upstream knows.
    DevSession,
    /// The signing key or the session row did not read.
    Store,
    /// A session row upstream cannot decode either (it fails with a 500).
    Row,
    /// No URL could be built from the request.
    Url,
}

/// A refusal, as upstream reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub cause: Cause,
    pub dpop: Option<DpopFailure>,
}

/// Which of upstream's errors refused the credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    MissingCredential,
    MalformedToken,
    BadSignature,
    BadPayload,
    BadExpiration,
    Expired,
    UnknownSession,
    Revoked,
    SessionExpired,
    McpClient,
    /// A ticket issued for another route.
    WrongUse,
    /// A proof-bound token or ticket without its DPoP proof.
    ProofRequired,
    /// DPoP authorization with a token bound to no key.
    UnboundToken,
    Proof(ProofError),
    /// A DPoP proof used before; only own mode records proofs.
    Replay,
    /// A renewal of a token not issued as renewable, or for another key.
    NotRenewable,
    /// The session of tern's app on this computer, presented from another one.
    LocalOnly,
}

impl Refusal {
    pub fn new(cause: Cause) -> Self {
        let dpop = match cause {
            Cause::ProofRequired | Cause::UnboundToken => Some(DpopFailure::InvalidProof),
            Cause::Proof(error) => Some(error.failure()),
            Cause::Replay => Some(DpopFailure::Replay),
            _ => None,
        };
        Self { cause, dpop }
    }

    /// The `reason` of upstream's 401 answer.
    pub fn reason(&self) -> &'static str {
        match self.cause {
            Cause::MissingCredential => "missing_credential",
            _ => "invalid_credential",
        }
    }
}

fn refuse<T>(cause: Cause) -> Result<T, Failure> {
    Err(Failure::Refused(Refusal::new(cause)))
}

/// An `auth_sessions` row, decoded as `AuthSessionDbRow` decodes it.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub subject: String,
    pub scopes: Vec<String>,
    pub expires_at_ms: i64,
    pub revoked: bool,
}

/// What verification reads: the signing key and the session rows.
pub trait Sessions {
    fn signing_key(&self) -> Result<Arc<[u8]>, Undecided>;
    fn row(&self, session_id: &str) -> Result<Option<SessionRow>, Undecided>;
}

/// Decodes a row's columns in `getSessionRowById`'s order.
pub fn decode_row(columns: &[SqlValue]) -> Option<SessionRow> {
    let text = |i: usize| match columns.get(i)? {
        SqlValue::Text(text) => Some(text.as_str()),
        _ => None,
    };
    let nullable = |i: usize| match columns.get(i)? {
        SqlValue::Null => Some(None),
        SqlValue::Text(text) => Some(Some(text.as_str())),
        _ => None,
    };
    let time = |text: &str| -> Option<i64> {
        Some(text.parse::<jiff::Timestamp>().ok()?.as_millisecond())
    };
    trimmed_non_empty(text(0)?)?;
    let subject = text(1)?.to_owned();
    let scopes = scopes(&serde_json::from_str(text(2)?).ok()?)?;
    if !SESSION_METHODS.contains(&text(3)?) || !DEVICE_TYPES.contains(&text(7)?) {
        return None;
    }
    for i in [4, 5, 6, 8, 9] {
        nullable(i)?;
    }
    time(text(10)?)?;
    let expires_at_ms = time(text(11)?)?;
    if let Some(connected) = nullable(12)? {
        time(connected)?;
    }
    let revoked_at = nullable(13)?;
    if let Some(revoked_at) = revoked_at {
        time(revoked_at)?;
    }
    Some(SessionRow {
        subject,
        scopes,
        expires_at_ms,
        revoked: revoked_at.is_some(),
    })
}

/// `TrimmedNonEmptyString`: the trimmed text, when any is left.
fn trimmed_non_empty(text: &str) -> Option<String> {
    let trimmed = js_trim(text);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// `AuthEnvironmentScopes`: every entry a known scope.
fn scopes(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|scope| {
            scope
                .as_str()
                .filter(|scope| SCOPES.contains(scope))
                .map(str::to_owned)
        })
        .collect()
}

/// Verifies the credential `upgrade` carried as upstream would at `now_ms`.
pub fn verify(
    upgrade: &Upgrade,
    sessions: &impl Sessions,
    now_ms: i64,
) -> Result<Verified, Failure> {
    verify_proven(upgrade, sessions, now_ms).map(|(verified, _)| verified)
}

/// [`verify`], with the DPoP proof it checked, which own mode records so it cannot be used
/// again (`authenticateWebSocketUpgrade`).
pub fn verify_proven(
    upgrade: &Upgrade,
    sessions: &impl Sessions,
    now_ms: i64,
) -> Result<(Verified, Option<dpop::Proof>), Failure> {
    check(upgrade, sessions, now_ms, "GET", Some(TICKET_USE))
}

/// Verifies a media request as `authenticateWebSocketUpgrade(request, "media")` does: a ticket
/// issued for media, or else the request's own credential as `authenticateRequest` reads it.
pub fn verify_media(
    upgrade: &Upgrade,
    sessions: &impl Sessions,
    now_ms: i64,
    method: &str,
) -> Result<(Verified, Option<dpop::Proof>), Failure> {
    check(upgrade, sessions, now_ms, method, Some(MEDIA_TICKET_USE))
}

/// Verifies the credential of an HTTP request to `method` as `authenticateRequest` does: a
/// bearer or DPoP token, never a WebSocket ticket, with the proof a DPoP token needs.
pub fn verify_request(
    upgrade: &Upgrade,
    sessions: &impl Sessions,
    now_ms: i64,
    method: &str,
) -> Result<(Verified, Option<dpop::Proof>), Failure> {
    check(upgrade, sessions, now_ms, method, None)
}

fn check(
    upgrade: &Upgrade,
    sessions: &impl Sessions,
    now_ms: i64,
    method: &str,
    ticket_use: Option<&str>,
) -> Result<(Verified, Option<dpop::Proof>), Failure> {
    if upgrade.unreadable {
        return Err(Failure::Undecided(Undecided::Unreadable));
    }
    let url = upgrade
        .url
        .as_ref()
        .ok_or(Failure::Undecided(Undecided::Url))?;
    let query = |key: &str| {
        url.query_pairs()
            .filter(|(name, _)| name == key)
            .last()
            .map(|(_, value)| value.into_owned())
    };
    let proof_check = |proof: Option<&str>, thumbprint: &str, token: &str| {
        dpop::verify(
            proof,
            &dpop::Expected {
                method,
                url,
                thumbprint: Some(thumbprint),
                access_token: token,
                now_seconds: now_ms.div_euclid(1000),
            },
        )
        .map_err(|error| Failure::Refused(Refusal::new(Cause::Proof(error))))
    };

    if let Some((ticket, ticket_use)) = ticket_use
        .and_then(|ticket_use| Some((query("wsTicket")?, ticket_use)))
        .filter(|(ticket, _)| !js_trim(ticket).is_empty())
    {
        let session = verify_ticket(&ticket, sessions, now_ms)?;
        if session.verified.subject == MCP_CLIENT_SUBJECT {
            return refuse(Cause::McpClient);
        }
        if session
            .audience
            .as_deref()
            .is_some_and(|audience| audience != ticket_use)
        {
            return refuse(Cause::WrongUse);
        }
        let mut proven = None;
        if let Some(thumbprint) = &session.thumbprint {
            // Browsers cannot set headers on a socket, so the proof may
            // come in the query.
            let proof = upgrade.dpop.clone().or_else(|| query("dpop"));
            if proof.as_deref().is_none_or(str::is_empty) {
                return refuse(Cause::ProofRequired);
            }
            proven = Some(proof_check(proof.as_deref(), thumbprint, &ticket)?);
        }
        return Ok((session.verified, proven));
    }

    if upgrade.session_cookie {
        return Err(Failure::Undecided(Undecided::Cookie));
    }
    let scheme_token = |scheme: &str| {
        let authorization = upgrade.authorization.as_deref()?;
        let rest = authorization
            .get(..scheme.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(scheme))
            .map(|_| &authorization[scheme.len()..])?;
        let token = js_trim(rest);
        (!token.is_empty()).then(|| token.to_owned())
    };
    let dpop_token = scheme_token("DPoP ");
    let Some(token) = scheme_token("Bearer ").or_else(|| dpop_token.clone()) else {
        return refuse(Cause::MissingCredential);
    };
    let session = verify_token(&token, sessions, now_ms)?;
    if session.verified.subject == MCP_CLIENT_SUBJECT {
        return refuse(Cause::McpClient);
    }
    let proven = match (&session.thumbprint, dpop_token) {
        (Some(thumbprint), Some(dpop_token)) if dpop_token == token => {
            Some(proof_check(upgrade.dpop.as_deref(), thumbprint, &token)?)
        }
        (Some(_), _) => return refuse(Cause::ProofRequired),
        (None, Some(_)) => return refuse(Cause::UnboundToken),
        (None, None) => None,
    };
    Ok((session.verified, proven))
}

/// A verified token or ticket, before the checks the upgrade adds.
struct Checked {
    verified: Verified,
    audience: Option<String>,
    thumbprint: Option<String>,
}

/// The payload of a signed credential, once its signature holds.
fn signed_claims(
    credential: &str,
    sessions: &impl Sessions,
) -> Result<Option<Map<String, Value>>, Failure> {
    // Like `token.split(".")` read into two names: a third part is ignored.
    let mut parts = credential.split('.');
    let (Some(payload), Some(signature)) = (parts.next(), parts.next()) else {
        return refuse(Cause::MalformedToken);
    };
    if payload.is_empty() || signature.is_empty() {
        return refuse(Cause::MalformedToken);
    }
    let key = sessions.signing_key().map_err(Failure::Undecided)?;
    let signed = base64url(signature).is_some_and(|tag| {
        let key = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, &key);
        aws_lc_rs::hmac::verify(&key, payload.as_bytes(), &tag).is_ok()
    });
    if !signed {
        return refuse(Cause::BadSignature);
    }
    let text = base64url(payload).ok_or(Failure::Refused(Refusal::new(Cause::BadPayload)))?;
    Ok(
        match serde_json::from_str(&String::from_utf8_lossy(&text)) {
            Ok(Value::Object(claims)) => Some(claims),
            _ => None,
        },
    )
}

/// The `sid`, `iat` and `exp` claims both kinds share, or `None` when the
/// payload does not fit its schema.
fn common(claims: &Map<String, Value>, kind: &str, versions: &[f64]) -> Option<(String, f64)> {
    let version = claims.get("v")?.as_f64()?;
    if !versions.contains(&version) || claims.get("kind")?.as_str()? != kind {
        return None;
    }
    let session_id = trimmed_non_empty(claims.get("sid")?.as_str()?)?;
    claims.get("iat")?.as_f64()?;
    let exp = claims.get("exp")?.as_f64()?;
    Some((session_id, exp))
}

/// An optional claim: absent, or present with a value `read` accepts.
fn optional<'a, T>(
    claims: &'a Map<String, Value>,
    key: &str,
    read: impl FnOnce(&'a Value) -> Option<T>,
) -> Option<Option<T>> {
    match claims.get(key) {
        None => Some(None),
        Some(value) => read(value).map(Some),
    }
}

fn one_of<'a>(allowed: &'a [&'a str]) -> impl Fn(&Value) -> Option<String> + 'a {
    move |value| {
        value
            .as_str()
            .filter(|text| allowed.contains(text))
            .map(str::to_owned)
    }
}

fn string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

/// A session token's claims, once its signature and payload hold.
pub struct SessionClaims {
    pub session_id: String,
    pub subject: String,
    pub jkt: Option<String>,
    pub peer_link: bool,
    /// `rnw`: issued as renewable.
    pub renewable: bool,
    pub exp: f64,
    /// Every claim, in the order they were signed, for a renewal to sign again.
    pub claims: Map<String, Value>,
}

/// Decodes a session token as `SessionStore.verify` and `renew` do, before they read its row.
pub fn session_claims(token: &str, sessions: &impl Sessions) -> Result<SessionClaims, Failure> {
    let decoded = signed_claims(token, sessions)?.and_then(|claims| {
        let (session_id, exp) = common(&claims, "session", &[1.0, 2.0])?;
        let subject = claims.get("sub")?.as_str()?.to_owned();
        scopes(claims.get("scopes")?)?;
        one_of(SESSION_METHODS)(claims.get("method")?)?;
        let jkt = optional(&claims, "jkt", string)?;
        optional(&claims, "rtc", one_of(RUNTIME_MODES))?;
        let peer_link = optional(&claims, "plk", |value| {
            (value.as_f64()? == 1.0).then_some(())
        })?;
        let renewable = optional(&claims, "rnw", |value| {
            (value.as_f64()? == 1.0).then_some(())
        })?;
        Some(SessionClaims {
            session_id,
            subject,
            jkt,
            peer_link: peer_link.is_some(),
            renewable: renewable.is_some(),
            exp,
            claims: claims.clone(),
        })
    });
    decoded.ok_or(Failure::Refused(Refusal::new(Cause::BadPayload)))
}

/// `SessionStore.verify` on a bearer token alone, as `authenticateMcpClient` reads it: the
/// session and its claims.
pub fn verify_session_token(
    token: &str,
    sessions: &impl Sessions,
    now_ms: i64,
) -> Result<(Verified, SessionClaims), Failure> {
    let checked = verify_token(token, sessions, now_ms)?;
    Ok((checked.verified, session_claims(token, sessions)?))
}

/// `SessionStore.verify`: a session token.
fn verify_token(token: &str, sessions: &impl Sessions, now_ms: i64) -> Result<Checked, Failure> {
    let claims = session_claims(token, sessions)?;
    if claims.exp.abs() > MAX_DATE_MS {
        return refuse(Cause::BadExpiration);
    }
    // A peer link's session renews while it is used, so its row holds the
    // deadline, not its token.
    if !claims.peer_link && claims.exp <= now_ms as f64 {
        return refuse(Cause::Expired);
    }
    let Some(row) = sessions
        .row(&claims.session_id)
        .map_err(Failure::Undecided)?
    else {
        return refuse(Cause::UnknownSession);
    };
    if row.revoked {
        return refuse(Cause::Revoked);
    }
    if claims.peer_link && row.expires_at_ms <= now_ms {
        return refuse(Cause::Expired);
    }
    Ok(Checked {
        verified: Verified {
            session_id: claims.session_id,
            subject: claims.subject,
            scopes: row.scopes,
        },
        audience: None,
        // An empty `jkt` binds nothing, as upstream reads it.
        thumbprint: claims.jkt.filter(|jkt| !jkt.is_empty()),
    })
}

/// `SessionStore.verifyWebSocketToken`: a WebSocket ticket. Tickets are
/// signed claims that hold for five minutes; nothing uses them up.
fn verify_ticket(ticket: &str, sessions: &impl Sessions, now_ms: i64) -> Result<Checked, Failure> {
    let claims = signed_claims(ticket, sessions)?.and_then(|claims| {
        let (session_id, exp) = common(&claims, "websocket", &[1.0])?;
        let audience = optional(&claims, "aud", one_of(&["rpc", "media"]))?;
        let jkt = optional(&claims, "jkt", string)?;
        Some((session_id, exp, audience, jkt))
    });
    let Some((session_id, exp, audience, jkt)) = claims else {
        return refuse(Cause::BadPayload);
    };
    // Upstream refuses such a ticket unless it names its own development
    // session, which Rust cannot know.
    if session_id.starts_with(DEV_SESSION_PREFIX) {
        return Err(Failure::Undecided(Undecided::DevSession));
    }
    if exp.abs() > MAX_DATE_MS {
        return refuse(Cause::BadExpiration);
    }
    if exp <= now_ms as f64 {
        return refuse(Cause::Expired);
    }
    let Some(row) = sessions.row(&session_id).map_err(Failure::Undecided)? else {
        return refuse(Cause::UnknownSession);
    };
    if row.expires_at_ms <= now_ms {
        return refuse(Cause::SessionExpired);
    }
    if row.revoked {
        return refuse(Cause::Revoked);
    }
    Ok(Checked {
        verified: Verified {
            session_id,
            subject: row.subject,
            scopes: row.scopes,
        },
        audience,
        thumbprint: jkt.filter(|jkt| !jkt.is_empty()),
    })
}
