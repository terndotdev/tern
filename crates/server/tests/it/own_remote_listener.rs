//! Turning the listener for clients on other computers on and off while the server runs: what ends
//! with it and what goes on, what a second call or a taken port leads to, and who may do it.

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::common::ports::{OwnPort, refused};
use crate::common::{PATIENCE, Socket, TestResult, call, connect, connect_with_status};
use crate::own_access::{http_with, pairing_form};
use crate::own_remote::{GUESSED_AT, HOST, STRANGER, Server, now_ms, start, start_with};

const STATE: &str = "/api/remote-listener";
const START: &str = "/api/remote-listener/start";
const STOP: &str = "/api/remote-listener/stop";
/// Any port that is free. A test that starts the listener again asks for this, since another test
/// may have been given the port it had before. One that needs that very port, or connects to it
/// while the listener is off, takes an [`OwnPort`].
const ANY_PORT: &str = "127.0.0.1:0";

fn administrator(server: &Server) -> TestResult<String> {
    let issued = server.own.access.issue_app_session(now_ms());
    Ok(issued
        .map_err(|error| format!("issue test app session: {error:?}"))?
        .token)
}

/// A request to `port`, with `token`.
async fn ask(
    port: u16,
    token: &str,
    (method, path): (&str, &str),
    body: &str,
) -> TestResult<(u16, Value)> {
    let bearer = format!("Bearer {token}");
    let headers = [("Host", HOST), ("Authorization", bearer.as_str())];
    let (status, _, answer) = http_with(port, method, path, &headers, body).await?;
    Ok((status, serde_json::from_str(&answer).unwrap_or(Value::Null)))
}

async fn start_on(server: &Server, token: &str, address: &str) -> TestResult<(u16, Value)> {
    let body = json!({ "address": address }).to_string();
    ask(server.local, token, ("POST", START), &body).await
}

async fn stop(server: &Server, token: &str) -> TestResult<(u16, Value)> {
    ask(server.local, token, ("POST", STOP), "").await
}

fn off() -> (u16, Value) {
    (200, json!({ "listening": false, "address": null }))
}

fn on(port: u16) -> (u16, Value) {
    let address = format!("127.0.0.1:{port}");
    (200, json!({ "listening": true, "address": address }))
}

/// The port that `state` says the server listens on, if it does.
fn port_in(state: &Value) -> TestResult<Option<u16>> {
    let Some(address) = state["address"].as_str() else {
        return Ok(None);
    };
    Ok(Some(address.parse::<SocketAddr>()?.port()))
}

/// Whether `server` answers remote clients on `port`, and not someone who was given it since.
async fn listens_on(server: &Server, port: u16) -> TestResult<bool> {
    let path = "/.well-known/tern/environment";
    let Ok((_, _, answer)) = http_with(port, "GET", path, &[("Host", HOST)], "").await else {
        return Ok(false);
    };
    let answer: Value = serde_json::from_str(&answer).unwrap_or(Value::Null);
    let environment = server.own.environment().ok_or("not described")?;
    Ok(answer["environmentId"] == environment.id.as_str())
}

async fn ends(what: &str, end: impl Future<Output = ()>) -> TestResult {
    Ok(tokio::time::timeout(PATIENCE, end)
        .await
        .map_err(|_| format!("{what} outlived the listener"))?)
}

async fn answers(socket: &mut Socket, id: u64) -> TestResult {
    let probe = call(socket, id, "server.probe", &json!({})).await?;
    assert_eq!(probe["_tag"], "Success", "{probe}");
    Ok(())
}

