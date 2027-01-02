//! The ChatGPT sign-in against a fake OAuth server on 127.0.0.1: discovery, the token endpoint,
//! the issuer's keys and revocation answer as each test sets them. Nothing here reaches OpenAI.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};

use super::*;
use crate::provider::chatgpt::Saved;

/// A signing key of the fake issuer.
struct Key {
    kid: String,
    pair: EcdsaKeyPair,
}

impl Key {
    fn new(kid: &str) -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let pair =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref()).unwrap();
        Self {
            kid: kid.into(),
            pair,
        }
    }

    fn jwk(&self) -> Value {
        let point = self.pair.public_key().as_ref();
        json!({ "kty": "EC", "crv": "P-256", "kid": self.kid, "use": "sig", "alg": "ES256",
                "x": base64url_encode(&point[1..33]), "y": base64url_encode(&point[33..]) })
    }

    fn sign(&self, claims: &Value) -> String {
        let header = base64url_encode(
            json!({ "alg": "ES256", "kid": self.kid, "typ": "JWT" })
                .to_string()
                .as_bytes(),
        );
        let payload = base64url_encode(claims.to_string().as_bytes());
        let message = format!("{header}.{payload}");
        let signature = self
            .pair
            .sign(&SystemRandom::new(), message.as_bytes())
            .unwrap();
        format!("{message}.{}", base64url_encode(signature.as_ref()))
    }
}

#[derive(Default)]
struct Answers {
    /// The token endpoint's next answers, by status and body.
    token: VecDeque<(u16, Value)>,
    revoke: VecDeque<u16>,
    keys: Value,
    /// Every request: method, path and body.
    log: Vec<(String, String, String)>,
}

struct FakeIssuer {
    origin: String,
    answers: Arc<Mutex<Answers>>,
}

fn read_request(stream: &mut TcpStream) -> Option<(String, String, String)> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next()?.to_owned(), parts.next()?.to_owned());
    let mut length = 0;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        if header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some((method, target, String::from_utf8_lossy(&body).into_owned()))
}

impl FakeIssuer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let answers = Arc::new(Mutex::new(Answers::default()));
        let shared = answers.clone();
        let issuer = origin.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let Some((method, target, body)) = read_request(&mut stream) else {
                    continue;
                };
                let (status, answer) = {
                    let mut answers = shared.lock().unwrap();
                    answers
                        .log
                        .push((method.clone(), target.clone(), body.clone()));
                    match target.as_str() {
                        "/.well-known/openid-configuration" => (
                            200,
                            json!({ "issuer": issuer,
                                "authorization_endpoint": format!("{issuer}/oauth/authorize?stale=1"),
                                "token_endpoint": format!("{issuer}/oauth/token"),
                                "jwks_uri": format!("{issuer}/jwks"),
                                "revocation_endpoint": format!("{issuer}/oauth/revoke") }),
                        ),
                        "/models" => (
                            200,
                            json!({"models":[{"slug":"fake","display_name":"Fake","visibility":"list"}]}),
                        ),
                        "/jwks" => (200, answers.keys.clone()),
                        "/oauth/token" => answers
                            .token
                            .pop_front()
                            .unwrap_or((500, json!({ "error": "server_error" }))),
                        "/oauth/revoke" => (answers.revoke.pop_front().unwrap_or(500), json!({})),
                        _ => (404, json!({})),
                    }
                };
                let text = answer.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        Self { origin, answers }
    }

    fn endpoints(&self) -> Endpoints {
        Endpoints {
            discovery_url: Some(format!("{}/.well-known/openid-configuration", self.origin)),
            resource: RESOURCE.into(),
        }
    }

    fn keys(&self, keys: &[&Key]) {
        self.answers.lock().unwrap().keys =
            json!({ "keys": keys.iter().map(|key| key.jwk()).collect::<Vec<_>>() });
    }

    fn token(&self, status: u16, body: Value) {
        self.answers.lock().unwrap().token.push_back((status, body));
    }

    fn requests(&self, path: &str) -> Vec<String> {
        self.answers
            .lock()
            .unwrap()
            .log
            .iter()
            .filter(|(_, target, _)| target == path)
            .map(|(_, _, body)| body.clone())
            .collect()
    }
}

