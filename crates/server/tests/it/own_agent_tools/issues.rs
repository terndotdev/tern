use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use futures_util::FutureExt;
use http_body_util::Limited;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::client::proxy::matcher::Matcher;
use hyper_util::rt::TokioIo;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use tern_server::own::source_control::github::{Client as GitHub, Credentials, Http};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use super::*;

#[path = "issue_links.rs"]
mod issue_links;
#[path = "issue_states.rs"]
mod issue_states;
#[path = "issue_writes.rs"]
mod issue_writes;

const LIST: &str = "list_issues";
const READ: &str = "read_issue";
const LINKS: &str = "list_thread_issues";
const UPDATED: &str = "2026-12-07T01:00:00Z";
const CREATED: &str = "2026-12-06T01:00:00Z";
const THREAD: &str = "issue-owner";
const PROJECT: &str = "issue-project";

type FixtureResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct FakeGitHub {
    host: String,
    requests: Arc<Mutex<Vec<Value>>>,
    rest: Arc<Mutex<RestFixture>>,
    worker: tokio::task::JoinHandle<FixtureResult<()>>,
    auth_log: std::path::PathBuf,
}

#[derive(Default)]
struct PauseLookup {
    requested: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}

#[derive(Default)]
struct RestFixture {
    requests: Vec<(Method, String, Value)>,
    issues: HashMap<u64, Value>,
    response: Option<WriteResponse>,
}

enum WriteResponse {
    Status(StatusCode, Value),
    Redirect(String),
}

impl FakeGitHub {
    async fn install(own: &Own, scratch: &Path) -> TestResult<Self> {
        Self::install_with_pause(own, scratch, None).await
    }

    async fn install_with_pause(
        own: &Own,
        scratch: &Path,
        pause: Option<Arc<PauseLookup>>,
    ) -> TestResult<Self> {
        // Use the existing loopback-only test CA and leaf, never native roots.
        const CA: &[u8] =
            include_bytes!("../../../../server-terminals/tests/fixtures/preview-test-ca.der");
        const CERT: &[u8] =
            include_bytes!("../../../../server-terminals/tests/fixtures/preview-test-cert.der");
        const KEY: &[u8] =
            include_bytes!("../../../../server-terminals/tests/fixtures/preview-test-key.der");
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from(CA))?;
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(CERT)],
            PrivatePkcs8KeyDer::from(KEY).into(),
        )?;
        let acceptor = TlsAcceptor::from(Arc::new(server));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let host = listener.local_addr()?.to_string();
        let bin = scratch.join("fake-bin");
        std::fs::create_dir(&bin)?;
        let gh = bin.join("gh");
        let auth_log = scratch.join("fake-gh.log");
        std::fs::write(
            &gh,
            r#"#!/bin/sh
set -eu
test "$#" = 4
printf '%s\n' "$4" >> "$AUTH_LOG"
test "$1 $2 $3 $4" = "auth token --hostname $FAKE_HOST"
printf '%s\n' issue-fixture-token
"#,
        )?;
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700))?;
        let credentials = Credentials::new(
            [
                (OsString::from("PATH"), bin.into_os_string()),
                (OsString::from("HOME"), scratch.as_os_str().to_owned()),
                (OsString::from("FAKE_HOST"), host.clone().into()),
                (OsString::from("AUTH_LOG"), auth_log.as_os_str().to_owned()),
            ],
            Some(scratch.to_owned()),
        );
        let matcher = Matcher::builder().build();
        own.source_control
            .enable_github(GitHub::new(Http::new(roots, matcher), credentials));

        let requests = Arc::new(Mutex::new(Vec::new()));
        let observed = requests.clone();
        let rest = Arc::new(Mutex::new(RestFixture::default()));
        let rest_observed = rest.clone();
        let web_host = host.clone();
        let worker = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await?;
                let serve = async {
                    let stream = acceptor.accept(stream).await?;
                    http1::Builder::new()
                        .keep_alive(false)
                        .serve_connection(
                            TokioIo::new(stream),
                            service_fn(|request| {
                                fixture_response(
                                    request,
                                    &web_host,
                                    &observed,
                                    &rest_observed,
                                    pause.as_deref(),
                                )
                            }),
                        )
                        .await?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
                };
                tokio::time::timeout(Duration::from_secs(5), serve)
                    .await
                    .map_err(|_| "fake GitHub connection timed out")??;
            }
        });
        Ok(Self {
            host,
            requests,
            rest,
            worker,
            auth_log,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("https://{}/{path}", self.host)
    }

    fn counts(&self) -> TestResult<(usize, usize)> {
        let creds = match std::fs::read_to_string(&self.auth_log) {
            Ok(creds) => creds,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.into()),
        };
        let requests = self
            .requests
            .lock()
            .map_err(|_| "fake GitHub request log lock is poisoned")?;
        Ok((creds.lines().count(), requests.len()))
    }
}

