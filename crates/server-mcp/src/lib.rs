//! The MCP tool server agents call (`/mcp`), ported from `mcp/McpSessionRegistry.ts` and the
//! credential half of `mcp/McpHttpServer.ts` (`makeMcpAuthMiddleware`).
//!
//! - **Credentials.** A thread's provider session gets a bearer token when it opens
//!   (`prepareMcpSession`), which the bridge hands to the adapter with the user's own MCP
//!   servers (`mcpSessions.prepare`). Rust keeps only its hash with the scope it grants. A token
//!   idle for a day stops authenticating until a turn of its thread touches it again; a released
//!   session, an archive and a delete revoke it. Before the session opens, Rust lists the
//!   thread's tools once with the token, so the agent's first requests meet a warm server.
//! - **Outside clients.** An MCP client session (`mcp-client`, a bearer token) authenticates
//!   too, as upstream's `McpClientAuthenticator` does. MCP OAuth, which issues such sessions, is
//!   not ported (docs/server-orchestration.md, "Agent tools in own mode").
//! - **The tools.** Once a request is admitted, Rust passes it on to the MCP server the bridge
//!   runs on a loopback port (`bridge/src/mcp.ts`), with the scope and a secret in headers, and
//!   streams the answer back. The transport and the toolkits are upstream's code there; what
//!   they read and write comes back to Rust (`threads.shell`, `threads.dispatch`).
//!
//! The `/mcp` route that admits a request reads `Own`, so it stays in tern-server
//! (`own::mcp::route`) and calls the checks here.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{self, HeaderName, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde_json::{Value, json};

use tern_server_bridge::Bridge;
use tern_server_wire::Body;
use tern_server_wire::encoding::base64url_encode;

/// `MCP_HTTP_PATH`.
pub const PATH: &str = "/mcp";
/// What the bridge's MCP server reads the scope and Rust's secret from (`bridge/src/mcp.ts`).
const SCOPE_HEADER: &str = "x-tern-mcp-scope";
const SECRET_HEADER: &str = "x-tern-mcp-secret";
/// `DEFAULT_LIVENESS_WINDOW_MS`: `/mcp` is outside environment auth, so idle tokens stop.
const LIVENESS: Duration = Duration::from_secs(24 * 60 * 60);
/// What a thread's credential may do (`McpSessionRegistry.issue`, `agentAccessSettings`).
/// Previews and background waits are left out while own mode serves none of their tools, so
/// adapters do not tell agents about them; devices join when settings let agents use them.
const THREAD_CAPABILITIES: &[&str] = &["orchestration", "worktree", "pull-requests", "issues"];
/// The protocol version tern lists a thread's tools with before its session opens.
const WARM_PROTOCOL: &str = "2025-06-18";
/// How long that listing may take before the session opens without it.
const WARM_WAIT: Duration = Duration::from_secs(5);
/// What an outside client may do (`layerMcpClientAuthenticator`).
const CLIENT_CAPABILITIES: &[&str] = &["orchestration", "worktree", "pull-requests"];

/// The thread a credential acts for (`McpThreadCaller`).
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadCaller {
    pub thread_id: String,
    /// The credential's id, a fresh uuid (`providerSessionId` in upstream's scope).
    pub credential_id: String,
    pub provider_instance_id: String,
    pub subagent: bool,
    /// Whether the device tools are the thread's (`agentAccessSettings`).
    pub device: bool,
}

struct Record {
    caller: ThreadCaller,
    issued_at_ms: i64,
    last_alive: (i64, Instant),
    /// Set when a request found it idle; only `touch` clears it.
    expired: bool,
}

/// The thread facts a credential and the user's tools are read from.
pub struct Prepare<'a> {
    pub thread_id: &'a str,
    pub provider_instance_id: &'a str,
    pub project_id: Option<&'a str>,
    pub tool_overrides: Option<&'a Value>,
    pub subagent: bool,
    pub device: bool,
}

/// A thread's MCP session as the bridge's `mcpSessions.prepare` got it, which an adapter in Rust
/// reads (`McpProviderSessions.read`) to hand its agent T3's MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedSession {
    pub thread_id: String,
    pub credential_id: String,
    pub endpoint: String,
    pub authorization_header: String,
    pub capabilities: Vec<String>,
}

