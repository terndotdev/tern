//! OAuth sign-in for a server belonging to a live app-server thread.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tern_server_provider::{AdapterError, ProviderEvent, adapter_error};
use tokio::sync::watch;
use url::{Host, Url};

use super::required;
use crate::Session;
use crate::turns::{McpStartupFailure, Turn};

const FLOW_LIFETIME: Duration = Duration::from_secs(15 * 60);
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(10);

/// Startup failures waiting for a turn to show them, and the kind each server last showed,
/// so a server that keeps failing the same way is reported once per thread, not every turn.
/// Only the kind is kept: the provider's error text can carry credentials.
#[derive(Default)]
pub(super) struct Notices {
    pending: BTreeMap<String, McpStartupFailure>,
    shown: BTreeMap<String, McpStartupFailure>,
}

impl Notices {
    pub(super) fn update(&mut self, params: &Value) {
        let Some(server) = params["name"]
            .as_str()
            .filter(|name| !name.is_empty() && name.len() <= 128)
        else {
            return;
        };
        match params["status"].as_str() {
            Some("failed") => {
                let failure = McpStartupFailure::classify(params);
                if self.shown.get(server) != Some(&failure) {
                    self.pending.insert(server.to_owned(), failure);
                }
            }
            Some("ready") => {
                self.pending.remove(server);
                self.shown.remove(server);
            }
            _ => {}
        }
    }

    pub(super) fn emit(&mut self, turn: &mut Turn, now: jiff::Timestamp) -> Vec<ProviderEvent> {
        std::mem::take(&mut self.pending)
            .into_iter()
            .map(|(server, failure)| {
                let notice = turn.mcp_startup_notice(&server, failure, now);
                self.shown.insert(server, failure);
                notice
            })
            .collect()
    }
}

#[derive(Default)]
pub(super) struct SignIns {
    flows: Mutex<HashMap<String, Arc<Flow>>>,
}

struct Flow {
    owner: String,
    time: Instant,
    callback: OnceLock<Callback>,
    result: watch::Sender<Option<bool>>,
}

struct Callback {
    redirect: Url,
    state: String,
}

impl SignIns {
    pub(super) async fn run(
        &self,
        app: &Session,
        owner: &str,
        native: &str,
        input: &Value,
    ) -> Result<Value, AdapterError> {
        let server = required(input, "server")?;
        match input["operation"].as_str() {
            Some("start") => self.start(app, owner, native, server).await,
            Some("complete") => {
                self.complete(owner, server, required(input, "callbackUrl")?)
                    .await
            }
            _ => Err(error(server, "The MCP sign-in operation is invalid.")),
        }
    }

