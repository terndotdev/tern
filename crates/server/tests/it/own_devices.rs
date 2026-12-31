//! Paired devices on a running server: a person on this computer lists them, revokes one and lets
//! another in, a device signs itself out, and nothing a device was handed outlives its session.

use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{Value, json};
use tern_server::own::access::{Client, Issue, SESSION_TTL_MS, pairing};

use crate::common::{PATIENCE, Socket, TestResult, call, connect_with_status};
use crate::own_access::{http_with, session_id};
use crate::own_remote::{HOST, PAGE, PHONE, STRANGER, Server, now_ms, start};

const LIST: &str = "/api/auth/clients";
const REVOKE: &str = "/api/auth/clients/revoke";
const PAIR: &str = "/api/auth/pairing-token";
const SIGN_OUT: &str = "/api/auth/session/revoke";
const TICKET: &str = "/api/auth/websocket-ticket/rpc";

/// The session of tern's app, which administers the server.
fn app(server: &Server) -> TestResult<String> {
    let issued = server.own.access.issue_app_session(now_ms());
    Ok(issued
        .map_err(|error| format!("issue test app session: {error:?}"))?
        .token)
}

/// A request to the listener for this computer, with `token`.
async fn local(
    server: &Server,
    token: &str,
    (method, path): (&str, &str),
    body: &Value,
) -> TestResult<(u16, Value)> {
    let bearer = format!("Bearer {token}");
    let headers = [("Authorization", bearer.as_str())];
    let body = body.to_string();
    let (status, _, answer) = http_with(server.local, method, path, &headers, &body).await?;
    Ok((status, serde_json::from_str(&answer)?))
}

/// A request from a page of the server on another computer.
async fn remote(server: &Server, token: &str, path: &str, body: &str) -> TestResult<(u16, String)> {
    let bearer = format!("Bearer {token}");
    let headers = [
        ("Host", HOST),
        ("Origin", PAGE),
        ("X-Forwarded-For", PHONE),
        ("Authorization", &bearer),
    ];
    let (status, _, answer) = http_with(server.remote, "POST", path, &headers, body).await?;
    Ok((status, answer))
}

async fn closes(socket: &mut Socket) -> TestResult {
    let closed = async { while let Some(Ok(_)) = socket.next().await {} };
    Ok(tokio::time::timeout(PATIENCE, closed)
        .await
        .map_err(|_| "the socket of an ended session stayed open")?)
}

async fn answers(socket: &mut Socket, id: u64) -> TestResult {
    let probe = call(socket, id, "server.probe", &json!({})).await?;
    assert_eq!(probe["_tag"], "Success", "{probe}");
    Ok(())
}

#[tokio::test]
async fn a_person_lets_a_device_in_sees_it_and_revokes_it() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let app = app(&server)?;
    let asked = json!({ "label": "My phone", "access": "reply" });
    let (status, code) = local(&server, &app, ("POST", PAIR), &asked).await?;
    assert_eq!(status, 200, "{code}");
    let code = code["credential"].as_str().ok_or("no code")?;
    let (status, _, paired) = server.pair(PHONE, code).await?;
    assert_eq!(status, 200, "{paired}");
    let phone = paired["access_token"].as_str().ok_or("no token")?;
    let mut socket = server.open_as_a_browser(phone).await?;
    answers(&mut socket, 1).await?;

    let (status, list) = local(&server, &app, ("GET", LIST), &json!(null)).await?;
    assert_eq!(status, 200, "{list}");
    let clients = list["clients"].as_array().ok_or("no list")?;
    assert_eq!(clients.len(), 1, "{list}");
    assert_eq!(clients[0]["label"], "My phone");
    assert_eq!(clients[0]["access"], "reply");
    assert_eq!(clients[0]["connected"], true);
    assert!(clients[0]["lastConnectedAt"].is_string());
    let text = list.to_string();
    for secret in [phone, code, app.as_str()] {
        assert!(!text.contains(secret));
    }

    let id = json!({ "sessionId": clients[0]["sessionId"] });
    let revoked = local(&server, &app, ("POST", REVOKE), &id).await?;
    assert_eq!(revoked, (200, json!({ "revoked": true })));
    closes(&mut socket).await?;
    assert_eq!(remote(&server, phone, TICKET, "").await?.0, 401);
    let again = local(&server, &app, ("POST", REVOKE), &id).await?;
    assert_eq!(again, (200, json!({ "revoked": false })));
    let (_, list) = local(&server, &app, ("GET", LIST), &json!(null)).await?;
    assert_eq!(list, json!({ "clients": [] }));
    Ok(())
}

#[tokio::test]
async fn the_listener_for_other_computers_administers_no_devices() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let phone = session_id(&server.token(&["orchestration:read"]).await?)?;
    // A session that may administer the server on this computer.
    let admin = server.own.access.issue_cli_session("laptop", now_ms());
    let admin = admin.map_err(|error| format!("issue test session: {error:?}"))?;
    let bearer = format!("Bearer {}", admin.token);
    let revoke = json!({ "sessionId": phone }).to_string();
    for (method, path, body) in [
        ("GET", LIST, ""),
        ("POST", LIST, ""),
        ("POST", REVOKE, revoke.as_str()),
        ("POST", PAIR, "{}"),
    ] {
        let headers = [("Host", HOST), ("Authorization", &bearer)];
        let (status, _, answer) = http_with(server.remote, method, path, &headers, body).await?;
        assert_eq!(status, 404, "{method} {path}: {answer}");
    }
    assert!(server.own.access.is_live(&phone, now_ms()));
    let (status, _) = local(&server, &admin.token, ("GET", LIST), &json!(null)).await?;
    assert_eq!(status, 200);
    Ok(())
}