pub struct Mcp {
    records: Mutex<HashMap<String, Record>>,
    /// Each thread's prepared session, by thread id.
    prepared: Mutex<HashMap<String, PreparedSession>>,
    /// Proves to the bridge's MCP server that a request came through Rust.
    secret: String,
    bridge: OnceLock<Arc<Bridge>>,
    /// Where own mode listens, which the endpoint agents get names.
    listening: OnceLock<SocketAddr>,
    pub environment_id: OnceLock<String>,
    client: Client<HttpConnector, Body>,
}

fn sha256_hex(text: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, text.as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// The larger elapsed reading wins: stepping the wall clock back cannot extend a token, and
/// wall time that passes while the host sleeps still counts.
fn idle(since: (i64, Instant), now: (i64, Instant)) -> Duration {
    let wall = Duration::from_millis(u64::try_from(now.0 - since.0).unwrap_or(0));
    wall.max(now.1.saturating_duration_since(since.1))
}

impl Mcp {
    pub fn new() -> Arc<Self> {
        let secret = tern_server_store::secrets::random(32)
            .map(|bytes| base64url_encode(&bytes))
            .unwrap_or_else(|_| uuid::Uuid::new_v4().simple().to_string().repeat(2));
        Arc::new(Self {
            records: Mutex::default(),
            prepared: Mutex::default(),
            secret,
            bridge: OnceLock::new(),
            listening: OnceLock::new(),
            environment_id: OnceLock::new(),
            client: Client::builder(TokioExecutor::new()).build_http(),
        })
    }

    pub fn attach(&self, bridge: Arc<Bridge>) {
        let _ = self.bridge.set(bridge);
    }

    /// Records where own mode listens and its environment id, once it does.
    pub fn listening(&self, address: SocketAddr, environment_id: Option<&str>) {
        let _ = self.listening.set(address);
        if let Some(id) = environment_id {
            let _ = self.environment_id.set(id.to_owned());
        }
    }

    /// `http://host:port/mcp`, with `127.0.0.1` for an unspecified host.
    fn endpoint(&self) -> Option<String> {
        let address = self.listening.get()?;
        let host = match address.ip() {
            ip if ip.is_unspecified() => "127.0.0.1".to_owned(),
            std::net::IpAddr::V6(ip) => format!("[{ip}]"),
            ip => ip.to_string(),
        };
        Some(format!("http://{host}:{}{PATH}", address.port()))
    }

    fn records(&self) -> std::sync::MutexGuard<'_, HashMap<String, Record>> {
        self.records.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn prepared(&self) -> std::sync::MutexGuard<'_, HashMap<String, PreparedSession>> {
        self.prepared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The thread's prepared session (`McpProviderSessions.read`), `None` when it has none.
    pub fn session(&self, thread_id: &str) -> Option<PreparedSession> {
        self.prepared().get(thread_id).cloned()
    }

    /// `McpSessionRegistry.issue`: a new token for the thread; the raw token and its record.
    pub fn issue(
        &self,
        thread_id: &str,
        provider_instance_id: &str,
        subagent: bool,
        device: bool,
    ) -> (String, ThreadCaller) {
        let raw = tern_server_store::secrets::random(32)
            .map(|bytes| base64url_encode(&bytes))
            .unwrap_or_else(|_| uuid::Uuid::new_v4().simple().to_string());
        let caller = ThreadCaller {
            thread_id: thread_id.to_owned(),
            credential_id: uuid::Uuid::new_v4().to_string(),
            provider_instance_id: provider_instance_id.to_owned(),
            subagent,
            device,
        };
        let now = now_ms();
        self.records().insert(
            sha256_hex(&raw),
            Record {
                caller: caller.clone(),
                issued_at_ms: now,
                last_alive: (now, Instant::now()),
                expired: false,
            },
        );
        (raw, caller)
    }

    /// `McpSessionRegistry.resolve`: the token's caller and when it was issued, refreshing it;
    /// `None` for an unknown, revoked or idle one.
    pub fn resolve(&self, raw: &str) -> Option<(ThreadCaller, i64)> {
        if raw.is_empty() {
            return None;
        }
        let now = (now_ms(), Instant::now());
        let mut records = self.records();
        let record = records.get_mut(&sha256_hex(raw))?;
        if record.expired {
            return None;
        }
        if idle(record.last_alive, now) > LIVENESS {
            record.expired = true;
            return None;
        }
        record.last_alive = now;
        Some((record.caller.clone(), record.issued_at_ms))
    }

    /// `touchActiveMcpThread`: a turn of the thread starts, so its tokens hold again.
    pub fn touch(&self, thread_id: &str) {
        let now = (now_ms(), Instant::now());
        for record in self.records().values_mut() {
            if record.caller.thread_id == thread_id {
                record.last_alive = now;
                record.expired = false;
            }
        }
    }

    fn revoke_where(&self, revoked: impl Fn(&ThreadCaller) -> bool) {
        self.records().retain(|_, record| !revoked(&record.caller));
    }

    /// The live credential of a thread, which a session opened again keeps when it still fits.
    fn live(&self, prepare: &Prepare<'_>) -> Option<ThreadCaller> {
        self.records()
            .values()
            .find(|record| {
                record.caller.thread_id == prepare.thread_id
                    && !record.expired
                    && record.caller.provider_instance_id == prepare.provider_instance_id
                    && record.caller.subagent == prepare.subagent
                    && record.caller.device == prepare.device
            })
            .map(|record| record.caller.clone())
    }

    /// `prepareMcpSession`: a fresh credential for the thread, its earlier ones revoked, handed to
    /// the bridge with the user's tools. `None` when own mode does not listen yet or the bridge
    /// could not take it; the session then opens without T3's tools, as upstream's does when
    /// MCP is not configured.
    pub async fn prepare(&self, prepare: &Prepare<'_>) -> Option<String> {
        let endpoint = self.endpoint()?;
        let bridge = self.bridge.get()?.clone();
        self.revoke_where(|caller| caller.thread_id == prepare.thread_id);
        self.prepared().remove(prepare.thread_id);
        let (raw, caller) = self.issue(
            prepare.thread_id,
            prepare.provider_instance_id,
            prepare.subagent,
            prepare.device,
        );
        let session = PreparedSession {
            thread_id: prepare.thread_id.to_owned(),
            credential_id: caller.credential_id.clone(),
            endpoint: endpoint.clone(),
            authorization_header: format!("Bearer {raw}"),
            capabilities: thread_capabilities(&caller)
                .into_iter()
                .map(str::to_owned)
                .collect(),
        };
        let mut input = json!({
            "environmentId": self.environment_id.get().cloned().unwrap_or_default(),
            "threadId": prepare.thread_id,
            "projectId": prepare.project_id,
            "providerSessionId": caller.credential_id,
            "providerInstanceId": prepare.provider_instance_id,
            "endpoint": endpoint,
            "authorizationHeader": session.authorization_header,
            "capabilities": session.capabilities,
        });
        if let Some(overrides) = prepare.tool_overrides {
            input["toolOverrides"] = overrides.clone();
        }
        match bridge.request("mcpSessions.prepare", input).await {
            Ok(_) => {
                self.prepared()
                    .insert(prepare.thread_id.to_owned(), session);
                self.warm(&bridge, &raw).await;
                Some(caller.credential_id)
            }
            Err(error) => {
                tracing::warn!(thread = prepare.thread_id, %error, "the agent tools were not prepared");
                self.revoke_where(|known| known.credential_id == caller.credential_id);
                None
            }
        }
    }

    /// Lists the thread's tools once through the bridge's MCP server, with its new credential,
    /// before the session opens with it. The bridge's server is slow to answer a thread's first
    /// request: it starts on the first request it gets, its code runs cold, and it looks up
    /// whether a forge serves the thread's project. A Claude session that met it so sent its
    /// first prompt with none of the server's tools, while upstream's server, which runs from
    /// the moment it listens, answers in time. Answered here instead, the agent's own requests
    /// find all of that done.
    async fn warm(&self, bridge: &Bridge, raw: &str) {
        let port = match bridge
            .request("mcp.address", json!({ "secret": self.secret }))
            .await
        {
            Ok(answer) => answer["port"]
                .as_u64()
                .and_then(|port| u16::try_from(port).ok()),
            Err(error) => {
                tracing::warn!(%error, "the bridge's MCP server did not start");
                None
            }
        };
        let (Some(port), Some((caller, issued_at))) = (port, self.resolve(raw)) else {
            return;
        };
        let environment_id = self.environment_id.get().cloned().unwrap_or_default();
        let scope = thread_scope(&environment_id, &caller, issued_at);
        let messages = [
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": WARM_PROTOCOL,
                "capabilities": {},
                "clientInfo": { "name": "tern", "version": env!("CARGO_PKG_VERSION") },
            } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
        ];
        let mut session: Option<HeaderValue> = None;
        for message in messages {
            let Some(answered) = self
                .local(
                    port,
                    &scope,
                    hyper::Method::POST,
                    session.as_ref(),
                    Some(&message),
                )
                .await
            else {
                return;
            };
            session = session.or(answered);
        }
        if let Some(session) = session {
            self.local(port, &scope, hyper::Method::DELETE, Some(&session), None)
                .await;
        }
    }

    /// One request to the bridge's MCP server as `scope`, its answer read to the end; the
    /// session id it names, or `None` when it failed or took too long.
    async fn local(
        &self,
        port: u16,
        scope: &Value,
        method: hyper::Method,
        session: Option<&HeaderValue>,
        message: Option<&Value>,
    ) -> Option<Option<HeaderValue>> {
        let body = message.map(Value::to_string).unwrap_or_default();
        let mut request = Request::builder()
            .method(method)
            .uri(format!("http://127.0.0.1:{port}{PATH}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header(SCOPE_HEADER, base64url_encode(scope.to_string().as_bytes()))
            .header(SECRET_HEADER, &self.secret);
        if let Some(session) = session {
            request = request
                .header("mcp-session-id", session)
                .header("mcp-protocol-version", WARM_PROTOCOL);
        }
        let request = request
            .body(
                Full::new(Bytes::from(body))
                    .map_err(|never| match never {})
                    .boxed(),
            )
            .ok()?;
        let answered = tokio::time::timeout(WARM_WAIT, async {
            let response = self.client.request(request).await.ok()?;
            let session = response.headers().get("mcp-session-id").cloned();
            response.into_body().collect().await.ok()?;
            Some(session)
        })
        .await;
        match answered {
            Ok(Some(session)) => Some(session),
            _ => {
                tracing::debug!("the bridge's MCP server did not answer a thread's first listing");
                None
            }
        }
    }

    /// Whether the thread still holds a credential that fits `prepare`, which a turn then keeps.
    pub fn holds(&self, prepare: &Prepare<'_>, credential_id: &str) -> bool {
        self.live(prepare)
            .is_some_and(|caller| caller.credential_id == credential_id)
    }

    /// `clearMcpSession`: revokes one credential, and the bridge's session config while it is
    /// still that credential's.
    pub async fn release(&self, thread_id: &str, credential_id: &str) {
        self.revoke_where(|caller| caller.credential_id == credential_id);
        {
            let mut prepared = self.prepared();
            if prepared
                .get(thread_id)
                .is_some_and(|session| session.credential_id == credential_id)
            {
                prepared.remove(thread_id);
            }
        }
        if let Some(bridge) = self.bridge.get()
            && let Some(client) = bridge.running().await
        {
            let _ = client
                .request(
                    "mcpSessions.clear",
                    json!({ "threadId": thread_id, "providerSessionId": credential_id }),
                )
                .await;
        }
    }

    /// `revokeThread`, for an archive or a delete: every credential of the thread.
    pub async fn revoke_thread(&self, thread_id: &str) {
        self.revoke_where(|caller| caller.thread_id == thread_id);
        self.prepared().remove(thread_id);
        if let Some(bridge) = self.bridge.get()
            && let Some(client) = bridge.running().await
        {
            let _ = client
                .request("mcpSessions.clear", json!({ "threadId": thread_id }))
                .await;
        }
    }
}

// ---- The route ----

fn json_response(
    status: StatusCode,
    body: &Value,
    headers: &[(&'static str, String)],
) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::from(body.to_string()))
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    for (name, value) in headers {
        if let Ok(value) = HeaderValue::from_str(value) {
            response.headers_mut().insert(*name, value);
        }
    }
    response
}

pub fn empty(status: StatusCode) -> Response<Body> {
    let mut response = Response::new(
        http_body_util::Empty::new()
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = status;
    response
}

/// `unauthorized`: the challenge names no OAuth metadata, since own mode serves no MCP OAuth.
pub fn unauthorized(presented: bool) -> Response<Body> {
    let challenge = if presented {
        "Bearer error=\"invalid_token\"".to_owned()
    } else {
        "Bearer".to_owned()
    };
    json_response(
        StatusCode::UNAUTHORIZED,
        &json!({
            "error": "invalid_mcp_credential",
            // Upstream's names its app; tern's names tern.
            "message": "A valid tern MCP credential is required.",
        }),
        &[
            ("cache-control", "no-store".to_owned()),
            ("www-authenticate", challenge),
        ],
    )
}

/// `parseBearerToken`: the token after `Bearer `, trimmed.
pub fn bearer(request: &Request<Incoming>) -> String {
    let Some(authorization) = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    else {
        return String::new();
    };
    match authorization.split_once(' ') {
        Some((scheme, token)) if scheme.eq_ignore_ascii_case("bearer") => {
            tern_server_wire::schema::js_trim(token).to_owned()
        }
        _ => String::new(),
    }
}

/// The scope a credential carries to the bridge (`McpInvocationScope` without the per-request
/// flags, which the bridge adds).
pub fn thread_scope(environment_id: &str, caller: &ThreadCaller, issued_at_ms: i64) -> Value {
    json!({
        "environmentId": environment_id,
        "requestNamespace": caller.credential_id,
        "thread": {
            "threadId": caller.thread_id,
            "providerSessionId": caller.credential_id,
            "providerInstanceId": caller.provider_instance_id,
            "subagent": caller.subagent,
        },
        "capabilities": thread_capabilities(caller),
        "issuedAt": issued_at_ms,
    })
}

/// Whether agents of a thread in `project_id` get the device tools (`agentAccessSettings`):
/// devices on, and agent access on for the project, its override first. A project override
/// that names agent access makes it off for a thread with no project.
pub fn device_tools(settings: &Value, project_id: Option<&str>) -> bool {
    let flag = |value: &Value| value.as_bool().unwrap_or(false);
    if !flag(&settings["enableDeviceSupport"]) {
        return false;
    }
    let overrides = settings["projectSettingsOverrides"].as_object();
    let overridden = overrides.is_some_and(|overrides| {
        overrides
            .values()
            .any(|entry| entry.get("enableAgentDeviceAccess").is_some())
    });
    match project_id {
        Some(project_id) => {
            let own = overrides
                .and_then(|overrides| overrides.get(project_id))
                .and_then(|entry| entry.get("enableAgentDeviceAccess"));
            flag(own.unwrap_or(&settings["enableAgentDeviceAccess"]))
        }
        None => !overridden && flag(&settings["enableAgentDeviceAccess"]),
    }
}

/// What a thread's credential may do: the device tools only when its settings let agents use
/// devices.
fn thread_capabilities(caller: &ThreadCaller) -> Vec<&'static str> {
    let mut capabilities = THREAD_CAPABILITIES.to_vec();
    if caller.device {
        capabilities.push("device");
    }
    capabilities
}

pub fn client_scope(environment_id: &str, client: &tern_server_auth::access::McpClient) -> Value {
    json!({
        "environmentId": environment_id,
        "requestNamespace": format!("client:{}", client.session_id),
        "client": {
            "sessionId": client.session_id,
            "label": client.label,
            "access": client.access,
        },
        "capabilities": CLIENT_CAPABILITIES,
        "issuedAt": now_ms(),
    })
}

pub async fn forward(mcp: &Mcp, request: Request<Incoming>, scope: &Value) -> Response<Body> {
    let unavailable = || {
        json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({ "error": "mcp_unavailable", "message": "The agent tools are not running." }),
            &[("cache-control", "no-store".to_owned())],
        )
    };
    let Some(bridge) = mcp.bridge.get() else {
        return unavailable();
    };
    let port = match bridge
        .request("mcp.address", json!({ "secret": mcp.secret }))
        .await
    {
        Ok(answer) if answer["port"].is_u64() => answer["port"].as_u64().unwrap_or_default(),
        Ok(answer) => {
            tracing::warn!(%answer, "the bridge's MCP server has no port");
            return unavailable();
        }
        Err(error) => {
            tracing::warn!(%error, "the bridge's MCP server did not start");
            return unavailable();
        }
    };
    let path_and_query = request
        .uri()
        .path_and_query()
        .map_or(PATH, |path| path.as_str())
        .to_owned();
    let (mut parts, body) = request.into_parts();
    let Ok(uri) = format!("http://127.0.0.1:{port}{path_and_query}").parse() else {
        return unavailable();
    };
    parts.uri = uri;
    parts.headers.remove(header::AUTHORIZATION);
    parts.headers.remove(header::CONNECTION);
    let encoded = base64url_encode(scope.to_string().as_bytes());
    for (name, value) in [(SCOPE_HEADER, encoded), (SECRET_HEADER, mcp.secret.clone())] {
        if let Ok(value) = HeaderValue::from_str(&value) {
            parts.headers.insert(HeaderName::from_static(name), value);
        }
    }
    let request = Request::from_parts(parts, body.boxed());
    match mcp.client.request(request).await {
        Ok(response) => {
            let (parts, body) = response.into_parts();
            Response::from_parts(parts, body.boxed())
        }
        Err(error) => {
            tracing::warn!(%error, "the bridge's MCP server did not answer");
            unavailable()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare(thread: &str) -> Prepare<'_> {
        Prepare {
            thread_id: thread,
            provider_instance_id: "claudeAgent",
            project_id: None,
            tool_overrides: None,
            subagent: false,
            device: false,
        }
    }

    #[test]
    fn a_token_resolves_until_revoked_and_an_idle_one_until_touched() {
        let mcp = Mcp::new();
        let (raw, caller) = mcp.issue("t", "claudeAgent", false, false);
        assert_eq!(
            mcp.resolve(&raw).map(|(caller, _)| caller.clone()),
            Some(caller.clone())
        );
        assert!(mcp.resolve("").is_none());
        assert!(mcp.resolve("not-a-token").is_none());
        assert!(mcp.holds(&prepare("t"), &caller.credential_id));

        // A token idle past the window stops, and stays stopped until its thread's turn touches it.
        mcp.records()
            .values_mut()
            .for_each(|record| record.last_alive.0 -= 25 * 60 * 60 * 1000);
        assert!(mcp.resolve(&raw).is_none());
        assert!(mcp.resolve(&raw).is_none());
        mcp.touch("t");
        assert!(mcp.resolve(&raw).is_some());

        // Revoking another thread keeps it; revoking its thread ends it.
        let (other, _) = mcp.issue("u", "codex", true, false);
        mcp.revoke_where(|known| known.thread_id == "u");
        assert!(mcp.resolve(&other).is_none());
        assert!(mcp.resolve(&raw).is_some());
        mcp.revoke_where(|known| known.thread_id == "t");
        assert!(mcp.resolve(&raw).is_none());
    }

    #[test]
    fn a_credential_fits_only_its_instance_and_lineage() {
        let mcp = Mcp::new();
        let (_, caller) = mcp.issue("t", "claudeAgent", false, false);
        assert!(mcp.holds(&prepare("t"), &caller.credential_id));
        let other_instance = Prepare {
            provider_instance_id: "codex",
            ..prepare("t")
        };
        assert!(!mcp.holds(&other_instance, &caller.credential_id));
        let subagent = Prepare {
            subagent: true,
            ..prepare("t")
        };
        assert!(!mcp.holds(&subagent, &caller.credential_id));
        let device = Prepare {
            device: true,
            ..prepare("t")
        };
        assert!(!mcp.holds(&device, &caller.credential_id));
    }

    #[test]
    fn agents_get_devices_when_devices_and_their_project_allow_it() {
        let settings = |device: bool, agents: bool, overrides: Value| {
            json!({
                "enableDeviceSupport": device,
                "enableAgentDeviceAccess": agents,
                "projectSettingsOverrides": overrides,
            })
        };
        assert!(device_tools(&settings(true, true, json!({})), Some("p")));
        assert!(!device_tools(&settings(false, true, json!({})), Some("p")));
        let off_for_p = json!({ "p": { "enableAgentDeviceAccess": false } });
        assert!(!device_tools(
            &settings(true, true, off_for_p.clone()),
            Some("p")
        ));
        assert!(device_tools(
            &settings(true, true, off_for_p.clone()),
            Some("q")
        ));
        assert!(!device_tools(&settings(true, true, off_for_p), None));
        let on_for_p = json!({ "p": { "enableAgentDeviceAccess": true } });
        assert!(device_tools(&settings(true, false, on_for_p), Some("p")));
    }

    #[test]
    fn the_endpoint_names_where_own_mode_listens() {
        let mcp = Mcp::new();
        assert_eq!(mcp.endpoint(), None);
        mcp.listening("0.0.0.0:4100".parse().unwrap(), Some("env"));
        assert_eq!(mcp.endpoint().as_deref(), Some("http://127.0.0.1:4100/mcp"));
        let scope = thread_scope("env", &mcp.issue("t", "codex", false, false).1, 5);
        assert_eq!(scope["thread"]["threadId"], "t");
        assert_eq!(scope["capabilities"], json!(THREAD_CAPABILITIES));
        let scope = thread_scope("env", &mcp.issue("t", "codex", false, true).1, 5);
        assert_eq!(
            scope["capabilities"].as_array().unwrap().last(),
            Some(&json!("device"))
        );
    }
}
