//! Rust's verdict on `/ws` upgrades against upstream's, from
//! `tests/fixtures/auth.json`: credentials a scratch upstream issued, how it
//! answered an upgrade with each, its signing key and its session rows
//! (recorded with `tests/fixtures/record-auth.ts`). The rows are read from a
//! database built from the baseline schema.

use std::sync::{Arc, Mutex};

use hyper::HeaderMap;
use hyper::header::{HeaderName, HeaderValue};
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{Map, Value};
use tern_server_auth::dpop::{DpopFailure, ProofError};
use tern_server_auth::{
    self as auth, Cause, Failure, SessionRow, Sessions, Undecided, Upgrade, Verified,
};

const BASELINE: &str = include_str!("../../server-store/src/baseline/statev2-baseline.sql");
const FIXTURE: &str = include_str!("fixtures/auth.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    signing_key: String,
    sessions: Vec<Map<String, Value>>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    path: String,
    headers: Map<String, Value>,
    at: i64,
    upstream: Answer,
}

#[derive(Deserialize)]
struct Answer {
    status: u16,
    #[serde(default)]
    body: Option<Value>,
}

impl Case {
    fn upgrade_headers(&self) -> HeaderMap {
        self.headers
            .iter()
            .map(|(name, value)| {
                (
                    HeaderName::from_bytes(name.as_bytes()).unwrap(),
                    HeaderValue::from_str(value.as_str().unwrap()).unwrap(),
                )
            })
            .collect()
    }

    fn upgrade(&self) -> Upgrade {
        Upgrade::read(&self.upgrade_headers(), &self.path)
    }
}

fn fixture() -> Fixture {
    serde_json::from_str(FIXTURE).unwrap()
}

/// The fixture's signing key and session rows, read as own mode reads its own.
struct Recorded {
    key: Arc<[u8]>,
    db: Mutex<Connection>,
}

impl Recorded {
    fn new(fixture: &Fixture) -> Self {
        Self {
            key: decode_base64(&fixture.signing_key).into(),
            db: Mutex::new(write_database(&fixture.sessions)),
        }
    }
}

impl Sessions for Recorded {
    fn signing_key(&self) -> Result<Arc<[u8]>, Undecided> {
        Ok(self.key.clone())
    }

    fn row(&self, session_id: &str) -> Result<Option<SessionRow>, Undecided> {
        let columns = self
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT session_id, subject, scopes, method, client_label, \
                 client_ip_address, client_user_agent, client_device_type, client_os, \
                 client_browser, issued_at, expires_at, last_connected_at, revoked_at \
                 FROM auth_sessions WHERE session_id = ?1",
                [session_id],
                |row| {
                    (0..14)
                        .map(|i| row.get::<_, rusqlite::types::Value>(i))
                        .collect::<rusqlite::Result<Vec<_>>>()
                },
            )
            .optional()
            .map_err(|_| Undecided::Store)?;
        columns
            .map(|columns| auth::decode_row(&columns).ok_or(Undecided::Row))
            .transpose()
    }
}

