//! Native MCP Streamable HTTP and the bearer credentials of provider sessions.
#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod provider_tools;
mod transport;

pub use provider_tools::LoginVariables;

pub use transport::Transport;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};

use tern_server_wire::Body;
use tern_server_wire::encoding::base64url_encode;

/// `MCP_HTTP_PATH`.
pub const PATH: &str = "/mcp";
/// `DEFAULT_LIVENESS_WINDOW_MS`: `/mcp` is outside environment auth, so idle tokens stop.
const LIVENESS: Duration = Duration::from_secs(24 * 60 * 60);
/// What a thread's credential may do (`McpSessionRegistry.issue`, `agentAccessSettings`).
/// Tool capabilities shared by all thread credentials.
const THREAD_CAPABILITIES: &[&str] = &["orchestration", "worktree", "pull-requests", "issues"];
/// The thread a credential acts for (`McpThreadCaller`).
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadCaller {
    pub thread_id: String,
    /// The credential's id, a fresh uuid (`providerSessionId` in upstream's scope).
    pub credential_id: String,
    pub provider_instance_id: String,
    pub subagent: bool,
    /// Whether the provider can mark its background work as awaited.
    pub background_wait: bool,
    /// Whether the device tools are the thread's (`agentAccessSettings`).
    pub device: bool,
    /// Whether the Mac app tools are the thread's, tern's own
    /// (`tern_server_devices::mac_app::enabled`).
    pub mac_app: bool,
}

impl ThreadCaller {
    /// A provider may act during a run or while its native subagent is still running.
    pub fn owns_shell(&self, shell: &serde_json::Value) -> bool {
        shell["archivedAt"].is_null()
            && shell["providerInstanceId"] == self.provider_instance_id
            && (!shell["activeRunId"].is_null()
                || shell["pendingBackgroundTasks"]
                    .as_array()
                    .is_some_and(|tasks| {
                        tasks.iter().any(|task| {
                            task["kind"] == "subagent"
                                && task["providerInstanceId"] == self.provider_instance_id
                        })
                    }))
    }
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
    pub subagent: bool,
    pub background_wait: bool,
    pub device: bool,
    pub mac_app: bool,
}

/// The native MCP endpoint and credential given to a provider adapter.
#[derive(Clone, PartialEq, Eq)]
pub struct PreparedSession {
    pub thread_id: String,
    pub credential_id: String,
    pub endpoint: String,
    pub authorization_header: String,
    pub capabilities: Vec<String>,
}