fn auth(scratch: &tempfile::TempDir, issuer: &FakeIssuer) -> Arc<ChatGptAuth> {
    ChatGptAuth::new(
        scratch.path().to_owned(),
        "work",
        issuer.endpoints(),
        Arc::new(|| Ok("0b6c3c1e-1d3a-4bde-9d43-5d1b7c8f2a10".to_owned())),
    )
}

fn query(url: &str) -> HashMap<String, String> {
    Url::parse(url)
        .unwrap()
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

/// A GET from the browser: its status line and body.
async fn browse(url: String) -> (String, String) {
    tokio::task::spawn_blocking(move || {
        let url = Url::parse(&url).unwrap();
        let mut stream =
            TcpStream::connect((url.host_str().unwrap(), url.port().unwrap())).unwrap();
        let target = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_owned(),
        };
        write!(stream, "GET {target} HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n").unwrap();
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
        let status = response.lines().next().unwrap_or_default().to_owned();
        let body = response
            .split_once("\r\n\r\n")
            .map(|(_, body)| body.to_owned())
            .unwrap_or_default();
        (status, body)
    })
    .await
    .unwrap()
}

/// A sign-in the browser answers with what `answer` makes of the authorization request, after
/// `issue` sets the token endpoint's answer for it.
async fn sign_in(
    auth: &Arc<ChatGptAuth>,
    method: &str,
    issue: impl FnOnce(&HashMap<String, String>),
    answer: impl FnOnce(&HashMap<String, String>) -> String,
) -> (Result<(), Failure>, HashMap<String, String>, String) {
    let (shown, mut urls) = tokio::sync::mpsc::unbounded_channel();
    let interaction = Interaction {
        flow_id: "flow-1".into(),
        show: Box::new(move |interaction, _| {
            let _ = shown.send(interaction["url"].as_str().unwrap().to_owned());
        }),
        verifying: Box::new(|| {}),
    };
    let running = {
        let auth = auth.clone();
        let method = method.to_owned();
        tokio::spawn(async move { auth.authenticate(&method, interaction).await })
    };
    let Some(url) = urls.recv().await else {
        return (running.await.unwrap(), HashMap::new(), String::new());
    };
    let request = query(&url);
    issue(&request);
    let callback = format!("{}?{}", request["redirect_uri"], answer(&request));
    let (status, page) = browse(callback).await;
    assert!(status.contains("200"), "{status}");
    (running.await.unwrap(), request, page)
}

fn claims(issuer: &FakeIssuer, client: &str, nonce: &str, subject: &str) -> Value {
    let expires = jiff::Timestamp::now().as_second() + 3600;
    json!({ "iss": issuer.origin, "aud": client, "sub": subject, "nonce": nonce,
            "email": "me@example.test", "exp": expires })
}

fn tokens(id_token: String, scope: &str) -> Value {
    json!({ "access_token": "fixture-access", "refresh_token": "fixture-refresh",
            "id_token": id_token, "token_type": "Bearer", "expires_in": 3600, "scope": scope })
}

fn shared_scope() -> String {
    format!("openid email {REQUIRED_SCOPE}")
}

fn code(request: &HashMap<String, String>, client: &str) -> String {
    format!(
        "code=fixture-code&state={}&client_id={client}",
        request["state"]
    )
}

