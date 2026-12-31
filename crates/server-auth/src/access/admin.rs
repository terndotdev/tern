//! What a local administrator does with paired devices: lists them (`GET /api/auth/clients`),
//! revokes one (`POST /api/auth/clients/revoke`) and makes the code that lets another in
//! (`POST /api/auth/pairing-token`). They act on the running server, so a revoked device's
//! connections close at once.
//!
//! The last two are upstream's routes. The list is tern's, since upstream sends one over its
//! access stream, and a code grants what [`DeviceAccess`] names, not upstream's scopes.
//!
//! The listener for other computers has none of these routes, and a session that comes in there
//! holds neither of the scopes they need ([`crate::remote`]).

use serde::Deserialize;
use serde_json::{Value, json};

use super::devices::{Device, Revocation};
use super::http::{Answer, Request, authenticate, internal, invalid_request, not_found};
use super::{Access, iso, pairing};
use crate::Verified;
use crate::remote::DeviceAccess;
use tern_server_files::wire::js_trim;

pub const DEVICES_ROUTE: &str = "/api/auth/clients";
pub const REVOKE_ROUTE: &str = "/api/auth/clients/revoke";
pub const PAIRING_ROUTE: &str = "/api/auth/pairing-token";

const READ_SCOPE: &str = "access:read";
const WRITE_SCOPE: &str = "access:write";

/// How long a code may last at most: a day. A person types it on the other device soon after.
const MAX_CODE_TTL_MS: i64 = 24 * 60 * 60 * 1000;
/// The longest name a person may give a device, in characters.
const MAX_LABEL: usize = 100;