impl Drop for FakeGitHub {
    fn drop(&mut self) {
        if !std::thread::panicking()
            && let Some(result) = (&mut self.worker).now_or_never()
        {
            assert!(
                matches!(result, Ok(Ok(()))),
                "fake GitHub worker failed: {result:?}"
            );
        }
        self.worker.abort();
    }
}

async fn fixture_response(
    request: Request<hyper::body::Incoming>,
    host: &str,
    observed: &Mutex<Vec<Value>>,
    rest: &Mutex<RestFixture>,
    pause: Option<&PauseLookup>,
) -> FixtureResult<Response<Full<Bytes>>> {
    assert_eq!(
        request.headers()["authorization"],
        "Bearer issue-fixture-token"
    );
    let (parts, body) = request.into_parts();
    let body = Limited::new(body, 70 * 1024).collect().await?;
    let body = body.to_bytes();
    let payload: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body)?
    };
    if parts.uri.path() != "/api/graphql" {
        if parts.method == Method::GET
            && let Some(pause) = pause
        {
            pause.requested.notify_one();
            pause.resume.notified().await;
        }
        return rest
            .lock()
            .map_err(|_| "fake GitHub REST lock is poisoned")?
            .answer(parts.method, parts.uri.path(), payload, host);
    }
    assert_eq!(parts.method, Method::POST);
    observed
        .lock()
        .map_err(|_| "fake GitHub request log lock is poisoned")?
        .push(payload.clone());
    let variables = &payload["variables"];
    let issue = json!({
        "number": 7, "title": "Synthetic issue", "body": "Synthetic body",
        "url": format!("https://{host}/acme/demo/issues/7"),
        "state": "OPEN", "createdAt": CREATED, "updatedAt": UPDATED,
        "repository": {"nameWithOwner": "acme/demo"},
        "author": {"login": "author-fixture"},
        "assignees": {"nodes": [{"login": "assignee-fixture"}]},
        "labels": {"nodes": [{"name": "fixture-label"}]},
        "comments": {
            "totalCount": 51,
            "pageInfo": {"hasPreviousPage": true, "startCursor": "older"},
            "nodes": [{"id": "fixture-comment", "body": "Synthetic comment", "createdAt": UPDATED}],
        },
        "closedByPullRequestsReferences": {
            "nodes": [{
                "number": 8, "title": "Synthetic PR", "state": "OPEN",
                "repository": {"nameWithOwner": "acme/demo"},
                "url": format!("https://{host}/acme/demo/pull/8"),
            }],
        },
    });
    let query = payload["query"]
        .as_str()
        .ok_or("missing fake GitHub query")?;
    let data = if query.starts_with("query WorkspaceIssues") {
        // Simulate a result outside the search's repository, which must be discarded.
        let mut foreign = issue.clone();
        foreign["repository"]["nameWithOwner"] = json!("acme/unbound");
        json!({"search": {
            "nodes": [issue, foreign],
            "pageInfo": {"hasNextPage": true, "endCursor": "issue-page-2"},
        }})
    } else if query.starts_with("query IssueStates") {
        assert_eq!(variables, &json!({"owner": "acme", "name": "demo"}));
        json!({"repository": {"issue7": {"state": "OPEN", "stateReason": null}}})
    } else {
        let link = query.starts_with("query IssueLinkMetadata");
        if link {
            assert!(variables.get("comments").is_none());
            if let Some(pause) = pause {
                pause.requested.notify_one();
                pause.resume.notified().await;
            }
        } else {
            assert!(query.starts_with("query IssueDetail"), "{query}");
            assert_eq!(variables["comments"], 50);
        }
        assert_eq!(variables["owner"], "acme");
        assert_eq!(variables["name"], "demo");
        let mut returned = issue;
        if link && variables["number"] == 9 {
            returned["number"] = json!(9);
            returned["url"] = json!(format!("https://{host}/acme/unbound/issues/9"));
        }
        let duplicate = !link && variables["number"] == 11;
        if duplicate {
            returned["number"] = json!(11);
            returned["url"] = json!(format!("https://{host}/acme/demo/issues/11"));
            returned["state"] = json!("CLOSED");
            returned["stateReason"] = json!("DUPLICATE");
            returned["closedAt"] = json!(UPDATED);
        }
        json!({"repository": {
            "nameWithOwner": "acme/demo",
            "issue": (variables["number"] == 7 || (link && variables["number"] == 9) || duplicate).then_some(returned),
        }})
    };
    Ok(Response::new(Full::new(Bytes::from(
        json!({"data": data}).to_string(),
    ))))
}

