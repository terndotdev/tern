//! The auth routes own mode serves: the token exchange and renewal (`POST /oauth/token`) and
//! WebSocket tickets (`POST /api/auth/websocket-ticket` and `/api/auth/websocket-ticket/:use`),
//! as upstream's `auth/http.ts` answers them, with its tagged error bodies. Signing out
//! (`POST /api/auth/session/revoke`) is tern's own, since upstream has no such route. The routes
//! that administer devices are in [`super::admin`].
//!
//! [`answer`] takes the request as data and the time, so the tests replay recorded requests
//! at the time upstream saw them.

use std::net::IpAddr;

use hyper::HeaderMap;
use serde_json::{Map, Value, json};

use super::client::{Client, Presented};
use super::pairing::{self, Refused};
use super::{
    APP_SUBJECT, Access, Error, GRANT_SCOPES, Issue, RENEWABLE_TOKEN_TTL_MS, RENEWAL_WINDOW_MS,
    SESSION_TTL_MS, admin, iso,
};
use crate::dpop::{self, Proof};
use crate::remote::{self, Reach, limits::Limited};
use crate::{Cause, Refusal, Upgrade, Verified};
use tern_server_files::wire::js_trim;

pub const TOKEN_ROUTE: &str = "/oauth/token";
pub const TICKET_ROUTE: &str = "/api/auth/websocket-ticket";

/// Where a client ends its own session.
pub const SIGN_OUT_ROUTE: &str = "/api/auth/session/revoke";

const GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const ACCESS_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";
const BOOTSTRAP_TOKEN_TYPE: &str = "urn:tern:params:oauth:token-type:environment-bootstrap";
/// The name apps from before #910 send.
const FORMER_BOOTSTRAP_TOKEN_TYPE: &str = "urn:t3:params:oauth:token-type:environment-bootstrap";
const FORM: &str = "application/x-www-form-urlencoded";
/// `AuthClientMetadataDeviceType`.
const DEVICE_TYPES: &[&str] = &["desktop", "mobile", "tablet", "bot", "unknown"];

/// A request, as the routes read it.
pub struct Request<'a> {
    pub method: &'a str,
    pub path_and_query: &'a str,
    pub headers: &'a HeaderMap,
    pub body: &'a [u8],
    pub peer: Option<IpAddr>,
    pub reach: Reach,
}

/// What a route answers.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// JSON, with the `traceId` an error carries.
    Json(Value),
    Text(String),
    /// What `HttpApi` answers for input its schemas refuse: no body.
    Empty,
}

/// Whether own mode answers `path` here, to clients on this computer and on others.
pub fn handles(path: &str) -> bool {
    path == TOKEN_ROUTE || path == SIGN_OUT_ROUTE || issues_tickets(path)
}

/// Whether `path` answers with a WebSocket ticket.
pub fn issues_tickets(path: &str) -> bool {
    path == TICKET_ROUTE || path.starts_with("/api/auth/websocket-ticket/")
}

impl Answer {
    pub(super) fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Body::Json(body),
        }
    }

    fn schema() -> Self {
        Self {
            status: 400,
            headers: Vec::new(),
            body: Body::Empty,
        }
    }

    /// `cache-control: no-store` and `pragma: no-cache`, which answers that carry or ask for a
    /// credential send (`appendCredentialResponseHeaders`).
    pub(super) fn no_store(mut self) -> Self {
        self.headers.push(("cache-control", "no-store".into()));
        self.headers.push(("pragma", "no-cache".into()));
        self
    }

    /// `EnvironmentScopeRequiredError`: the session lacks a scope the route asks for.
    pub fn scope_required(scope: &str) -> Self {
        Self::json(
            403,
            json!({
                "_tag": "EnvironmentScopeRequiredError",
                "code": "insufficient_scope",
                "requiredScope": scope,
                "traceId": trace_id(),
            }),
        )
    }

    /// `EnvironmentOperationForbiddenError`: nobody may do this to that session.
    pub(super) fn forbidden(reason: &str) -> Self {
        Self::json(
            403,
            json!({
                "_tag": "EnvironmentOperationForbiddenError",
                "code": "operation_forbidden",
                "reason": reason,
                "traceId": trace_id(),
            }),
        )
    }

    /// `www-authenticate: DPoP`.
    fn challenge(mut self) -> Self {
        self.headers.push(("www-authenticate", "DPoP".into()));
        self
    }
}

fn trace_id() -> String {
    super::secrets::random(16)
        .map(|bytes| bytes.iter().map(|byte| format!("{byte:02x}")).collect())
        .unwrap_or_else(|_| "0".repeat(32))
}