#[tokio::test]
async fn stopping_closes_what_came_through_it_and_nothing_else() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (port, listener) = OwnPort::listen().await?;
    let server = start_with(dir.path(), listener).await?;
    let app = administrator(&server)?;
    let phone = server.token(&["orchestration:read"]).await?;
    let mut here = connect(&format!("ws://127.0.0.1:{}/ws", server.local), &app).await?;
    let mut outside = server.open_as_a_browser(&phone).await?;
    answers(&mut outside, 1).await?;

    // A connection that has sent half a request, and one whose large answer nobody reads.
    let mut waiting = TcpStream::connect(("127.0.0.1", server.remote)).await?;
    waiting.write_all(b"GET / HTTP/1.1\r\n").await?;
    let attachment = "t-11111111-1111-4111-8111-111111111111-txt";
    let file = dir
        .path()
        .join(format!("userdata/attachments/{attachment}.txt"));
    let size = 40 * 1024 * 1024;
    std::fs::write(file, vec![b'a'; size])?;
    let resource = json!({ "resource": { "_tag": "attachment", "attachmentId": attachment } });
    let made = call(&mut outside, 2, "assets.createUrl", &resource).await?;
    let url = made["value"]["relativeUrl"].as_str().ok_or("no address")?;
    let mut reading = TcpStream::connect(("127.0.0.1", server.remote)).await?;
    let request = format!("GET {url} HTTP/1.1\r\nHost: {HOST}\r\n\r\n");
    reading.write_all(request.as_bytes()).await?;
    let mut first = [0; 15];
    reading.read_exact(&mut first).await?;
    assert_eq!(&first, b"HTTP/1.1 200 OK");

    assert_eq!(
        ask(server.local, &app, ("GET", STATE), "").await?,
        on(server.remote)
    );
    assert_eq!(stop(&server, &app).await?, off());
    ends("a socket", async {
        while let Some(Ok(_)) = outside.next().await {}
    })
    .await?;
    ends("a half-sent request", async {
        let _ = waiting.read_to_end(&mut Vec::new()).await;
    })
    .await?;
    let mut received = Vec::new();
    ends("a response", async {
        let _ = reading.read_to_end(&mut received).await;
    })
    .await?;
    assert!(received.len() < size, "the whole file was sent");
    ends("the port", refused(port.address)).await?;
    assert_eq!(ask(server.local, &app, ("GET", STATE), "").await?, off());
    answers(&mut here, 1).await?;

    // On the same port again, for the device that was paired before.
    let address = port.address.to_string();
    assert_eq!(start_on(&server, &app, &address).await?, on(server.remote));
    let mut outside = server.open_as_a_browser(&phone).await?;
    answers(&mut outside, 1).await?;
    answers(&mut here, 2).await?;
    Ok(())
}

#[tokio::test]
async fn turning_it_off_and_on_forgives_nobody_who_guessed_codes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = start(dir.path()).await?;
    let app = administrator(&server)?;
    server.own.remote.set_clock(|| GUESSED_AT);
    for _ in 0..5 {
        assert_eq!(server.pair(STRANGER, "WRQNGCQDE234").await?.0, 401);
    }
    assert_eq!(server.pair(STRANGER, "WRQNGCQDE234").await?.0, 429);
    // The wait runs on while the listener is off, and is over after 30 seconds.
    server.own.remote.set_clock(|| GUESSED_AT + 29_999);
    stop(&server, &app).await?;
    let (status, started) = start_on(&server, &app, ANY_PORT).await?;
    assert_eq!(status, 200, "{started}");
    server.remote = port_in(&started)?.ok_or("it did not start")?;
    assert_eq!(server.pair(STRANGER, "WRQNGCQDE234").await?.0, 429);
    server.own.remote.set_clock(|| GUESSED_AT + 30_000);
    assert_eq!(server.pair(STRANGER, "WRQNGCQDE234").await?.0, 401);
    Ok(())
}

#[tokio::test]
async fn a_call_that_changes_nothing_or_fails_leaves_the_state_it_names() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let app = administrator(&server)?;
    let phone = server.token(&["orchestration:read"]).await?;
    let mut outside = server.open_as_a_browser(&phone).await?;
    let state = async || ask(server.local, &app, ("GET", STATE), "").await;

    // Starting what runs does not disturb who is connected.
    for same in [format!("127.0.0.1:{}", server.remote), ANY_PORT.into()] {
        assert_eq!(start_on(&server, &app, &same).await?, on(server.remote));
    }
    let taken = TcpListener::bind(ANY_PORT).await?;
    let taken = format!("127.0.0.1:{}", taken.local_addr()?.port());
    let (status, answer) = start_on(&server, &app, &taken).await?;
    assert_eq!(
        (status, &answer["reason"]),
        (409, &json!("already_listening"))
    );
    assert_eq!(state().await?, on(server.remote));
    answers(&mut outside, 1).await?;

    assert_eq!(stop(&server, &app).await?, off());
    assert_eq!(stop(&server, &app).await?, off());
    let (port, taken) = OwnPort::listen().await?;
    let busy = port.address.to_string();
    for (address, status, reason) in [
        (busy.as_str(), 409, "address_in_use"),
        ("0.0.0.0:0", 400, "address_not_loopback"),
        ("127.0.0.1", 400, "invalid_address"),
    ] {
        let answer = start_on(&server, &app, address).await?;
        assert_eq!((answer.0, &answer.1["reason"]), (status, &json!(reason)));
        assert!(answer.1["detail"].is_string(), "{answer:?}");
        assert_eq!(state().await?, off());
    }
    let (status, answer) = ask(server.local, &app, ("POST", START), "{}").await?;
    assert_eq!(
        (status, &answer["reason"]),
        (400, &json!("invalid_payload"))
    );
    drop(taken);
    ends("the port", refused(port.address)).await?;
    assert_eq!(
        start_on(&server, &app, &busy).await?,
        on(port.address.port())
    );
    Ok(())
}