impl RestFixture {
    fn answer(
        &mut self,
        method: Method,
        path: &str,
        body: Value,
        host: &str,
    ) -> FixtureResult<Response<Full<Bytes>>> {
        self.requests
            .push((method.clone(), path.to_owned(), body.clone()));
        let response = |status, body: Value| {
            let mut response = Response::new(Full::new(Bytes::from(body.to_string())));
            *response.status_mut() = status;
            Ok(response)
        };
        let repo = "/api/v3/repos/acme/demo";
        let suffix = path
            .strip_prefix(repo)
            .ok_or_else(|| format!("fake GitHub expected the bound repository, got {path}"))?;
        if method != Method::GET
            && let Some(next) = self.response.take()
        {
            return match next {
                WriteResponse::Status(status, body) => response(status, body),
                WriteResponse::Redirect(url) => Ok(Response::builder()
                    .status(StatusCode::TEMPORARY_REDIRECT)
                    .header("location", url)
                    .body(Full::new(Bytes::new()))?),
            };
        }
        if method == Method::GET && suffix.is_empty() {
            return response(
                StatusCode::OK,
                json!({"full_name": "acme/demo", "has_issues": true}),
            );
        }
        let issue_url = |number| format!("https://{host}/acme/demo/issues/{number}");
        let open = |number| json!({"number": number, "html_url": issue_url(number), "state": "open", "state_reason": null});
        if method == Method::POST && suffix == "/issues" {
            let number = 8 + self.issues.keys().filter(|&&number| number >= 8).count() as u64;
            let mut created = open(number);
            created["labels"] = json!(
                body["labels"]
                    .as_array()
                    .ok_or("fake issue create request has no labels array")?
                    .iter()
                    .map(|name| json!({"name": name}))
                    .collect::<Vec<_>>()
            );
            created["assignees"] = json!(
                body["assignees"]
                    .as_array()
                    .ok_or("fake issue create request has no assignees array")?
                    .iter()
                    .map(|login| json!({"login": login}))
                    .collect::<Vec<_>>()
            );
            self.issues.insert(number, created.clone());
            return response(StatusCode::CREATED, created);
        }
        let suffix = suffix
            .strip_prefix("/issues/")
            .ok_or_else(|| format!("fake GitHub expected an issue endpoint, got {path}"))?;
        let (key, comments) = suffix
            .strip_suffix("/comments")
            .map_or((suffix, false), |key| (key, true));
        let number = key.parse::<u64>()?;
        if method == Method::GET && number == 9 && !self.issues.contains_key(&number) {
            return response(
                StatusCode::OK,
                json!({"number": number, "html_url": format!("https://{host}/acme/demo/pull/{number}"), "pull_request": {}}),
            );
        }
        if method == Method::GET && number == 10 && !self.issues.contains_key(&number) {
            return response(
                StatusCode::OK,
                json!({"number": number, "html_url": format!("https://{host}/acme/unbound/issues/{number}")}),
            );
        }
        if number == 7 {
            self.issues.entry(number).or_insert_with(|| open(number));
        }
        let Some(issue) = self.issues.get_mut(&number) else {
            return response(StatusCode::NOT_FOUND, Value::Null);
        };
        match (method, comments) {
            (Method::GET, false) => response(StatusCode::OK, issue.clone()),
            (Method::PATCH, false) => {
                if body["state_reason"] == "duplicate" && body["duplicate_issue_id"].is_null() {
                    return response(StatusCode::UNPROCESSABLE_ENTITY, Value::Null);
                }
                issue["state"] = body["state"].clone();
                issue["state_reason"] = body["state_reason"].clone();
                response(StatusCode::OK, issue.clone())
            }
            (Method::POST, true) => response(
                StatusCode::CREATED,
                json!({
                    "id": 101,
                    "html_url": format!("{}#issuecomment-101", issue_url(number))
                }),
            ),
            _ => Err(format!("unexpected fake issue request for {path}").into()),
        }
    }
}