/// `EnvironmentAuthInvalidError` for `refusal`.
pub fn auth_invalid(refusal: &Refusal) -> Answer {
    let mut body = Map::new();
    body.insert("_tag".into(), "EnvironmentAuthInvalidError".into());
    body.insert("code".into(), "auth_invalid".into());
    body.insert("reason".into(), refusal.reason().into());
    if let Some(dpop) = refusal.dpop {
        body.insert("dpopFailureReason".into(), dpop.as_str().into());
    }
    body.insert("traceId".into(), trace_id().into());
    Answer::json(401, Value::Object(body))
}

pub(super) fn invalid_request(reason: &str) -> Answer {
    Answer::json(
        400,
        json!({
            "_tag": "EnvironmentRequestInvalidError",
            "code": "invalid_request",
            "reason": reason,
            "traceId": trace_id(),
        }),
    )
}

/// tern's own: a client on another computer has tried too often ([`remote::limits`]).
pub fn rate_limited(limited: Limited) -> Answer {
    let seconds = limited.seconds();
    let mut answer = Answer::json(
        429,
        json!({
            "_tag": "EnvironmentRateLimitedError",
            "code": "rate_limited",
            "retryAfterSeconds": seconds,
            "traceId": trace_id(),
        }),
    )
    .no_store();
    answer.headers.push(("retry-after", seconds.to_string()));
    answer
}

pub fn internal(reason: &str) -> Answer {
    Answer::json(
        500,
        json!({
            "_tag": "EnvironmentInternalError",
            "code": "internal_error",
            "reason": reason,
            "traceId": trace_id(),
        }),
    )
}

pub(super) fn not_found() -> Answer {
    Answer::json(
        404,
        json!({
            "_tag": "EnvironmentResourceNotFoundError",
            "code": "not_found",
            "reason": "route_not_found",
            "traceId": trace_id(),
        }),
    )
}

fn invalid_credential() -> Refusal {
    Refusal::new(Cause::BadSignature)
}

/// Answers a request to one of the auth routes at `now_ms`.
pub fn answer(access: &Access, request: &Request<'_>, now_ms: i64) -> Answer {
    let path = request
        .path_and_query
        .split_once('?')
        .map_or(request.path_and_query, |(path, _)| path);
    if admin::handles(path) {
        return admin::answer(access, request, path, now_ms);
    }
    if request.method != "POST" {
        return not_found();
    }
    if path == TOKEN_ROUTE {
        return token(access, request, now_ms);
    }
    if path == SIGN_OUT_ROUTE {
        return sign_out(access, request, now_ms);
    }
    let use_ = match path.strip_prefix(TICKET_ROUTE) {
        Some("") => None,
        Some("/rpc") => Some("rpc"),
        Some("/media") => Some("media"),
        Some(_) => return Answer::schema(),
        None => return not_found(),
    };
    ticket(access, request, use_, now_ms)
}

/// The session whose token a request carries, as it may be used on the listener it came to, with
/// its proof key, or the answer that refuses the request.
pub(super) fn authenticate(
    access: &Access,
    request: &Request<'_>,
    now_ms: i64,
) -> Result<(Verified, Option<String>), Answer> {
    let upgrade = Upgrade::read(request.headers, request.path_and_query);
    let dpop_scheme = request
        .headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.get(..5))
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("dpop "));
    // A session bound to a key authenticates only with a proof from it, so the proof's key is
    // the session's.
    let authenticated = access
        .authenticate_request(&upgrade, "POST", now_ms)
        .and_then(|(verified, key)| {
            let verified = request.reach.admit(verified).map_err(Error::Refused)?;
            Ok((verified, key))
        });
    authenticated.map_err(|error| match error {
        Error::Refused(refusal) if dpop_scheme => auth_invalid(&refusal).challenge(),
        Error::Refused(refusal) => auth_invalid(&refusal),
        Error::Store(_) => internal("internal_error"),
    })
}

/// `POST /api/auth/session/revoke`: a client signs out, which ends the session of the token it
/// sent and closes that session's connections. It names no session, so it can end no other.
fn sign_out(access: &Access, request: &Request<'_>, now_ms: i64) -> Answer {
    let verified = match authenticate(access, request, now_ms) {
        Ok((verified, _)) => verified,
        Err(refused) => return refused,
    };
    if verified.subject == APP_SUBJECT {
        return Answer::forbidden("app_session_revoke_not_allowed");
    }
    if !request.body.is_empty() {
        return invalid_request("unexpected_payload");
    }
    match access.revoke(&verified.session_id, now_ms) {
        // When it was revoked in the meantime, it has ended just the same.
        Ok(_) => Answer {
            status: 204,
            headers: Vec::new(),
            body: Body::Empty,
        }
        .no_store(),
        Err(error) => {
            tracing::warn!(
                ?error,
                "could not end the session of a client that signed out"
            );
            internal("client_session_revoke_failed")
        }
    }
}