pub struct Mcp {
    pub transport: Transport,
    records: Mutex<HashMap<String, Record>>,
    /// Each thread's prepared session, by thread id.
    prepared: Mutex<HashMap<String, PreparedSession>>,
    login_variables: OnceLock<LoginVariables>,
    /// Where own mode listens, which the endpoint agents get names.
    listening: OnceLock<SocketAddr>,
    pub environment_id: OnceLock<String>,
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
        Arc::new(Self {
            transport: Transport::default(),
            records: Mutex::default(),
            prepared: Mutex::default(),
            login_variables: OnceLock::new(),
            listening: OnceLock::new(),
            environment_id: OnceLock::new(),
        })
    }

    pub fn login_variables(&self, lookup: LoginVariables) {
        let _ = self.login_variables.set(lookup);
    }

    pub fn provider_tools(
        &self,
        settings: &Value,
        project: Option<&str>,
        overrides: Option<&Value>,
    ) -> Value {
        provider_tools::provider_tools(
            settings,
            project,
            overrides,
            self.login_variables.get().copied(),
        )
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
        mac_app: bool,
    ) -> (String, ThreadCaller) {
        self.issue_for(&Prepare {
            thread_id,
            provider_instance_id,
            subagent,
            device,
            mac_app,
            background_wait: false,
        })
    }

    fn issue_for(&self, prepare: &Prepare<'_>) -> (String, ThreadCaller) {
        let raw = tern_server_store::secrets::random(32)
            .map(|bytes| base64url_encode(&bytes))
            .unwrap_or_else(|_| uuid::Uuid::new_v4().simple().to_string());
        let caller = ThreadCaller {
            thread_id: prepare.thread_id.to_owned(),
            credential_id: uuid::Uuid::new_v4().to_string(),
            provider_instance_id: prepare.provider_instance_id.to_owned(),
            subagent: prepare.subagent,
            background_wait: prepare.background_wait,
            device: prepare.device,
            mac_app: prepare.mac_app,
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

    /// Check the credential of an in-flight write without retaining its raw bearer.
    pub fn is_live(&self, caller: &ThreadCaller) -> bool {
        let now = (now_ms(), Instant::now());
        self.records().values().any(|record| {
            record.caller.credential_id == caller.credential_id
                && !record.expired
                && idle(record.last_alive, now) <= LIVENESS
        })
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
        self.records().retain(|_, record| {
            if revoked(&record.caller) {
                self.transport.revoke(&record.caller.credential_id);
                false
            } else {
                true
            }
        });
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
                    && record.caller.background_wait == prepare.background_wait
                    && record.caller.device == prepare.device
                    && record.caller.mac_app == prepare.mac_app
            })
            .map(|record| record.caller.clone())
    }

    /// Issues a fresh credential when a provider session opens. Prepared session changes
    /// hold the prepared-map guard across credential changes as well.
    pub fn prepare(&self, prepare: &Prepare<'_>) -> Option<PreparedSession> {
        let endpoint = self.endpoint()?;
        let mut prepared = self.prepared();
        self.revoke_where(|caller| caller.thread_id == prepare.thread_id);
        let (raw, caller) = self.issue_for(prepare);
        let mut capabilities = thread_capabilities(prepare.device, prepare.mac_app);
        if prepare.background_wait {
            capabilities.push("background-wait");
        }
        let session = PreparedSession {
            thread_id: prepare.thread_id.to_owned(),
            credential_id: caller.credential_id,
            endpoint,
            authorization_header: format!("Bearer {raw}"),
            capabilities: capabilities.into_iter().map(str::to_owned).collect(),
        };
        prepared.insert(prepare.thread_id.to_owned(), session.clone());
        Some(session)
    }

    /// Whether the thread still holds a credential that fits `prepare`, which a turn then keeps.
    pub fn holds(&self, prepare: &Prepare<'_>, credential_id: &str) -> bool {
        self.live(prepare)
            .is_some_and(|caller| caller.credential_id == credential_id)
    }

    /// Revokes a credential and forgets its prepared session if it still owns the slot.
    pub fn release(&self, thread_id: &str, credential_id: &str) {
        let mut prepared = self.prepared();
        self.revoke_where(|caller| caller.credential_id == credential_id);
        if prepared
            .get(thread_id)
            .is_some_and(|session| session.credential_id == credential_id)
        {
            prepared.remove(thread_id);
        }
    }

    /// An archive or delete revokes every credential for the thread.
    pub fn revoke_thread(&self, thread_id: &str) {
        let mut prepared = self.prepared();
        self.revoke_where(|caller| caller.thread_id == thread_id);
        prepared.remove(thread_id);
    }
}

// ---- The route ----

pub fn json_response(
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
/// devices, and the Mac app tools only when they let agents use the Mac app tab.
fn thread_capabilities(device: bool, mac_app: bool) -> Vec<&'static str> {
    let mut capabilities = THREAD_CAPABILITIES.to_vec();
    if device {
        capabilities.push("device");
    }
    if mac_app {
        capabilities.push("mac-app");
    }
    capabilities
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare(thread: &str) -> Prepare<'_> {
        Prepare {
            thread_id: thread,
            provider_instance_id: "claudeAgent",
            subagent: false,
            background_wait: false,
            device: false,
            mac_app: false,
        }
    }

    #[test]
    fn a_token_resolves_until_revoked_and_an_idle_one_until_touched() {
        let mcp = Mcp::new();
        let (raw, caller) = mcp.issue("t", "claudeAgent", false, false, false);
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
        let (other, _) = mcp.issue("u", "codex", true, false, false);
        mcp.revoke_where(|known| known.thread_id == "u");
        assert!(mcp.resolve(&other).is_none());
        assert!(mcp.resolve(&raw).is_some());
        mcp.revoke_where(|known| known.thread_id == "t");
        assert!(mcp.resolve(&raw).is_none());
    }

    #[test]
    fn a_credential_fits_only_its_instance_and_lineage() {
        let mcp = Mcp::new();
        let (_, caller) = mcp.issue("t", "claudeAgent", false, false, false);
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
        // Turning the Mac app tools on or off gives the next session a new credential.
        let mac_app = Prepare {
            mac_app: true,
            ..prepare("t")
        };
        assert!(!mcp.holds(&mac_app, &caller.credential_id));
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
        assert_eq!(thread_capabilities(false, false), THREAD_CAPABILITIES);
        assert_eq!(thread_capabilities(true, false).last(), Some(&"device"));
        assert_eq!(thread_capabilities(false, true).last(), Some(&"mac-app"));
    }
}