#[tokio::test]
async fn a_sign_in_saves_the_verified_account_and_reconnects_it_after_a_key_rotation() {
    let scratch = tempfile::tempdir().unwrap();
    let issuer = FakeIssuer::start();
    let first = Key::new("k1");
    issuer.keys(&[&first]);
    let auth = auth(&scratch, &issuer);

    let (result, request, page) = sign_in(
        &auth,
        "chatgpt",
        |request| {
            let id_token = first.sign(&claims(&issuer, "oaiapp_one", &request["nonce"], "user-1"));
            issuer.token(200, tokens(id_token, &shared_scope()));
        },
        |request| code(request, "oaiapp_one"),
    )
    .await;
    assert_eq!(result, Ok(()));
    assert!(page.contains("You&#39;re signed in"));
    assert!(page.contains("Return to tern to continue."));
    assert_eq!(request["client_id"], "dynamic_agent_client");
    assert_eq!(request["agent_name_hint"], "tern");
    assert_eq!(
        request["ext_agent_host_id"],
        "urn:uuid:0b6c3c1e-1d3a-4bde-9d43-5d1b7c8f2a10"
    );
    assert!(!request.contains_key("stale"));
    // PKCE: the verifier the token request sends is the one the challenge was made from.
    let exchange: HashMap<String, String> =
        url::form_urlencoded::parse(issuer.requests("/oauth/token")[0].as_bytes())
            .into_owned()
            .collect();
    assert_eq!(
        sha256_base64url(exchange["code_verifier"].as_bytes()),
        request["code_challenge"]
    );
    assert_eq!(exchange["redirect_uri"], request["redirect_uri"]);
    let saved = auth.store().read().await.unwrap().unwrap();
    assert_eq!(saved.client_id, "oaiapp_one");
    assert_eq!(saved.subject, "user-1");
    assert!(saved.shares_tokens());
    let methods = auth.methods().await.unwrap();
    assert_eq!(methods[0]["description"], "Reconnect me@example.test.");
    assert_eq!(methods[2]["name"], "me@example.test · Connection 1");
    assert_eq!(methods[2]["canRemove"], false);

    // The issuer rotated its key: the next sign-in reads the set again and reconnects the same
    // registration.
    let second = Key::new("k2");
    issuer.keys(&[&second]);
    let (result, request, _) = sign_in(
        &auth,
        "chatgpt",
        |request| {
            let id_token = second.sign(&claims(&issuer, "oaiapp_one", &request["nonce"], "user-1"));
            issuer.token(200, tokens(id_token, &shared_scope()));
        },
        |request| code(request, "oaiapp_one"),
    )
    .await;
    assert_eq!(result, Ok(()));
    assert_eq!(request["client_id"], "oaiapp_one");
    assert_eq!(request["login_hint"], "me@example.test");
    assert!(request.contains_key("id_token_hint"));
    assert_eq!(issuer.requests("/jwks").len(), 2);
}

#[tokio::test]
async fn a_redirect_pasted_from_another_computer_finishes_the_sign_in_once() {
    let scratch = tempfile::tempdir().unwrap();
    let issuer = FakeIssuer::start();
    let key = Key::new("k1");
    issuer.keys(&[&key]);
    let auth = auth(&scratch, &issuer);
    let (shown, mut shows) = tokio::sync::mpsc::unbounded_channel();
    let interaction = Interaction {
        flow_id: "flow-1".into(),
        show: Box::new(move |interaction, pasted| {
            let _ = shown.send((interaction["url"].as_str().unwrap().to_owned(), pasted));
        }),
        verifying: Box::new(|| {}),
    };
    let running = {
        let auth = auth.clone();
        tokio::spawn(async move { auth.authenticate("chatgpt", interaction).await })
    };
    let (url, pasted) = shows.recv().await.unwrap();
    let request = query(&url);
    let id_token = key.sign(&claims(&issuer, "oaiapp_one", &request["nonce"], "user-1"));
    issuer.token(200, tokens(id_token, &shared_scope()));
    let not_ours = "This redirect URL does not belong to the active ChatGPT sign-in.";
    // A redirect for another sign-in is refused, and this one still waits.
    let other = format!(
        "{}?code=fixture-code&state=someone-else&client_id=oaiapp_one",
        request["redirect_uri"]
    );
    assert_eq!(pasted(&other).unwrap_err().detail, not_ours);
    // The browser on the other computer could not reach this one's callback; its address bar
    // holds the redirect, which the person pastes.
    let redirect = format!(
        "{}?{}",
        request["redirect_uri"],
        code(&request, "oaiapp_one")
    );
    pasted(&redirect).unwrap();
    assert_eq!(running.await.unwrap(), Ok(()));
    assert_eq!(pasted(&redirect).unwrap_err().detail, not_ours);
    let saved = auth.store().read().await.unwrap().unwrap();
    assert_eq!(saved.client_id, "oaiapp_one");
    assert_eq!(saved.subject, "user-1");
}