#[tokio::test]
async fn calls_at_once_leave_it_as_the_state_says() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let app = administrator(&server)?;
    let mut before = Some(server.remote);
    for _ in 0..5 {
        let (a, b, c, d) = tokio::join!(
            start_on(&server, &app, ANY_PORT),
            stop(&server, &app),
            start_on(&server, &app, ANY_PORT),
            stop(&server, &app),
        );
        let (a, c) = (a?, c?);
        assert_eq!([a.0, b?.0, c.0, d?.0], [200; 4]);
        let (_, state) = ask(server.local, &app, ("GET", STATE), "").await?;
        let now = port_in(&state)?;
        assert_eq!(state["listening"], now.is_some(), "{state}");
        if let Some(port) = now {
            assert!(listens_on(&server, port).await?, "it is off: {state}");
        }
        // Nor does it listen where it did before, or did for a moment.
        for port in [before, port_in(&a.1)?, port_in(&c.1)?] {
            let Some(port) = port.filter(|_| port != now) else {
                continue;
            };
            // Windows takes two seconds to say that nobody listens.
            let still = listens_on(&server, port);
            let still = tokio::time::timeout(Duration::from_millis(300), still).await;
            assert!(!matches!(still, Ok(Ok(true))), "it listens on {port} too");
        }
        before = now;
    }
    Ok(())
}

#[tokio::test]
async fn nothing_that_connects_while_it_stops_slips_through() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (mut port, listener) = OwnPort::listen().await?;
    let server = start_with(dir.path(), listener).await?;
    let phone = server.token(&["orchestration:read"]).await?;
    for round in 0..10 {
        let address = format!("ws://{}/ws", port.address);
        let opening: Vec<_> = (0..8)
            .map(|_| {
                let (address, phone) = (address.clone(), phone.clone());
                tokio::spawn(async move {
                    // Refused, cut on the way, or open. Only the last one is left to close.
                    let opened = connect_with_status(&address, Some(&phone)).await;
                    opened.ok().and_then(Result::ok)
                })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(round)).await;
        server.own.remote.stop().await;
        for opened in opening {
            let opened = tokio::time::timeout(PATIENCE, opened).await??;
            if let Some(mut socket) = opened {
                ends("a socket", async {
                    while let Some(Ok(_)) = socket.next().await {}
                })
                .await?;
            }
        }
        // Another one, since the last may be in use a moment longer ([`refused`]).
        let (next, listener) = OwnPort::listen().await?;
        port = next;
        let started = server.own.remote.serve(&server.own, listener).await;
        started.map_err(|error| format!("start again: {error:?}"))?;
    }
    Ok(())
}

#[tokio::test]
async fn only_an_administrator_on_this_computer_controls_it() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let app = administrator(&server)?;
    // One that may administer the server on this computer, but not from outside.
    let laptop = server.own.access.issue_cli_session("laptop", now_ms());
    let laptop = laptop.map_err(|error| format!("issue test session: {error:?}"))?;
    let phone = server.token(&["orchestration:read"]).await?;
    let routes = [("GET", STATE), ("POST", START), ("POST", STOP)];
    for route in routes {
        assert_eq!(ask(server.remote, &laptop.token, route, "{}").await?.0, 404);
        let (status, answer) = ask(server.local, &phone, route, "{}").await?;
        assert_eq!(
            (status, &answer["_tag"]),
            (403, &json!("EnvironmentScopeRequiredError"))
        );
        assert_eq!(ask(server.local, "not.atoken", route, "{}").await?.0, 401);
    }
    // Seeing where it listens is not turning it off.
    let link = server
        .own
        .access
        .create_link(&["access:read".to_owned()], None, 60_000, now_ms());
    let link = link.map_err(|error| format!("create test link: {error:?}"))?;
    let form = pairing_form(&link.credential);
    let paired = http_with(server.local, "POST", "/oauth/token", &[], &form).await?;
    let paired: Value = serde_json::from_str(&paired.2)?;
    let watcher = paired["access_token"].as_str().ok_or("no token")?;
    assert_eq!(
        ask(server.local, watcher, ("GET", STATE), "").await?,
        on(server.remote)
    );
    assert_eq!(ask(server.local, watcher, ("POST", STOP), "").await?.0, 403);
    assert_eq!(
        ask(server.local, &app, ("GET", STATE), "").await?,
        on(server.remote)
    );
    Ok(())
}