async fn setup(
    base: &Path,
    pause: Option<Arc<PauseLookup>>,
) -> TestResult<(Arc<Own>, String, Socket, FakeGitHub)> {
    // The project identity enricher also probes unknown hosts with gh. Keep
    // those background probes out of the issue tool's credential counts.
    let mut tools = scratch_tools(base);
    tools.git = base.join("unused-identity-git");
    let (own, address) = start_own_with(base, tools).await?;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await?;
    let forge = FakeGitHub::install_with_pause(&own, base, pause).await?;
    for (id, repo) in [(PROJECT, "demo"), ("same", "demo"), ("other", "other")] {
        project(&mut socket, base, id, id).await?;
        let root = base.join(id);
        repository(&root)?;
        git(
            &root,
            &[
                "remote",
                "add",
                "origin",
                &forge.url(&format!("acme/{repo}.git")),
            ],
        )?;
    }
    dispatch(&mut socket, thread(THREAD, PROJECT, "Issue owner")).await?;
    dispatch(&mut socket, thread("other-thread", PROJECT, "Other")).await?;
    Ok((own, address, socket, forge))
}

async fn live_agent(own: &Own, address: &str, socket: &mut Socket) -> TestResult<McpClient> {
    let changes = own.db.changes();
    dispatch(socket, replay::message(THREAD, 0)).await?;
    wait_for_shell(own, changes, THREAD, |shell| {
        shell["activityRunStatus"] == "running"
    })
    .await?;
    let (token, _) = own
        .turns
        .mcp
        .issue(THREAD, fake_provider::INSTANCE, false, false, false);
    let mut client = McpClient::new(port(address)?, &token);
    client.open().await?;
    Ok(client)
}