fn write_database(sessions: &[Map<String, Value>]) -> Connection {
    let writer = Connection::open_in_memory().unwrap();
    writer.execute_batch(BASELINE).unwrap();
    for row in sessions {
        let columns: Vec<&String> = row.keys().collect();
        let sql = format!(
            "INSERT INTO auth_sessions ({}) VALUES ({})",
            columns
                .iter()
                .map(|c| c.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            (1..=columns.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(", "),
        );
        let values: Vec<rusqlite::types::Value> = row
            .values()
            .map(|value| match value {
                Value::Null => rusqlite::types::Value::Null,
                Value::String(text) => rusqlite::types::Value::Text(text.clone()),
                other => panic!("unexpected column value {other}"),
            })
            .collect();
        writer
            .execute(&sql, rusqlite::params_from_iter(values))
            .unwrap();
    }
    writer
}

fn decode_base64(text: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bits = 0u32;
    let mut count = 0;
    let mut bytes = Vec::new();
    for byte in text.bytes().filter(|&byte| byte != b'=') {
        bits = (bits << 6) | ALPHABET.iter().position(|&c| c == byte).unwrap() as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    bytes
}

fn row_scopes(fixture: &Fixture, session_id: &str) -> Vec<String> {
    let row = fixture
        .sessions
        .iter()
        .find(|row| row["session_id"] == session_id)
        .expect("the session has a row");
    serde_json::from_str(row["scopes"].as_str().unwrap()).unwrap()
}

/// What Rust decides about each refused upgrade. Upstream reports only the
/// reason, so this pins the cause behind it.
fn expected_cause(name: &str) -> Cause {
    match name {
        "bearer, bad signature" | "ticket, bad signature" => Cause::BadSignature,
        "bearer, revoked" | "ticket, revoked session" => Cause::Revoked,
        "bearer, MCP client" => Cause::McpClient,
        "bearer, a ticket" | "ticket, a session token" => Cause::BadPayload,
        "DPoP scheme, unbound token" => Cause::UnboundToken,
        "no credential" | "empty bearer" => Cause::MissingCredential,
        "ticket, for media" => Cause::WrongUse,
        "DPoP, no proof" => Cause::Proof(ProofError::Missing),
        "DPoP token as a bearer" | "DPoP ticket, no proof" => Cause::ProofRequired,
        "DPoP, proof for another URL" => Cause::Proof(ProofError::UrlMismatch),
        "DPoP, proof for another method" => Cause::Proof(ProofError::MethodMismatch),
        "DPoP, proof for another token" | "DPoP ticket, proof for the token" => {
            Cause::Proof(ProofError::AccessTokenHashMismatch)
        }
        "DPoP, proof from another key" | "DPoP ticket, proof from another key" => {
            Cause::Proof(ProofError::KeyMismatch)
        }
        "DPoP, old proof" => Cause::Proof(ProofError::TimeWindow),
        "DPoP, bad proof signature" => Cause::Proof(ProofError::InvalidSignature),
        "DPoP, malformed proof" => Cause::Proof(ProofError::Malformed),
        "bearer, expired" | "ticket, expired" => Cause::Expired,
        "ticket, expired session" => Cause::SessionExpired,
        other => panic!("no expected cause for {other:?}"),
    }
}

/// Upstream records each proof it accepts. `auth::verify` records nothing;
/// own mode records the proofs it checked (`own::access`), so the replay is
/// its to refuse.
const REPLAYED: &str = "DPoP, replayed proof";

#[test]
fn decides_every_recorded_upgrade_as_upstream_did() {
    let fixture = fixture();
    let store = Recorded::new(&fixture);
    assert!(fixture.cases.len() >= 40);
    for case in &fixture.cases {
        let verdict = auth::verify(&case.upgrade(), &store, case.at);
        let name = &case.name;
        match (case.upstream.status, verdict) {
            (101, Ok(verified)) => {
                assert_eq!(
                    verified.scopes,
                    row_scopes(&fixture, &verified.session_id),
                    "{name}"
                );
            }
            (401, Ok(_)) if name == REPLAYED => {}
            (401, Err(Failure::Refused(refusal))) => {
                let body = case.upstream.body.as_ref().unwrap();
                assert_eq!(body["code"], "auth_invalid", "{name}");
                assert_eq!(body["reason"], refusal.reason(), "{name}");
                assert_eq!(
                    body.get("dpopFailureReason").and_then(Value::as_str),
                    refusal.dpop.map(DpopFailure::as_str),
                    "{name}"
                );
                assert_eq!(refusal.cause, expected_cause(name), "{name}");
            }
            (status, verdict) => panic!("{name}: upstream answered {status}, Rust {verdict:?}"),
        }
    }
}

fn case<'a>(fixture: &'a Fixture, name: &str) -> &'a Case {
    fixture
        .cases
        .iter()
        .find(|case| case.name == name)
        .unwrap_or_else(|| panic!("no case {name:?}"))
}

fn verify(store: &Recorded, upgrade: Upgrade, at: i64) -> Result<Verified, Failure> {
    auth::verify(&upgrade, store, at)
}

#[test]
fn a_session_with_fewer_scopes_grants_only_those() {
    let fixture = fixture();
    let store = Recorded::new(&fixture);
    let case = case(&fixture, "bearer, fewer scopes");
    let verified = verify(&store, case.upgrade(), case.at).unwrap();
    assert_eq!(verified.scopes, ["orchestration:read"]);
    // A file read needs `filesystem:read`, which this session does not hold.
    assert!(
        !verified
            .scopes
            .iter()
            .any(|scope| scope == "filesystem:read")
    );
}

#[test]
fn expiry_is_judged_when_the_socket_opened() {
    let fixture = fixture();
    let store = Recorded::new(&fixture);
    let case = case(&fixture, "ticket");
    assert!(verify(&store, case.upgrade(), case.at).is_ok());
    let later = verify(&store, case.upgrade(), case.at + 5 * 60 * 1000);
    let Err(Failure::Refused(refusal)) = later else {
        panic!("a ticket holds five minutes: {later:?}");
    };
    assert_eq!(refusal.cause, Cause::Expired);
}

#[test]
fn a_session_cookie_is_undecided() {
    let fixture = fixture();
    let store = Recorded::new(&fixture);
    let case = case(&fixture, "bearer");
    let mut headers = case.upgrade_headers();
    headers.insert(
        "cookie",
        HeaderValue::from_static("theme=dark; tern_session_3931_abc=x"),
    );
    let verdict = verify(&store, Upgrade::read(&headers, &case.path), case.at);
    assert_eq!(verdict, Err(Failure::Undecided(Undecided::Cookie)));
    // Other cookies change nothing.
    headers.insert("cookie", HeaderValue::from_static("theme=dark"));
    assert!(verify(&store, Upgrade::read(&headers, &case.path), case.at).is_ok());
}

#[test]
fn a_session_revoked_after_its_ticket_was_issued_is_refused() {
    let fixture = fixture();
    let store = Recorded::new(&fixture);
    // The revoked session's ticket was issued before the revocation, so
    // upstream let a socket open with it until then.
    let case = case(&fixture, "ticket, revoked session");
    let verdict = verify(&store, case.upgrade(), case.at);
    assert!(matches!(verdict, Err(Failure::Refused(_))));
}