#[tokio::test]
async fn a_sign_in_that_cannot_be_trusted_says_what_to_do() {
    let scratch = tempfile::tempdir().unwrap();
    let issuer = FakeIssuer::start();
    let key = Key::new("k1");
    issuer.keys(&[&key]);
    let auth = auth(&scratch, &issuer);

    let (result, _, page) = sign_in(
        &auth,
        "chatgpt",
        |_| {},
        |request| format!("error=access_denied&state={}", request["state"]),
    )
    .await;
    assert_eq!(result.unwrap_err().detail, DECLINED);
    assert!(page.contains("Return to tern and try signing in again."));

    // A token for another sign-in (its nonce) is not this one's.
    let (result, _, _) = sign_in(
        &auth,
        "chatgpt",
        |_| {
            let id_token = key.sign(&claims(&issuer, "oaiapp_one", "other", "user-1"));
            issuer.token(200, tokens(id_token, &shared_scope()));
        },
        |request| code(request, "oaiapp_one"),
    )
    .await;
    assert_eq!(result.unwrap_err().detail, NOT_VERIFIED);

    // A token for another client, or signed by a key the issuer does not have, neither.
    let stranger = Key::new("k1");
    let (result, _, _) = sign_in(
        &auth,
        "chatgpt",
        |request| {
            let id_token =
                stranger.sign(&claims(&issuer, "oaiapp_one", &request["nonce"], "user-1"));
            issuer.token(200, tokens(id_token, &shared_scope()));
        },
        |request| code(request, "oaiapp_one"),
    )
    .await;
    assert_eq!(result.unwrap_err().detail, NOT_VERIFIED);

    // An expired code keeps the new registration, so a reconnect can start afresh.
    let (result, _, _) = sign_in(
        &auth,
        "chatgpt",
        |_| issuer.token(400, json!({ "error": "invalid_grant" })),
        |request| code(request, "oaiapp_two"),
    )
    .await;
    assert_eq!(
        result.unwrap_err().detail,
        "This sign-in code expired. Reconnect the saved ChatGPT profile to start a fresh sign-in."
    );
    let methods = auth.methods().await.unwrap();
    assert_eq!(methods[2]["id"], "chatgpt-profile:oaiapp_two");
    assert_eq!(methods[2]["canRemove"], true);

    // The saved registration's account comes back as another one.
    let (result, _, _) = sign_in(
        &auth,
        "chatgpt-profile:oaiapp_two",
        |request| {
            let id_token = key.sign(&claims(&issuer, "oaiapp_two", &request["nonce"], "user-1"));
            issuer.token(200, tokens(id_token, "openid email"));
        },
        |request| code(request, "oaiapp_two"),
    )
    .await;
    assert_eq!(result.unwrap_err().detail, SHARING_OFF);
    let (result, _, _) = sign_in(
        &auth,
        "chatgpt-profile:oaiapp_two",
        |request| {
            let id_token = key.sign(&claims(&issuer, "oaiapp_two", &request["nonce"], "user-2"));
            issuer.token(200, tokens(id_token, &shared_scope()));
        },
        |request| code(request, "oaiapp_two"),
    )
    .await;
    assert_eq!(
        result.unwrap_err().detail,
        "This sign-in returned a different ChatGPT account. Use the different-account sign-in option instead. Your saved connection is unchanged."
    );
    // The connection saved without sharing stays, and only incomplete ones can be removed.
    assert_eq!(
        auth.remove_method("chatgpt-profile:oaiapp_two")
            .await
            .unwrap_err()
            .detail,
        "Only incomplete ChatGPT connections can be removed."
    );
}