async fn agent(own: &Own, address: &str, id: &str) -> TestResult<McpClient> {
    let (token, _) = own
        .turns
        .mcp
        .issue(id, "fixture-provider", false, false, false);
    let mut client = McpClient::new(port(address)?, &token);
    client.open().await?;
    Ok(client)
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_reads_route_through_matching_projects_and_keep_the_mcp_contract() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    // Keep the project identity enricher's background probes out of the issue counts.
    let mut tools = scratch_tools(base.path());
    tools.git = base.path().join("unused-identity-git");
    let (own, address) = start_own_with(base.path(), tools).await?;
    let mut socket = open(&address).await?;
    for (id, title) in [
        ("caller-project", "Z Caller"),
        ("same-repo", "A Other"),
        ("different", "Different"),
    ] {
        project(&mut socket, base.path(), id, title).await?;
    }
    dispatch(
        &mut socket,
        thread("issue-reader", "caller-project", "Issue reader"),
    )
    .await?;
    let forge = FakeGitHub::install(&own, base.path()).await?;
    for (id, repo) in [
        ("caller-project", "demo"),
        ("same-repo", "demo"),
        ("different", "other"),
    ] {
        let root = base.path().join(id);
        repository(&root).unwrap();
        git(
            &root,
            &[
                "remote",
                "add",
                "origin",
                &forge.url(&format!("acme/{repo}.git")),
            ],
        )
        .unwrap();
    }
    let mut client = agent(&own, &address, "issue-reader").await?;
    let mut outside = read_only_client(&own, port(&address)?)?;
    outside.open().await?;
    let url = forge.url("acme/demo/issues/7#issuecomment-7");
    for input in [
        json!({"url": url, "projectId": "different"}),
        json!({"url": forge.url("acme/unbound/issues/7")}),
        json!({"url": "https://unconfigured.invalid/acme/demo/issues/7"}),
        json!({"url": forge.url("acme/demo/pull/7")}),
        json!({"projectId": "unknown", "key": "7"}),
        json!({"key": "2147483648"}),
        json!({"key": "0"}),
    ] {
        assert_eq!(
            refusal(&client.invoke(READ, input, &[]).await?)?["_tag"],
            "IssueOperationError"
        );
    }
    assert_eq!(
        refusal(&outside.invoke(LIST, json!({}), &[]).await?)?["_tag"],
        "IssueProjectRequiredError"
    );
    assert_eq!(
        refusal(&outside.invoke(READ, json!({"key": "7"}), &[]).await?)?["_tag"],
        "IssueProjectRequiredError"
    );
    assert_eq!(
        refusal(
            &client
                .invoke(LIST, json!({"projectId": "unknown"}), &[])
                .await?
        )?["_tag"],
        "IssueProjectNotFoundError"
    );
    assert_eq!(
        forge.counts()?,
        (0, 0),
        "denials send neither credential nor API requests"
    );

    let proxy = [("tern-tool-exposure", "deferred-proxy")];
    for name in [LIST, READ, LINKS] {
        let found = client
            .invoke("tool_search", json!({"query": name}), &proxy)
            .await?;
        assert_eq!(success(&found)["tools"][0]["name"], name);
        assert_eq!(success(&found)["tools"][0]["inputSchema"]["type"], "object");
    }
    let missing_write = client.invoke("create_issue", json!({}), &[]).await?;
    assert_eq!(missing_write["error"]["code"], -32602);

    let listed = client
        .invoke(
            "tool_call",
            json!({
                "name": LIST, "arguments": {"limit": 2, "query": "  demo  "},
            }),
            &proxy,
        )
        .await?;
    let page = success(&listed);
    assert_eq!(page["issues"].as_array().unwrap().len(), 1);
    assert_eq!(page["issues"][0]["projectId"], "caller-project");
    assert_eq!(page["issues"][0]["author"], "author-fixture");
    assert_eq!(page["issues"][0]["labels"], json!(["fixture-label"]));
    assert_eq!(page["issues"][0]["commentCount"], 51);
    assert_eq!(
        page["nextCursors"][format!("{} 0", forge.host)],
        "issue-page-2"
    );
    assert_eq!(page["errors"], json!([]));
    let next = outside
        .invoke(
            LIST,
            json!({
                "projectId": "same-repo", "state": "closed", "cursors": page["nextCursors"],
            }),
            &[("tern-mode-limit", "approval-required/plan")],
        )
        .await?;
    assert_eq!(success(&next)["issues"][0]["projectId"], "same-repo");

    let found = client.invoke(READ, json!({"url": url}), &[]).await?;
    let detail = success(&found);
    assert_eq!(detail["projectId"], "caller-project");
    assert_eq!(detail["key"], "7");
    assert_eq!(detail["url"], forge.url("acme/demo/issues/7"));
    assert_eq!(detail["body"], "Synthetic body");
    assert_eq!(detail["assignees"], json!(["assignee-fixture"]));
    assert_eq!(detail["comments"][0]["author"], Value::Null);
    assert_eq!(detail["comments"][0]["body"], "Synthetic comment");
    assert_eq!(detail["commentsTruncated"], true);
    assert_eq!(detail["linkedPullRequests"][0]["closesIssue"], true);
    assert_eq!(detail["writable"], false);
    assert_eq!(detail["capabilities"]["comment"], false);
    let by_key = client.invoke(READ, json!({"key": "  #7  "}), &[]).await?;
    assert_eq!(success(&by_key), detail);
    let explicit = outside
        .invoke(READ, json!({"url": url, "projectId": "same-repo"}), &[])
        .await?;
    assert_eq!(success(&explicit)["projectId"], "same-repo");
    let fallback = outside.invoke(READ, json!({"url": url}), &[]).await?;
    assert_eq!(success(&fallback)["projectId"], "same-repo");
    let missing = client.invoke(READ, json!({"key": "404"}), &[]).await?;
    assert_eq!(refusal(&missing)?["reason"], "not-found");

    let requests = forge.requests.lock().unwrap();
    assert_eq!(requests.len(), 7);
    assert_eq!(
        requests[0]["variables"]["q"],
        r#"is:issue is:open "demo" sort:updated-desc repo:acme/demo"#
    );
    assert_eq!(requests[0]["variables"]["first"], 2);
    assert_eq!(requests[1]["variables"]["after"], "issue-page-2");
    assert_eq!(
        requests[1]["variables"]["q"],
        "is:issue is:closed sort:updated-desc repo:acme/demo"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stored_issue_links_need_no_forge_and_cannot_be_read_with_a_foreign_thread_credential()
-> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p", "Issue project").await?;
    dispatch(&mut socket, thread("with-link", "p", "Copied thread")).await?;
    dispatch(&mut socket, thread("empty", "p", "Older thread")).await?;
    let forge = FakeGitHub::install(&own, base.path()).await?;
    let link = json!({
        "projectId": "copied-project", "tracker": "github", "host": forge.host,
        "scope": "acme/copied", "key": "11", "url": forge.url("acme/copied/issues/11"),
        "source": "manual", "displayKey": "#11", "title": "Saved issue title",
    });
    let mut stored = link.clone();
    stored["linkedAt"] = json!(CREATED);
    // Model a copied database whose thread predates native issue tools.
    own.db.write::<_, rusqlite::Error>(|tx| tx.execute(
        "UPDATE orchestration_v2_projection_threads
         SET payload_json = json_set(payload_json, '$.issues', json(?1)) WHERE thread_id = 'with-link'",
        [json!([stored]).to_string()],
    )).unwrap();

    let mut caller = agent(&own, &address, "with-link").await?;
    let mut foreign = agent(&own, &address, "empty").await?;
    let mut outside = read_only_client(&own, port(&address)?)?;
    outside.open().await?;
    let own_links = caller.invoke(LINKS, json!({}), &[]).await?;
    assert_eq!(success(&own_links), &json!({"issues": [link]}));
    let legacy = foreign.invoke(LINKS, json!({}), &[]).await?;
    assert_eq!(success(&legacy), &json!({"issues": []}));
    let denied = foreign
        .invoke(LINKS, json!({"threadId": "with-link"}), &[])
        .await?;
    assert_eq!(refusal(&denied)?["_tag"], "IssueThreadNotFoundError");
    let explicit = outside
        .invoke(LINKS, json!({"threadId": "with-link"}), &[])
        .await?;
    assert_eq!(success(&explicit), success(&own_links));
    assert_eq!(
        refusal(&outside.invoke(LINKS, json!({}), &[]).await?)?["_tag"],
        "IssueThreadRequiredError"
    );
    assert_eq!(forge.counts()?, (0, 0));
    Ok(())
}