/// `POST /api/auth/websocket-ticket[/:use]` (`issueWebSocketTicket`): only a ticket for `rpc`
/// carries the session's proof key.
fn ticket(access: &Access, request: &Request<'_>, use_: Option<&str>, now_ms: i64) -> Answer {
    let (verified, key) = match authenticate(access, request, now_ms) {
        Ok(authenticated) => authenticated,
        Err(refused) => return refused,
    };
    let proof_key = key.filter(|_| use_ == Some("rpc"));
    match access.issue_ticket(&verified.session_id, use_, proof_key.as_deref(), now_ms) {
        Ok((ticket, expires_at_ms)) => Answer::json(
            200,
            json!({ "ticket": ticket, "expiresAt": iso(expires_at_ms) }),
        )
        .no_store(),
        Err(_) => internal("websocket_ticket_issuance_failed"),
    }
}

/// The form `AuthTokenExchangeRequest` decodes, or `None` when its schema refuses it.
struct TokenForm {
    subject_token: String,
    renewal: bool,
    scope: Option<String>,
    presented: Presented,
}

/// Decodes the form as `HttpApi` does: each field once, trimmed, and the literals exact.
fn decode_form(body: &[u8]) -> Option<TokenForm> {
    let mut fields: Map<String, Value> = Map::new();
    for (key, value) in url::form_urlencoded::parse(body) {
        // A repeated key decodes as an array, which no field takes.
        if fields
            .insert(key.into_owned(), Value::String(value.into_owned()))
            .is_some()
        {
            return None;
        }
    }
    let text = |key: &str| fields.get(key).and_then(Value::as_str);
    let trimmed = |key: &str| -> Option<Option<String>> {
        match text(key) {
            None => Some(None),
            Some(value) => {
                let value = js_trim(value);
                (!value.is_empty()).then(|| Some(value.to_owned()))
            }
        }
    };
    if text("grant_type")? != GRANT_TYPE || text("requested_token_type")? != ACCESS_TOKEN_TYPE {
        return None;
    }
    let renewal = match text("subject_token_type")? {
        BOOTSTRAP_TOKEN_TYPE | FORMER_BOOTSTRAP_TOKEN_TYPE => false,
        ACCESS_TOKEN_TYPE => true,
        _ => return None,
    };
    let subject_token = trimmed("subject_token")??;
    let device_type = match text("client_device_type") {
        None => None,
        Some(kind) if DEVICE_TYPES.contains(&kind) => Some(kind.to_owned()),
        Some(_) => return None,
    };
    Some(TokenForm {
        subject_token,
        renewal,
        scope: trimmed("scope")?,
        presented: Presented {
            label: trimmed("client_label")?,
            device_type,
            os: trimmed("client_os")?,
        },
    })
}

/// `parseOAuthScope`, kept to the scopes a client may be granted. `None` for no valid scope.
fn requested_scopes(scope: &str) -> Option<Vec<String>> {
    let token = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| matches!(byte, 0x21 | 0x23..=0x5b | 0x5d..=0x7e))
    };
    let parts: Vec<&str> = scope.split(' ').collect();
    if !parts.iter().all(|part| token(part)) {
        return None;
    }
    let mut scopes: Vec<String> = Vec::new();
    for part in parts {
        if GRANT_SCOPES.contains(&part) && !scopes.iter().any(|scope| scope == part) {
            scopes.push(part.to_owned());
        }
    }
    (!scopes.is_empty()).then_some(scopes)
}

/// `AuthAccessTokenResult`.
fn access_token(
    token: &str,
    proof_bound: bool,
    expires_at_ms: i64,
    scopes: &[String],
    now_ms: i64,
) -> Answer {
    Answer::json(
        200,
        json!({
            "access_token": token,
            "issued_token_type": ACCESS_TOKEN_TYPE,
            "token_type": if proof_bound { "DPoP" } else { "Bearer" },
            "expires_in": ((expires_at_ms - now_ms) / 1000).max(0),
            "scope": scopes.join(" "),
        }),
    )
    .no_store()
}

