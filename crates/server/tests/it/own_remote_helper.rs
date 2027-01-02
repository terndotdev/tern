//! The listener for tern's tailnet helper: whom it takes a visitor to be, whom it refuses, and
//! what it shares with the listener for a proxy of the user's. A stand-in for the helper does what
//! the real one does with a connection whose TLS it ended (`tailnet/carry.go`): it writes the
//! header and copies bytes.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use futures_util::StreamExt;
use serde_json::json;
use tern_server::own::remote::Listening;
use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::AbortHandle;

use crate::common::{PATIENCE, TestResult, call};
use crate::own_access::{http_with, session_id};
use crate::own_remote::{GUESSED_AT, HOST, PHONE, STRANGER, Server, start};

const SECRET: [u8; 32] = [0x5E; 32];
const WRONG_CODE: &str = "WRQNGCQDE234";

/// What the helper writes before a connection of `visitor`'s.
fn header(visitor: &str, secret: &[u8]) -> TestResult<Vec<u8>> {
    let visitor: IpAddr = visitor.parse()?;
    let mut rest = Vec::new();
    let family = match visitor {
        IpAddr::V4(visitor) => {
            rest.extend(visitor.octets());
            rest.extend(Ipv4Addr::LOCALHOST.octets());
            0x11
        }
        IpAddr::V6(visitor) => {
            rest.extend(visitor.octets());
            rest.extend(Ipv4Addr::LOCALHOST.to_ipv6_mapped().octets());
            0x21
        }
    };
    // Both ports, and then the secret after its type and length.
    rest.extend([0xC3, 0x50, 0x0E, 0xC5, 0xE0]);
    rest.extend(u16::try_from(secret.len())?.to_be_bytes());
    rest.extend(secret);
    let mut header = b"\r\n\r\n\0\r\nQUIT\n\x21".to_vec();
    header.push(family);
    header.extend(u16::try_from(rest.len())?.to_be_bytes());
    header.extend(rest);
    Ok(header)
}

/// The helper as one visitor comes through it. Ends when dropped.
struct Through {
    port: u16,
    carrying: AbortHandle,
}

impl Drop for Through {
    fn drop(&mut self) {
        self.carrying.abort();
    }
}

/// Carries whoever connects to a port of its own to `listener` as `visitor`.
async fn through(listener: SocketAddr, visitor: &str) -> TestResult<Through> {
    let header = header(visitor, &SECRET)?;
    let outside = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = outside.local_addr()?.port();
    let carrying = tokio::spawn(async move {
        while let Ok((mut visitor, _)) = outside.accept().await {
            let header = header.clone();
            tokio::spawn(async move {
                let mut server = TcpStream::connect(listener).await?;
                server.write_all(&header).await?;
                copy_bidirectional(&mut visitor, &mut server).await
            });
        }
    });
    Ok(Through {
        port,
        carrying: carrying.abort_handle(),
    })
}

async fn listen(server: &Server) -> TestResult<Listening> {
    let listening = server
        .own
        .remote
        .listen_to_helper(&server.own, SECRET.into());
    Ok(listening
        .await
        .map_err(|error| format!("listen for the helper: {error:?}"))?)
}

/// What is sent back on a connection that begins with `sent`, until the server closes it.
async fn answered(listener: SocketAddr, sent: &[u8]) -> TestResult<Vec<u8>> {
    let mut stream = TcpStream::connect(listener).await?;
    stream.write_all(sent).await?;
    let mut answer = Vec::new();
    // The server may close while there is more to read, which can end the connection with an error.
    let _ = tokio::time::timeout(PATIENCE, stream.read_to_end(&mut answer))
        .await
        .map_err(|_| "the connection stayed open")?;
    Ok(answer)
}

/// Behind a helper that copies bytes alone, whoever made up an address for each try never had to
/// wait.
#[tokio::test]
async fn a_visitor_who_makes_up_addresses_still_has_to_wait() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = start(dir.path()).await?;
    let listening = listen(&server).await?;
    server.own.remote.set_clock(|| GUESSED_AT);
    // The second has the address a proxy has, whose requests are believed.
    for visitor in [STRANGER, "127.0.0.1"] {
        let visitor = through(listening.address(), visitor).await?;
        server.remote = visitor.port;
        for made_up in 1..=5 {
            let made_up = format!("192.0.2.{made_up}");
            assert_eq!(server.pair(&made_up, WRONG_CODE).await?.0, 401);
        }
        assert_eq!(server.pair("192.0.2.6", WRONG_CODE).await?.0, 429);
    }
    // Nor does naming someone else keep them out.
    let named = through(listening.address(), "192.0.2.1").await?;
    server.remote = named.port;
    assert_eq!(server.pair(STRANGER, WRONG_CODE).await?.0, 401);
    Ok(())
}