#[tokio::test]
async fn the_callback_server_waits_for_its_own_answer() {
    let mut server = CallbackServer::start("s".repeat(43)).await.unwrap();
    let base = format!("http://127.0.0.1:{}", server.port);
    let (status, _) = browse(format!("{base}/other")).await;
    assert!(status.contains("404"));
    let (status, body) = browse(format!("{base}/auth/callback?state=wrong&code=c")).await;
    assert!(status.contains("400"));
    assert_eq!(body, "This response does not belong to the active sign-in.");
    let answered = tokio::spawn(browse(format!(
        "{base}/auth/callback?state={}&code=c",
        "s".repeat(43)
    )));
    let callback = server.next().await.unwrap();
    assert_eq!(
        callback
            .url
            .query_pairs()
            .find(|(key, _)| key == "code")
            .unwrap()
            .1,
        "c"
    );
    let (status, _) = browse(format!(
        "{base}/auth/callback?state={}&code=c",
        "s".repeat(43)
    ))
    .await;
    assert!(status.contains("410"));
    callback.respond(page(true, "n")).await;
    let (status, body) = answered.await.unwrap();
    assert!(status.contains("200"));
    assert!(body.contains("<script nonce=\"n\">"));

    let redirect = "http://127.0.0.1:4100/auth/callback";
    let accepted = |value: &str| callback_url(value, redirect, "abc").is_some();
    assert!(accepted("127.0.0.1:4100/auth/callback?state=abc&code=x"));
    assert!(accepted(
        "http://127.0.0.1:4100/auth/callback?state=abc&error=access_denied"
    ));
    assert!(!accepted(
        "http://127.0.0.1:4100/auth/callback?state=abc&code=x&error=y"
    ));
    assert!(!accepted(
        "http://127.0.0.1:4100/auth/callback?state=abc&state=abc&code=x"
    ));
    assert!(!accepted(
        "http://127.0.0.1:4101/auth/callback?state=abc&code=x"
    ));
    assert!(!accepted(
        "http://127.0.0.1:4100/auth/callback?state=abc&code=x#y"
    ));
    assert!(!accepted(
        "http://127.0.0.1:4100/auth/callback?state=abc&code=x&client_id=evil"
    ));
}

fn due_record(refresh_token: Option<&str>) -> Record {
    Record {
        client_id: "oaiapp_one".into(),
        access_token: "old-access".into(),
        refresh_token: refresh_token.map(str::to_owned),
        expires_at: (now_ms() + 10_000) as f64,
        earliest_refresh_at: None,
        scopes: vec![REQUIRED_SCOPE.into()],
        subject: "user-1".into(),
        email: Some("me@example.test".into()),
        id_token: Some("id".into()),
        issuer: None,
    }
}