/// `POST /oauth/token`: trades a pairing code for a session, or renews a DPoP session.
fn token(access: &Access, request: &Request<'_>, now_ms: i64) -> Answer {
    let content_type = request
        .headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let media_type = content_type.split(';').next().unwrap_or_default().trim();
    if !media_type.eq_ignore_ascii_case(FORM) {
        return Answer {
            status: 415,
            headers: vec![("content-type", "text/plain".into())],
            body: Body::Text(format!("Unsupported content-type: {content_type}")),
        };
    }
    let Some(form) = decode_form(request.body) else {
        return Answer::schema();
    };
    let requested = match form.scope.as_deref().map(requested_scopes) {
        None => None,
        Some(None) => return invalid_request("invalid_scope"),
        Some(Some(scopes)) => Some(scopes),
    };
    // A bootstrap exchange checks its proof but does not record it: the key is not trusted
    // yet. A renewal records it.
    let proof = match request.headers.get("dpop") {
        None => None,
        Some(header) => {
            let url = Upgrade::read(request.headers, request.path_and_query)
                .url()
                .cloned();
            let Some(url) = url else {
                return auth_invalid(&invalid_credential()).challenge();
            };
            match dpop::verify(
                header.to_str().ok(),
                &dpop::Expected {
                    method: "POST",
                    url: &url,
                    thumbprint: None,
                    access_token: "",
                    now_seconds: now_ms.div_euclid(1000),
                },
            ) {
                Ok(proof) => Some(proof),
                Err(error) => {
                    return auth_invalid(&Refusal::new(Cause::Proof(error))).challenge();
                }
            }
        }
    };
    if form.renewal {
        if requested.is_some() {
            return invalid_request("invalid_scope").no_store();
        }
        let Some(proof) = proof else {
            return auth_invalid(&invalid_credential()).no_store().challenge();
        };
        return renew(access, &form.subject_token, &proof, now_ms).no_store();
    }
    // The code keeps the scopes a remote client may not hold, so asking for nothing else does
    // not spend it.
    let requested = match request.reach {
        Reach::Local => requested,
        Reach::Remote => Some(remote::grantable_scopes(requested.as_deref())),
    };
    let client = Client::derive(request.headers, request.peer, &form.presented);
    exchange(
        access,
        &form.subject_token,
        requested.as_deref(),
        proof.as_ref(),
        client,
        now_ms,
    )
}

fn renew(access: &Access, token: &str, proof: &Proof, now_ms: i64) -> Answer {
    match access.renew(token, proof, now_ms) {
        Ok(issued) => access_token(
            &issued.token,
            true,
            issued.expires_at_ms,
            &issued.scopes,
            now_ms,
        ),
        Err(Error::Refused(refusal)) => auth_invalid(&refusal),
        Err(Error::Store(_)) => internal("access_token_issuance_failed"),
    }
}

/// `exchangeBootstrapCredentialForAccessToken`.
fn exchange(
    access: &Access,
    code: &str,
    requested: Option<&[String]>,
    proof: Option<&Proof>,
    mut client: Client,
    now_ms: i64,
) -> Answer {
    let proof_key = proof.map(|proof| proof.thumbprint.as_str());
    let grant = match access.consume_link(code, proof_key, requested, now_ms) {
        Ok(Ok(grant)) => grant,
        Ok(Err(Refused::Invalid)) => return auth_invalid(&invalid_credential()).no_store(),
        Ok(Err(Refused::ScopeNotGranted)) => {
            return invalid_request("scope_not_granted").no_store();
        }
        Ok(Err(Refused::ApprovalPending)) => {
            return Answer::json(
                403,
                json!({
                    "_tag": "EnvironmentConnectApprovalPendingError",
                    "code": "connect_approval_pending",
                    "traceId": trace_id(),
                }),
            )
            .no_store();
        }
        Err(_) => return internal("access_token_issuance_failed").no_store(),
    };
    let scopes: Vec<String> = match requested {
        None => grant.scopes.clone(),
        Some(requested) => requested
            .iter()
            .filter(|scope| grant.scopes.contains(scope))
            .cloned()
            .collect(),
    };
    if scopes.is_empty() {
        return invalid_request("scope_not_granted").no_store();
    }
    // Only plain pairing links renew; other grants keep their own lifetimes.
    let renewable =
        proof.is_some() && grant.method == "one-time-token" && grant.subject == pairing::SUBJECT;
    if grant.label.is_some() {
        client.label = grant.label.clone();
    }
    let issued = access.issue(
        &Issue {
            subject: &grant.subject,
            scopes: &scopes,
            method: if proof.is_some() {
                "dpop-access-token"
            } else {
                "bearer-access-token"
            },
            ttl_ms: if proof.is_some() {
                RENEWABLE_TOKEN_TTL_MS
            } else {
                SESSION_TTL_MS
            },
            renewal_window_ms: renewable.then_some(RENEWAL_WINDOW_MS),
            proof_key,
            client: &client,
        },
        now_ms,
    );
    match issued {
        Ok(issued) => access_token(
            &issued.token,
            issued.proof_key.is_some(),
            issued.expires_at_ms,
            &issued.scopes,
            now_ms,
        ),
        Err(_) => internal("access_token_issuance_failed").no_store(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_requested_scopes_as_upstream_does() {
        assert_eq!(
            requested_scopes("orchestration:read orchestration:read review:write"),
            Some(vec!["orchestration:read".to_owned()])
        );
        assert_eq!(requested_scopes("nonsense"), None);
        assert_eq!(requested_scopes("orchestration:read  terminal:read"), None);
        assert_eq!(requested_scopes("a\"b"), None);
    }
}