#[tokio::test]
async fn devices_of_a_tailnet_wait_each_for_their_own_mistakes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = start(dir.path()).await?;
    let listening = listen(&server).await?;
    server.own.remote.set_clock(|| GUESSED_AT);
    let guessing = through(listening.address(), "fd7a:115c:a1e0::1").await?;
    let other = through(listening.address(), "fd7a:115c:a1e0::2").await?;
    server.remote = guessing.port;
    for _ in 0..5 {
        assert_eq!(server.pair(PHONE, WRONG_CODE).await?.0, 401);
    }
    assert_eq!(server.pair(PHONE, WRONG_CODE).await?.0, 429);
    server.remote = other.port;
    assert_eq!(server.pair(PHONE, WRONG_CODE).await?.0, 401);
    Ok(())
}

#[tokio::test]
async fn a_phone_pairs_and_connects_through_the_helper_as_its_own_page_alone() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = start(dir.path()).await?;
    let listening = listen(&server).await?;
    let phone = through(listening.address(), PHONE).await?;
    server.remote = phone.port;
    // `pair` and `open_as_a_browser` send the `Host` and `Origin` of the page.
    let token = server.token(&["orchestration:read"]).await?;
    let mut socket = server.open_as_a_browser(&token).await?;
    let probe = call(&mut socket, 1, "server.probe", &json!({})).await?;
    assert_eq!(probe["_tag"], "Success", "{probe}");

    let bearer = format!("Bearer {token}");
    let headers = [
        ("Host", HOST),
        ("Origin", "https://evil.example"),
        ("Authorization", &bearer),
    ];
    let path = "/api/auth/websocket-ticket/rpc";
    let other_site = http_with(phone.port, "POST", path, &headers, "").await?;
    assert_eq!(other_site.0, 403);

    // The session says where the phone was, and not where its request said.
    let session = session_id(&token)?;
    let recorded: String = server.own.db.read(|db| {
        db.query_row(
            "SELECT client_ip_address FROM auth_sessions WHERE session_id = ?1",
            [&session],
            |row| row.get(0),
        )
    })?;
    assert_eq!(recorded, PHONE);
    Ok(())
}

#[tokio::test]
async fn a_program_without_the_secret_gets_no_answer() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = start(dir.path()).await?;
    let listening = listen(&server).await?;
    let request = format!("GET / HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n");
    let request = request.as_bytes();
    let good = [&header(PHONE, &SECRET)?, request].concat();
    let answer = answered(listening.address(), &good).await?;
    assert!(answer.starts_with(b"HTTP/1.1 "));
    for start in [
        Vec::new(),
        header(PHONE, &[0x5F; 32])?,
        header(PHONE, &SECRET[1..])?,
        header(PHONE, &[])?,
        b"PROXY TCP4 203.0.113.7 127.0.0.1 50000 3781\r\n".to_vec(),
    ] {
        let answer = answered(listening.address(), &[&start, request].concat()).await?;
        assert_eq!(String::from_utf8_lossy(&answer), "", "{start:?}");
    }
    Ok(())
}

#[tokio::test]
async fn each_listener_ends_alone_and_both_count_the_same_mistakes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut server = start(dir.path()).await?;
    let listening = listen(&server).await?;
    let token = server.token(&["orchestration:read"]).await?;
    let mut behind_a_proxy = server.open_as_a_browser(&token).await?;

    // Who has to wait behind a proxy waits behind the helper as well.
    server.own.remote.set_clock(|| GUESSED_AT);
    for _ in 0..5 {
        assert_eq!(server.pair(STRANGER, WRONG_CODE).await?.0, 401);
    }
    let stranger = through(listening.address(), STRANGER).await?;
    server.remote = stranger.port;
    assert_eq!(server.pair(PHONE, WRONG_CODE).await?.0, 429);

    let phone = through(listening.address(), PHONE).await?;
    server.remote = phone.port;
    let mut behind_the_helper = server.open_as_a_browser(&token).await?;
    listening.stop().await;
    let ended = async { while let Some(Ok(_)) = behind_the_helper.next().await {} };
    tokio::time::timeout(PATIENCE, ended)
        .await
        .map_err(|_| "a socket outlived the helper's listener")?;
    let probe = call(&mut behind_a_proxy, 1, "server.probe", &json!({})).await?;
    assert_eq!(probe["_tag"], "Success", "{probe}");

    // The other way round, and the next start of the helper has a secret of its own.
    let next = server
        .own
        .remote
        .listen_to_helper(&server.own, [1; 32].into());
    let next = next
        .await
        .map_err(|error| format!("listen again: {error:?}"))?;
    server.own.remote.stop().await;
    let ended = async { while let Some(Ok(_)) = behind_a_proxy.next().await {} };
    tokio::time::timeout(PATIENCE, ended)
        .await
        .map_err(|_| "a socket outlived the proxy's listener")?;
    let request = format!("GET / HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n");
    for (secret, served) in [(SECRET, false), ([1; 32], true)] {
        let sent = [&header(PHONE, &secret)?, request.as_bytes()].concat();
        let answer = answered(next.address(), &sent).await?;
        assert_eq!(answer.starts_with(b"HTTP/1.1 "), served);
    }
    Ok(())
}