    async fn start(
        &self,
        app: &Session,
        owner: &str,
        native: &str,
        server: &str,
    ) -> Result<Value, AdapterError> {
        let client = app.client();
        let status = client
            .request(
                "mcpServerStatus/list",
                json!({"serverName": server, "threadId": native, "detail": "toolsAndAuthOnly"}),
            )
            .await;
        if status.is_ok_and(|reply| {
            reply["data"].as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|row| row["name"] == server && row["runtimeStatus"] == "connected")
            })
        }) {
            return Ok(json!({"authorizationUrl": null}));
        }

        let flow = Arc::new(Flow {
            owner: owner.to_owned(),
            time: Instant::now(),
            callback: OnceLock::new(),
            result: watch::channel(None).0,
        });
        {
            let mut flows = self.flows();
            flows.retain(|_, flow| flow.time.elapsed() < FLOW_LIFETIME);
            if flows
                .get(server)
                .is_some_and(|current| current.owner != owner)
            {
                return Err(error(
                    server,
                    "Another thread is signing in to this MCP server.",
                ));
            }
            if let Some(previous) = flows.insert(server.to_owned(), flow.clone()) {
                previous.result.send_replace(Some(false));
            }
        }
        let answer = client
            .request(
                "mcpServer/oauth/login",
                json!({"name": server, "threadId": native}),
            )
            .await
            .ok()
            .and_then(|reply| {
                let url = Url::parse(reply["authorizationUrl"].as_str()?).ok()?;
                allowed_http(&url).then_some(url)
            });
        let Some(url) = answer else {
            self.remove(server, &flow);
            return Err(error(
                server,
                format!("Codex could not start the sign-in to {server}."),
            ));
        };
        if !self
            .flows()
            .get(server)
            .is_some_and(|current| Arc::ptr_eq(current, &flow))
        {
            return Err(error(
                server,
                format!("Start the sign-in to {server} again."),
            ));
        }
        if let Some(callback) = Callback::from_authorization(&url) {
            let _ = flow.callback.set(callback);
        }
        Ok(json!({"authorizationUrl": url.as_str()}))
    }

    async fn complete(
        &self,
        owner: &str,
        server: &str,
        pasted: &str,
    ) -> Result<Value, AdapterError> {
        let flow = self
            .flows()
            .get(server)
            .filter(|flow| flow.owner == owner && flow.time.elapsed() < FLOW_LIFETIME)
            .cloned()
            .ok_or_else(|| error(server, format!("Start the sign-in to {server} again.")))?;
        let mut result = flow.result.subscribe();
        let mut wait = Duration::from_secs(30);
        let pending = result.borrow().is_none();
        if pending {
            let Some(url) = flow
                .callback
                .get()
                .and_then(|callback| callback.validate(pasted))
            else {
                return Err(error(
                    server,
                    "That address isn't from this sign-in. Paste the address your browser went to after you approved.",
                ));
            };
            let delivered = tokio::task::spawn_blocking(move || deliver(url))
                .await
                .unwrap_or(false);
            if !delivered {
                wait = Duration::from_secs(2);
            }
        }
        let outcome = tokio::time::timeout(wait, result.wait_for(Option::is_some)).await;
        self.remove(server, &flow);
        match outcome {
            Ok(Ok(status)) if *status == Some(true) => Ok(Value::Null),
            Ok(Ok(_)) => Err(error(
                server,
                format!("{server} didn't accept the sign-in. Start again."),
            )),
            _ => Err(error(
                server,
                format!("Codex didn't finish the sign-in to {server}. Start again."),
            )),
        }
    }

    pub(super) fn completed(&self, params: &Value) {
        if let (Some(name), Some(success)) = (params["name"].as_str(), params["success"].as_bool())
            && let Some(flow) = self.flows().get(name)
        {
            flow.result.send_if_modified(|result| {
                if result.is_some() {
                    return false;
                }
                *result = Some(success);
                true
            });
        }
    }

    pub(super) fn close(&self, owner: &str) {
        self.flows().retain(|_, flow| {
            if flow.owner != owner {
                return true;
            }
            flow.result.send_replace(Some(false));
            false
        });
    }

    fn remove(&self, server: &str, flow: &Arc<Flow>) {
        let mut flows = self.flows();
        if flows
            .get(server)
            .is_some_and(|current| Arc::ptr_eq(current, flow))
        {
            flows.remove(server);
        }
    }

    fn flows(&self) -> MutexGuard<'_, HashMap<String, Arc<Flow>>> {
        self.flows.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Callback {
    fn from_authorization(url: &Url) -> Option<Self> {
        let redirect = Url::parse(&one_query(url, "redirect_uri")?).ok()?;
        let state = one_query(url, "state")?;
        (local_callback(&redirect) && redirect.fragment().is_none())
            .then_some(Self { redirect, state })
    }

    fn validate(&self, pasted: &str) -> Option<Url> {
        if pasted.len() > 16_384 {
            return None;
        }
        let pasted = pasted.trim();
        let callback = match Url::parse(pasted) {
            Ok(url) if matches!(url.scheme(), "http" | "https") => url,
            _ => Url::parse(&format!("{}://{pasted}", self.redirect.scheme())).ok()?,
        };
        if !local_callback(&callback)
            || callback.origin() != self.redirect.origin()
            || callback.path() != self.redirect.path()
            || callback.fragment().is_some()
            || one_query(&callback, "state").as_deref() != Some(self.state.as_str())
            || !has_callback_result(&callback)
        {
            return None;
        }
        Some(callback)
    }
}

fn one_query(url: &Url, name: &str) -> Option<String> {
    let mut values = url.query_pairs().filter(|(key, _)| key == name);
    let (_, value) = values.next()?;
    (!value.is_empty() && values.next().is_none()).then(|| value.into_owned())
}

fn has_callback_result(url: &Url) -> bool {
    let count = |name| url.query_pairs().filter(|(key, _)| key == name).count();
    (one_query(url, "code").is_some() && count("error") == 0)
        || (one_query(url, "error").is_some() && count("code") == 0)
}

fn allowed_http(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
}

fn local_callback(url: &Url) -> bool {
    allowed_http(url)
        && match url.host() {
            Some(Host::Domain("localhost")) => true,
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        }
}

fn deliver(url: Url) -> bool {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(CALLBACK_TIMEOUT))
        .build()
        .into();
    agent.get(url.as_str()).call().is_ok()
}

fn error(server: &str, message: impl Into<String>) -> AdapterError {
    adapter_error::mcp_sign_in(server, message.into()).into_adapter_error()
}

#[cfg(test)]
mod tests;