async fn save(auth: &ChatGptAuth, record: Record) {
    auth.store()
        .write(&Saved {
            active_client_id: Some(record.client_id.clone()),
            sessions: vec![record],
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_renewal_keeps_the_profile_and_a_dead_refresh_token_signs_out() {
    let scratch = tempfile::tempdir().unwrap();
    let issuer = FakeIssuer::start();
    let auth = auth(&scratch, &issuer);

    let due = due_record(Some("fixture-refresh"));
    save(&auth, due.clone()).await;
    issuer.token(
        200,
        json!({ "access_token": "new-access", "refresh_token": "new-refresh",
                "token_type": "bearer", "expires_in": 3600, "scope": REQUIRED_SCOPE }),
    );
    let renewed = auth.access(Some(&due.profile_key())).await.unwrap();
    assert_eq!(renewed.access_token, "new-access");
    assert_eq!(renewed.profile_key(), due.profile_key());

    save(&auth, due.clone()).await;
    issuer.token(401, json!({ "error": "invalid_client" }));
    assert_eq!(
        auth.access(None).await.unwrap_err().detail,
        "OpenAI rejected this app's client registration. Check the ChatGPT connection configuration."
    );
    assert!(auth.store().read().await.unwrap().is_some());

    issuer.token(400, json!({ "error": "refresh_token_reused" }));
    assert_eq!(
        auth.access(None).await.unwrap_err().detail,
        "Could not renew the ChatGPT connection. Retry, or sign in again."
    );
    assert_eq!(auth.store().read().await.unwrap(), None);

    save(&auth, due_record(None)).await;
    assert_eq!(
        auth.access(None).await.unwrap_err().detail,
        "Your ChatGPT connection expired. Sign in again."
    );
    assert_eq!(auth.store().read().await.unwrap(), None);
}

#[tokio::test]
async fn a_sign_out_says_when_the_revocation_was_not_confirmed() {
    let scratch = tempfile::tempdir().unwrap();
    let issuer = FakeIssuer::start();
    let auth = auth(&scratch, &issuer);

    save(&auth, due_record(Some("fixture-refresh"))).await;
    issuer.answers.lock().unwrap().revoke = VecDeque::from([503, 502, 500]);
    assert_eq!(
        auth.logout().await.unwrap().as_deref(),
        Some(
            "Signed out locally. Remote revocation could not be confirmed. Disconnect the app in ChatGPT Settings."
        )
    );
    assert_eq!(issuer.requests("/oauth/revoke").len(), 3);
    assert_eq!(auth.store().read().await.unwrap(), None);

    save(&auth, due_record(Some("fixture-refresh"))).await;
    issuer.answers.lock().unwrap().revoke = VecDeque::from([200]);
    assert_eq!(auth.logout().await.unwrap(), None);
    assert_eq!(issuer.requests("/oauth/revoke").len(), 4);
}

#[test]
fn an_id_token_is_checked_for_its_issuer_client_and_time() {
    let issuer = "https://issuer.test";
    let key = Key::new("k1");
    let keys = json!({ "keys": [key.jwk()] });
    let now = 1_000_000.0;
    let token = |claims: Value| key.sign(&claims);
    let good = json!({ "iss": issuer, "aud": "oaiapp_a", "sub": "u", "exp": 1_000_100 });
    assert_eq!(
        verify(&token(good.clone()), &keys, issuer, "oaiapp_a", now)
            .unwrap()
            .subject,
        "u"
    );
    assert_eq!(
        verify(&token(good.clone()), &keys, issuer, "oaiapp_b", now),
        Err(Rejected::Invalid)
    );
    let expired = json!({ "iss": issuer, "aud": "oaiapp_a", "sub": "u", "exp": 999_990 });
    assert_eq!(
        verify(&token(expired), &keys, issuer, "oaiapp_a", now),
        Err(Rejected::Invalid)
    );
    let no_expiry = json!({ "iss": issuer, "aud": ["oaiapp_a"], "sub": "u" });
    assert_eq!(
        verify(&token(no_expiry), &keys, issuer, "oaiapp_a", now),
        Err(Rejected::Invalid)
    );
    let other = json!({ "keys": [Key::new("k2").jwk()] });
    assert_eq!(
        verify(&token(good), &other, issuer, "oaiapp_a", now),
        Err(Rejected::KeyNotFound)
    );
}

#[tokio::test]
async fn refreshing_one_registration_never_selects_it_or_clears_another() {
    let scratch = tempfile::tempdir().unwrap();
    let issuer = FakeIssuer::start();
    let auth = auth(&scratch, &issuer);
    let a = due_record(Some("fixture-a"));
    let b = Record {
        client_id: "oaiapp_two".into(),
        subject: "user-2".into(),
        refresh_token: Some("fixture-b".into()),
        ..a.clone()
    };
    let both = Saved {
        active_client_id: Some(a.client_id.clone()),
        sessions: vec![a.clone(), b.clone()],
    };
    for error in ["invalid_client", "invalid_grant"] {
        auth.store.write(&both).await.unwrap();
        issuer.token(400, json!({"error":error}));
        assert!(auth.renew(b.clone()).await.is_err());
        let saved = auth.store.saved().await.unwrap();
        assert!(saved.active() == Some(&a));
        assert_eq!(
            saved.sessions.len(),
            if error == "invalid_client" { 2 } else { 1 }
        );
    }
    // A turn on A needs another token after B became active.
    auth.store
        .write(&Saved {
            active_client_id: Some(b.client_id.clone()),
            ..both
        })
        .await
        .unwrap();
    issuer.token(200,json!({"access_token":"fixture-replacement","refresh_token":"fixture-next","token_type":"Bearer","expires_in":3600,"scope":REQUIRED_SCOPE}));
    auth.renew(a.clone()).await.unwrap();
    let saved = auth.store.saved().await.unwrap();
    assert!(saved.active() == Some(&b));
    let renewed = saved
        .sessions
        .iter()
        .find(|s| s.client_id == a.client_id)
        .unwrap();
    assert_eq!(renewed.profile_key(), a.profile_key());
    assert!(renewed.access_token == "fixture-replacement");
    let requests = issuer.requests("/oauth/token");
    for (request, record) in requests.iter().zip([&b, &b, &a]) {
        let fields: HashMap<_, _> = url::form_urlencoded::parse(request.as_bytes())
            .into_owned()
            .collect();
        assert_eq!(fields["client_id"], record.client_id);
        assert!(Some(&fields["refresh_token"]) == record.refresh_token.as_ref());
    }
}

#[tokio::test]
async fn selection_checks_the_workspace_binding_before_using_the_catalog() {
    let scratch = tempfile::tempdir().unwrap();
    let issuer = FakeIssuer::start();
    let key = Key::new("fixture");
    issuer.keys(&[&key]);
    let auth = auth(&scratch, &issuer);
    for (client, subject) in [("oaiapp_b", "b"), ("oaiapp_a", "a")] {
        let (result, _, _) = sign_in(
            &auth,
            CHANGE_ACCOUNT,
            |req| {
                let token = key.sign(&claims(&issuer, client, &req["nonce"], subject));
                issuer.token(200, tokens(token, &shared_scope()));
            },
            |req| code(req, client),
        )
        .await;
        result.unwrap();
    }
    let initial = auth.store.saved().await.unwrap();
    assert_eq!(initial.active_client_id.as_deref(), Some("oaiapp_a"));
    let list = auth.methods().await.unwrap();
    let url = format!("{}/models", issuer.origin);
    for problem in ["subject", "audience", "missing"] {
        let mut saved = initial.clone();
        let wrong = Some(key.sign(&claims(&issuer, "oaiapp_a", "saved", "b")));
        let b = saved
            .sessions
            .iter_mut()
            .find(|s| s.client_id == "oaiapp_b")
            .unwrap();
        match problem {
            "subject" => b.subject = "a".into(),
            "audience" => b.id_token = wrong,
            _ => b.id_token = None,
        }
        auth.store.write(&saved).await.unwrap();
        assert!(auth.candidate("oaiapp_b", &url).await.is_err());
        assert!(auth.store.saved().await.unwrap() == saved);
    }
    assert!(issuer.requests("/models").is_empty());
    auth.store.write(&initial).await.unwrap();
    assert!(
        auth.candidate("oaiapp_b", &format!("{}/denied", issuer.origin))
            .await
            .is_err()
    );
    assert!(auth.store.saved().await.unwrap() == initial);
    let selected = auth.candidate("oaiapp_b", &url).await.unwrap();
    let stale = auth.candidate("oaiapp_b", &url).await.unwrap();
    assert!(auth.activate(selected).await.unwrap());
    assert!(auth.activate(stale).await.is_err());
    let current = auth.store.saved().await.unwrap();
    assert_eq!(current.active_client_id.as_deref(), Some("oaiapp_b"));
    assert!(current.sessions == initial.sessions);
    assert_eq!(auth.methods().await.unwrap()[2..], list[2..]);
    assert_eq!(auth.store.read().await.unwrap().unwrap().subject, "b");
}

#[tokio::test]
async fn a_failed_renewal_fills_in_email_without_moving_the_registration() {
    let scratch = tempfile::tempdir().unwrap();
    let issuer = FakeIssuer::start();
    let auth = auth(&scratch, &issuer);
    let a = due_record(Some("fixture-a"));
    let b = Record {
        client_id: "oaiapp_two".into(),
        subject: "user-2".into(),
        refresh_token: Some("fixture-b".into()),
        ..a.clone()
    };
    for record in [&b, &a] {
        auth.registrations
            .save(Registration {
                client_id: record.client_id.clone(),
                subject: Some(record.subject.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
    }
    auth.store
        .write(&Saved {
            active_client_id: Some(a.client_id.clone()),
            sessions: vec![a.clone(), b.clone()],
        })
        .await
        .unwrap();
    let mut expected = auth.registrations.read().await.unwrap();
    expected.profiles[1].email = Some(b.email.clone());
    issuer.token(400, json!({"error":"invalid_grant"}));
    assert!(auth.renew(b).await.is_err());
    assert!(auth.store.saved().await.unwrap().active() == Some(&a));
    let after = auth.registrations.read().await.unwrap();
    assert_eq!(after.last_client_id, expected.last_client_id);
    assert_eq!(after.profiles, expected.profiles);
}