#[tokio::test]
async fn a_device_that_signs_out_ends_its_own_session_alone() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let phone = server.token(&["orchestration:read"]).await?;
    let tablet = server.token(&["orchestration:read"]).await?;
    let mut leaving = server.open_as_a_browser(&phone).await?;
    let mut staying = server.open_as_a_browser(&tablet).await?;

    // Naming another device's session ends neither.
    let other = json!({ "sessionId": session_id(&tablet)? }).to_string();
    assert_eq!(remote(&server, &phone, SIGN_OUT, &other).await?.0, 400);
    // Another site's page cannot sign a visitor out, whatever it holds.
    let bearer = format!("Bearer {phone}");
    let headers = [
        ("Host", HOST),
        ("Origin", "https://evil.example"),
        ("Authorization", &bearer),
    ];
    let evil = http_with(server.remote, "POST", SIGN_OUT, &headers, "").await?;
    assert_eq!(evil.0, 403);
    answers(&mut leaving, 1).await?;

    assert_eq!(
        remote(&server, &phone, SIGN_OUT, "").await?,
        (204, String::new())
    );
    closes(&mut leaving).await?;
    assert_eq!(remote(&server, &phone, TICKET, "").await?.0, 401);
    answers(&mut staying, 1).await?;
    Ok(())
}

#[tokio::test]
async fn signing_out_without_a_session_says_nothing_and_is_limited() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let ended = server.token(&["orchestration:read"]).await?;
    assert_eq!(remote(&server, &ended, SIGN_OUT, "").await?.0, 204);
    let ask = async |token: &str| -> TestResult<(u16, Value)> {
        let bearer = format!("Bearer {token}");
        let headers = [
            ("Host", HOST),
            ("X-Forwarded-For", STRANGER),
            ("Authorization", bearer.as_str()),
        ];
        let answer = http_with(server.remote, "POST", SIGN_OUT, &headers, "").await?;
        let mut body: Value = serde_json::from_str(&answer.2)?;
        body["traceId"] = Value::Null;
        Ok((answer.0, body))
    };
    // A session that was real and one that never was are told apart by nobody.
    let refused = ask(&ended).await?;
    assert_eq!(refused.0, 401);
    assert_eq!(ask("not.atoken").await?, refused);
    let mut last = 401;
    for _ in 0..19 {
        last = ask("not.atoken").await?.0;
    }
    assert_eq!(last, 429);
    Ok(())
}

#[tokio::test]
async fn a_socket_that_opens_while_its_session_is_revoked_does_not_stay() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let address = format!("ws://127.0.0.1:{}/ws", server.remote);
    // Pairing this many devices would be limited.
    let device = Issue {
        subject: pairing::SUBJECT,
        scopes: &["orchestration:read".to_owned()],
        method: "bearer-access-token",
        ttl_ms: SESSION_TTL_MS,
        renewal_window_ms: None,
        proof_key: None,
        client: &Client::default(),
    };
    // Fewer than the refusals in a row that have an address wait. Each revokes a little later, so
    // some do before the socket opens, some while it does and some after.
    for round in 0..15 {
        let issued = server.own.access.issue(&device, now_ms());
        let issued = issued.map_err(|error| format!("issue test session: {error:?}"))?;
        let (access, id) = (server.own.access.clone(), issued.session_id);
        let revoke = tokio::task::spawn_blocking(move || {
            std::thread::sleep(Duration::from_micros(300 * round));
            access.revoke_device(&id, now_ms())
        });
        let open = connect_with_status(&address, Some(&issued.token));
        let (opened, revoked) = tokio::join!(open, revoke);
        revoked?.map_err(|error| format!("revoke test session: {error:?}"))?;
        match opened? {
            Ok(mut socket) => closes(&mut socket).await?,
            Err(status) => assert_eq!(status, 401),
        }
    }
    Ok(())
}

/// A device that was revoked read files on for an hour, by the addresses it got before.
#[tokio::test]
async fn an_address_of_a_file_ends_with_the_session_it_was_made_for() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let attachment = "t-11111111-1111-4111-8111-111111111111-txt";
    let file = format!("userdata/attachments/{attachment}.txt");
    std::fs::write(dir.path().join(file), "private")?;
    let file = json!({ "resource": { "_tag": "attachment", "attachmentId": attachment } });
    let upload = json!({ "name": "a.png", "mimeType": "image/png", "sizeBytes": 5 });
    let phone = server
        .token(&["orchestration:read", "orchestration:operate"])
        .await?;
    let tablet = server.token(&["orchestration:read"]).await?;
    let address = async |token: &str, method: &str, input: &Value| -> TestResult<String> {
        let mut socket = server.open_as_a_browser(token).await?;
        let made = call(&mut socket, 1, method, input).await?;
        let url = made["value"]["relativeUrl"].as_str();
        Ok(url.ok_or_else(|| format!("no address: {made}"))?.to_owned())
    };
    let phones = address(&phone, "assets.createUrl", &file).await?;
    let tablets = address(&tablet, "assets.createUrl", &file).await?;
    let uploads = address(&phone, "attachments.createUploadUrl", &upload).await?;
    // An address needs no credential besides itself.
    let get = async |port: u16, path: &str| http_with(port, "GET", path, &[], "").await;
    assert_eq!(get(server.remote, &phones).await?.2, "private");

    let revoked = server
        .own
        .access
        .revoke_device(&session_id(&phone)?, now_ms());
    revoked.map_err(|error| format!("revoke test session: {error:?}"))?;
    for port in [server.remote, server.local] {
        assert_eq!(get(port, &phones).await?.0, 404);
        let upload = http_with(port, "POST", &uploads, &[], "12345").await?;
        assert_eq!(upload.0, 404);
        assert_eq!(get(port, &tablets).await?.2, "private");
    }
    Ok(())
}