/// Whether `path` administers devices.
pub fn handles(path: &str) -> bool {
    matches!(path, DEVICES_ROUTE | REVOKE_ROUTE | PAIRING_ROUTE)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RevokeInput {
    session_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PairingInput {
    label: Option<String>,
    /// As [`DeviceAccess::name`] writes it.
    access: Option<String>,
    ttl_ms: Option<i64>,
}

/// Answers a request to a path that [`handles`] takes.
pub(super) fn answer(access: &Access, request: &Request<'_>, path: &str, now_ms: i64) -> Answer {
    let scope = match (request.method, path) {
        ("GET", DEVICES_ROUTE) => READ_SCOPE,
        ("POST", REVOKE_ROUTE | PAIRING_ROUTE) => WRITE_SCOPE,
        _ => return not_found(),
    };
    let session = match authenticate(access, request, now_ms) {
        Ok((session, _)) => session,
        Err(refused) => return refused,
    };
    if !holds(&session, scope) {
        return Answer::scope_required(scope);
    }
    match path {
        DEVICES_ROUTE => list(access, &session, now_ms),
        REVOKE_ROUTE => revoke(access, &session, request.body, now_ms),
        _ => create_code(access, &session, request.body, now_ms),
    }
}

fn holds(session: &Verified, scope: &str) -> bool {
    session.scopes.iter().any(|held| held == scope)
}

fn list(access: &Access, session: &Verified, now_ms: i64) -> Answer {
    match access.devices(now_ms) {
        Ok(devices) => {
            let clients: Vec<Value> = devices.iter().map(|it| describe(it, session)).collect();
            Answer::json(200, json!({ "clients": clients })).no_store()
        }
        Err(error) => {
            tracing::warn!(?error, "could not list the paired devices");
            internal("client_sessions_load_failed")
        }
    }
}

fn describe(device: &Device, asking: &Verified) -> Value {
    json!({
        "sessionId": device.session_id,
        "label": device.label,
        // Nothing for scopes that were picked one by one.
        "access": DeviceAccess::of(&device.scopes).map(DeviceAccess::name),
        "scopes": device.scopes,
        "issuedAt": device.issued_at,
        "expiresAt": device.expires_at,
        "lastConnectedAt": device.last_connected_at,
        "connected": device.connected,
        "current": device.session_id == asking.session_id,
    })
}

fn revoke(access: &Access, session: &Verified, body: &[u8], now_ms: i64) -> Answer {
    let Ok(input) = serde_json::from_slice::<RevokeInput>(body) else {
        return invalid_request("invalid_payload");
    };
    // It would not hear the answer. Signing out is how a device ends its own session.
    if input.session_id == session.session_id {
        return Answer::forbidden("current_session_revoke_not_allowed");
    }
    match access.revoke_device(&input.session_id, now_ms) {
        Ok(Revocation::NotADevice) => Answer::forbidden("not_a_paired_device"),
        Ok(end) => Answer::json(200, json!({ "revoked": end == Revocation::Revoked })),
        Err(error) => {
            tracing::warn!(?error, "could not revoke a paired device");
            internal("client_session_revoke_failed")
        }
    }
}

fn create_code(access: &Access, session: &Verified, body: &[u8], now_ms: i64) -> Answer {
    let Ok(input) = serde_json::from_slice::<PairingInput>(body) else {
        return invalid_request("invalid_payload");
    };
    let Some(granted) = input
        .access
        .as_deref()
        .map_or(Some(DeviceAccess::default()), DeviceAccess::parse)
    else {
        return invalid_request("invalid_access");
    };
    let ttl_ms = input.ttl_ms.unwrap_or(pairing::DEFAULT_TTL_MS);
    if !(1..=MAX_CODE_TTL_MS).contains(&ttl_ms) {
        return invalid_request("invalid_ttl");
    }
    let label = input.label.as_deref().map(js_trim);
    let label = label.filter(|label| !label.is_empty());
    if label.is_some_and(|label| label.chars().count() > MAX_LABEL) {
        return invalid_request("invalid_label");
    }
    // Nobody lets in a device that may do more than they may.
    if let Some(scope) = granted.scopes().iter().find(|it| !holds(session, it)) {
        return Answer::scope_required(scope);
    }
    let scopes: Vec<String> = granted.scopes().iter().map(|&it| it.into()).collect();
    match access.create_link(&scopes, label, ttl_ms, now_ms) {
        Ok(link) => Answer::json(
            200,
            json!({
                "id": link.id,
                "credential": link.credential,
                "label": link.label,
                "access": granted.name(),
                "scopes": link.scopes,
                "expiresAt": iso(link.expires_at_ms),
            }),
        )
        .no_store(),
        Err(error) => {
            tracing::warn!(?error, "could not make a pairing code");
            internal("pairing_credential_issuance_failed")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use hyper::HeaderMap;

    use super::super::http::{self, Body, SIGN_OUT_ROUTE};
    use super::super::{Client, Issue, Issued};
    use super::*;
    use crate::remote::Reach;
    use tern_server_store::db::Database;

    struct Server {
        _state: tempfile::TempDir,
        access: Arc<Access>,
    }

    fn server() -> Server {
        let state = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open(state.path()).unwrap());
        let access = Access::new(db, state.path());
        Server {
            _state: state,
            access,
        }
    }

    impl Server {
        fn session(&self, scopes: &[&str]) -> Issued {
            let scopes: Vec<String> = scopes.iter().map(|&scope| scope.into()).collect();
            self.access
                .issue(
                    &Issue {
                        subject: pairing::SUBJECT,
                        scopes: &scopes,
                        method: "bearer-access-token",
                        ttl_ms: 1_000_000,
                        renewal_window_ms: None,
                        proof_key: None,
                        client: &Client::default(),
                    },
                    0,
                )
                .unwrap()
        }

        fn ask(&self, reach: Reach, token: &str, route: (&str, &str), body: &str) -> (u16, Value) {
            let mut headers = HeaderMap::new();
            headers.insert("host", "127.0.0.1".parse().unwrap());
            let bearer = format!("Bearer {token}").parse().unwrap();
            headers.insert("authorization", bearer);
            let request = Request {
                method: route.0,
                path_and_query: route.1,
                headers: &headers,
                body: body.as_bytes(),
                peer: None,
                reach,
            };
            let answer = http::answer(&self.access, &request, 1);
            let body = match answer.body {
                Body::Json(value) => value,
                Body::Text(_) | Body::Empty => Value::Null,
            };
            (answer.status, body)
        }

        fn local(&self, token: &str, route: (&str, &str), body: &str) -> (u16, Value) {
            self.ask(Reach::Local, token, route, body)
        }
    }

    const LIST: (&str, &str) = ("GET", DEVICES_ROUTE);
    const REVOKE: (&str, &str) = ("POST", REVOKE_ROUTE);
    const PAIR: (&str, &str) = ("POST", PAIRING_ROUTE);

    #[test]
    fn administering_needs_its_scope_and_never_works_from_another_computer() {
        let server = server();
        let reader = server.session(&["orchestration:read", "access:read"]).token;
        let phone = server.session(&["orchestration:read"]).token;
        let admin = server.access.issue_cli_session("dev", 0).unwrap().token;
        let lacks = |answer: (u16, Value), scope: &str| {
            assert_eq!(answer.0, 403, "{answer:?}");
            assert_eq!(answer.1["requiredScope"], scope);
        };
        assert_eq!(server.local(&reader, LIST, "").0, 200);
        lacks(server.local(&phone, LIST, ""), READ_SCOPE);
        for route in [REVOKE, PAIR] {
            lacks(server.local(&reader, route, "{}"), WRITE_SCOPE);
        }
        // The listener for other computers has no such route. Were one added there, the scopes
        // a session loses on it would still refuse the call.
        lacks(server.ask(Reach::Remote, &admin, LIST, ""), READ_SCOPE);
        for route in [REVOKE, PAIR] {
            lacks(server.ask(Reach::Remote, &admin, route, "{}"), WRITE_SCOPE);
        }
        assert_eq!(server.local("not.atoken", LIST, "").0, 401);
        assert_eq!(server.local(&admin, ("POST", DEVICES_ROUTE), "").0, 404);
        assert_eq!(server.local(&admin, ("GET", REVOKE_ROUTE), "").0, 404);
    }

    #[test]
    fn the_list_says_what_a_device_may_do_and_shows_no_secret() {
        let server = server();
        let admin = server.access.issue_app_session(0).unwrap();
        let picked = server.session(&["access:read"]);
        let phone = server.session(&["orchestration:operate", "orchestration:read"]);
        let (_, list) = server.local(&picked.token, LIST, "");
        let clients = list["clients"].as_array().unwrap();
        assert_eq!(clients.len(), 2, "the app is no device");
        let of = |issued: &Issued| {
            clients
                .iter()
                .find(|client| client["sessionId"] == issued.session_id.as_str())
                .unwrap()
        };
        assert_eq!(of(&phone)["access"], "reply");
        assert_eq!(of(&phone)["current"], false);
        assert_eq!(of(&phone)["lastConnectedAt"], Value::Null);
        assert_eq!(of(&picked)["access"], Value::Null);
        assert_eq!(of(&picked)["current"], true);
        let text = list.to_string();
        for issued in [&admin, &picked, &phone] {
            assert!(!text.contains(&issued.token));
        }
    }

    #[test]
    fn a_device_is_revoked_by_id_but_not_the_app_or_the_one_that_asks() {
        let server = server();
        let app = server.access.issue_app_session(0).unwrap();
        let dev = server.access.issue_cli_session("dev", 0).unwrap();
        let phone = server.session(&["orchestration:read"]);
        let revoke = |asks: &Issued, session_id: &str| {
            let body = json!({ "sessionId": session_id }).to_string();
            server.local(&asks.token, REVOKE, &body)
        };
        let reason = |answer: (u16, Value)| {
            assert_eq!(answer.0, 403, "{answer:?}");
            answer.1["reason"].as_str().unwrap().to_owned()
        };
        assert_eq!(
            reason(revoke(&app, &app.session_id)),
            "current_session_revoke_not_allowed"
        );
        assert_eq!(reason(revoke(&dev, &app.session_id)), "not_a_paired_device");
        assert_eq!(reason(revoke(&app, &dev.session_id)), "not_a_paired_device");
        for (id, revoked) in [
            (phone.session_id.as_str(), true),
            (phone.session_id.as_str(), false),
            ("unknown", false),
        ] {
            assert_eq!(revoke(&app, id), (200, json!({ "revoked": revoked })));
        }
        assert_eq!(server.local(&app.token, REVOKE, "{}").0, 400);
        // Signing out does not cut the app off either.
        let answer = server.local(&app.token, ("POST", SIGN_OUT_ROUTE), "");
        assert_eq!(reason(answer), "app_session_revoke_not_allowed");
        assert!(server.access.is_live(&app.session_id, 1));
    }

    #[test]
    fn a_code_reads_for_five_minutes_unless_told_otherwise() {
        let server = server();
        let app = server.access.issue_app_session(0).unwrap().token;
        let (status, code) = server.local(&app, PAIR, "{}");
        assert_eq!(status, 200, "{code}");
        assert_eq!(code["access"], "read");
        assert_eq!(code["scopes"], json!(["orchestration:read"]));
        assert_eq!(code["expiresAt"], iso(1 + pairing::DEFAULT_TTL_MS));
        assert_eq!(code["label"], Value::Null);
        let asked = r#"{ "label": " My phone ", "access": "full", "ttlMs": 60000 }"#;
        let (_, code) = server.local(&app, PAIR, asked);
        assert_eq!(code["label"], "My phone");
        assert_eq!(code["scopes"], json!(DeviceAccess::Full.scopes()));
        assert_eq!(code["expiresAt"], iso(60_001));

        let long = json!({ "label": "a".repeat(MAX_LABEL + 1) }).to_string();
        for (body, reason) in [
            ("", "invalid_payload"),
            // Not ignored, since the code would then grant something else.
            (r#"{ "scopes": ["access:write"] }"#, "invalid_payload"),
            (r#"{ "access": "admin" }"#, "invalid_access"),
            (r#"{ "ttlMs": 0 }"#, "invalid_ttl"),
            (r#"{ "ttlMs": 9223372036854775807 }"#, "invalid_ttl"),
            (long.as_str(), "invalid_label"),
        ] {
            let (status, answer) = server.local(&app, PAIR, body);
            assert_eq!((status, &answer["reason"]), (400, &json!(reason)), "{body}");
        }
    }

    #[test]
    fn nobody_makes_a_code_that_may_do_more_than_they_may() {
        let server = server();
        let limited = server
            .session(&["orchestration:read", "access:write"])
            .token;
        assert_eq!(server.local(&limited, PAIR, "{}").0, 200);
        let (status, answer) = server.local(&limited, PAIR, r#"{ "access": "reply" }"#);
        assert_eq!(status, 403);
        assert_eq!(answer["requiredScope"], "orchestration:operate");
    }
}
