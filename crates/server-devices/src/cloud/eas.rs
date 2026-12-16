//! Expo Simulators. Every create is recorded before sending the billed request.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::RwLock,
    time::{Duration, Instant},
};

use bytes::Bytes;
use futures_util::{StreamExt, stream};
use hyper::{HeaderMap, Method, Uri, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::{Position, Url};

use super::credential::Reference;
use super::{
    Http, bearer, host_action, host_detail, opaque_id, origin, platform_name, private_write,
    summary, valid_host_id,
};
use crate::agent::{Binding, Endpoint, release};
use crate::host::{
    Detail, DeviceHost, HostKind, HostResult, HostTask, Inventory, operation, unavailable,
};
use crate::hub::{HubQuery, HubReady, HubRoute};
use crate::process::Processes;
use crate::{Device, DevicePlatform, HostSummary, Session};

const CREATE: &str = "mutation TernCreateEasSimulatorSession($input: CreateDeviceRunSessionInput!) { deviceRunSession { createDeviceRunSession(deviceRunSessionInput: $input) { id } } }";
const SESSION: &str = "query TernEasSimulatorSession($id: ID!) { deviceRunSessions { byId(deviceRunSessionId: $id) { id status remoteConfig { __typename ... on AgentDeviceRunSessionRemoteConfig { agentDeviceRemoteSessionUrl agentDeviceRemoteSessionToken webPreviewToken previewApiUrl } } } } }";
const ACTIVE: &str = "query TernActiveEasSimulatorSessions($appId: String!, $filter: DeviceRunSessionFilterInput) { app { byId(appId: $appId) { deviceRunSessionsPaginated(first: 50, filter: $filter) { edges { node { id name } } } } } }";
const STOP: &str = "mutation TernStopEasSimulatorSession($id: ID!) { deviceRunSession { ensureDeviceRunSessionStopped(deviceRunSessionId: $id) { id status } } }";

#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Config {
    pub id: String,
    label: String,
    app_id: Option<String>,
    access_token: Value,
    #[serde(skip)]
    reference: Reference,
    max_session_minutes: u32,
    idle_minutes: u32,
    max_concurrent_sessions: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            app_id: None,
            access_token: Value::Null,
            reference: Reference::None,
            max_session_minutes: 30,
            idle_minutes: 10,
            max_concurrent_sessions: 2,
        }
    }
}

impl Config {
    pub fn with_secret_providers(mut self, providers: &Value) -> Self {
        self.reference = Reference::from_settings(&self.access_token, providers);
        self
    }

    pub fn validate(mut self) -> Option<Self> {
        self.label = self.label.trim().to_owned();
        self.id = self.id.trim().to_owned();
        (valid_host_id(&self.id)
            && !self.label.is_empty()
            && (1..=115).contains(&self.max_session_minutes)
            && (1..=60).contains(&self.idle_minutes)
            && self.idle_minutes < self.max_session_minutes
            && (1..=20).contains(&self.max_concurrent_sessions))
        .then_some(self)
    }
}

/// Keep upstream's record format so either backend can clean up after a restart.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    name: String,
    app_id: String,
    recorded_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
}

#[derive(Clone)]
struct Running {
    name: String,
    platform: DevicePlatform,
    remote_id: String,
    preview: Url,
    preview_token: String,
    agent: Endpoint,
}

pub(crate) struct EasHost {
    config: Config,
    ledger: PathBuf,
    http: Http,
    processes: Processes,
    shutdown: tokio::sync::watch::Receiver<bool>,
    api: Uri,
    running: RwLock<BTreeMap<String, Running>>,
    checked: std::sync::Mutex<Option<Instant>>,
    last_credential: std::sync::Mutex<Option<HeaderMap>>,
    confirmed_absent: std::sync::Mutex<BTreeSet<String>>,
}

impl EasHost {
    pub fn new(
        config: Config,
        state_dir: &Path,
        processes: Processes,
        shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Self {
        Self {
            ledger: state_dir
                .join("device/eas")
                .join(format!("{}.json", config.id)),
            config,
            http: Http::default(),
            processes,
            shutdown,
            api: Uri::from_static("https://api.expo.dev/graphql"),
            running: RwLock::default(),
            checked: std::sync::Mutex::default(),
            last_credential: std::sync::Mutex::default(),
            confirmed_absent: std::sync::Mutex::default(),
        }
    }

    fn failure(&self, reason: &str) -> Value {
        unavailable(&self.summary(), reason)
    }

    fn state_error(&self) -> Value {
        unavailable(
            &summary(HostKind::Eas, &self.config.id, &self.config.label, true),
            "Expo session state was interrupted. Restart tern before retrying.",
        )
    }

    fn check_state(&self) -> HostResult<()> {
        if self.running.is_poisoned()
            || self.last_credential.is_poisoned()
            || self.checked.is_poisoned()
            || self.confirmed_absent.is_poisoned()
        {
            return Err(self.state_error());
        }
        Ok(())
    }

    fn read_credential(&self) -> Option<HeaderMap> {
        if self.config.reference != Reference::None {
            return None;
        }
        let token = self.config.access_token.as_str().unwrap_or_default().trim();
        if !token.is_empty() {
            bearer(token)
        } else if let Ok(token) = std::env::var("EXPO_TOKEN")
            && !token.trim().is_empty()
        {
            bearer(token.trim())
        } else {
            let home = std::env::home_dir()?;
            let state = read_json(&home.join(".expo/state.json"), 1024 * 1024).ok()?;
            let mut secret =
                header::HeaderValue::from_str(nonempty(state["auth"]["sessionSecret"].as_str()?)?)
                    .ok()?;
            secret.set_sensitive(true);
            let mut headers = HeaderMap::new();
            headers.insert(header::HeaderName::from_static("expo-session"), secret);
            Some(headers)
        }
    }

    fn credential(&self) -> HostResult<Option<HeaderMap>> {
        let credential = self.read_credential();
        if let Some(credential) = &credential {
            *self
                .last_credential
                .lock()
                .map_err(|_| self.state_error())? = Some(credential.clone());
        }
        Ok(credential)
    }

    async fn start_credential(&self) -> HostResult<HeaderMap> {
        if self.config.reference == Reference::None {
            return self
                .credential()?
                .ok_or_else(|| self.failure("Sign in to Expo or configure an Expo access token."));
        }
        let token = self
            .config
            .reference
            .read(&self.config.access_token, &self.processes)
            .await
            .map_err(|reason| self.failure(reason))?;
        let credential =
            bearer(&token).ok_or_else(|| self.failure("The Expo access token is invalid."))?;
        *self
            .last_credential
            .lock()
            .map_err(|_| self.state_error())? = Some(credential.clone());
        Ok(credential)
    }

    fn cleanup_credential(&self) -> HostResult<Option<HeaderMap>> {
        if let Some(headers) = self.credential()? {
            return Ok(Some(headers));
        }
        Ok(self
            .last_credential
            .lock()
            .map_err(|_| self.state_error())?
            .clone())
    }

    async fn graphql(
        &self,
        headers: &HeaderMap,
        query: &str,
        variables: Value,
    ) -> Result<Value, ()> {
        let body = json!({ "query": query, "variables": variables });
        let result = self
            .http
            .json(Method::POST, self.api.clone(), headers.clone(), Some(&body))
            .await?;
        if result["errors"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            return Err(());
        }
        result
            .get("data")
            .cloned()
            .filter(Value::is_object)
            .ok_or(())
    }

    fn records(&self) -> HostResult<Vec<Record>> {
        match read_json(&self.ledger, 4 * 1024 * 1024) {
            Ok(value) => serde_json::from_value(value)
                .map_err(|_| self.failure("Invalid Expo session record.")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(_) => Err(self.failure("Could not read the Expo session record.")),
        }
    }

    fn save(&self, records: &[Record]) -> HostResult<()> {
        if records.is_empty() {
            match std::fs::remove_file(&self.ledger) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(_) => return Err(self.failure("Could not clear the Expo session record.")),
            }
        }
        let bytes = serde_json::to_vec(records)
            .map_err(|_| self.failure("Could not encode the Expo session record."))?;
        private_write(&self.ledger, &bytes)
            .map_err(|_| self.failure("Could not save the Expo session record."))
    }

    async fn session(&self, headers: &HeaderMap, id: &str) -> Result<Value, ()> {
        let data = self.graphql(headers, SESSION, json!({"id": id})).await?;
        let session = &data["deviceRunSessions"]["byId"];
        (session["id"] == id).then(|| session.clone()).ok_or(())
    }

    async fn stop_remote(&self, headers: &HeaderMap, id: &str) -> bool {
        let stopped = self
            .graphql(headers, STOP, json!({"id": id}))
            .await
            .is_ok_and(|data| {
                let session = &data["deviceRunSession"]["ensureDeviceRunSessionStopped"];
                session["id"] == id && terminal(session)
            });
        stopped
            || self
                .session(headers, id)
                .await
                .is_ok_and(|state| terminal(&state))
    }

    // Unanswered creates are reconciled only against exact names from our own ledger.
    async fn sweep(&self, headers: &HeaderMap, all: bool) -> HostResult<()> {
        let mut records = self.records()?;
        let running = self.running.read().map_err(|_| self.state_error())?.clone();
        let apps = records
            .iter()
            .filter(|record| record.session_id.is_none())
            .map(|record| record.app_id.clone())
            .collect::<BTreeSet<_>>();
        let listings: BTreeMap<_, _> = stream::iter(apps)
            .map(|app| async move {
                let result = self.graphql(headers, ACTIVE, json!({
                    "appId": app, "filter": {"statuses": ["NEW", "QUEUED", "STARTING", "IN_PROGRESS"]}
                })).await.ok().and_then(|data| {
                    data["app"]["byId"]["deviceRunSessionsPaginated"]["edges"].as_array().cloned()
                });
                (app, result)
            }).buffer_unordered(4).collect().await;
        let now = now_ms();
        *self
            .confirmed_absent
            .lock()
            .map_err(|_| self.state_error())? = records
            .iter()
            .filter(|record| {
                record.session_id.is_none() && now.saturating_sub(record.recorded_at) >= 5 * 60_000
            })
            .filter(|record| {
                listings.get(&record.app_id).is_some_and(|list| {
                    list.as_ref().is_some_and(|edges| {
                        edges.len() < 50
                            && edges.iter().all(|edge| {
                                edge["node"]["name"].is_string()
                                    && edge["node"]["name"] != record.name
                            })
                    })
                })
            })
            .map(|record| record.name.clone())
            .collect();
        let remove: BTreeSet<_> = stream::iter(records.clone())
            .map(|record| {
                let running = &running;
                let listings = &listings;
                async move {
                    let deadline = i64::from(self.config.max_session_minutes) * 60_000;
                    let age = now.saturating_sub(record.recorded_at);
                    if let Some(id) = &record.session_id {
                        if !all && age < deadline && running.contains_key(id) {
                            return self
                                .session(headers, id)
                                .await
                                .ok()
                                .filter(terminal)
                                .map(|_| record.name.clone());
                        }
                        return self
                            .stop_remote(headers, id)
                            .await
                            .then(|| record.name.clone());
                    }
                    if let Some(Some(list)) = listings.get(&record.app_id) {
                        let ids: Vec<_> = list
                            .iter()
                            .filter(|edge| edge["node"]["name"] == record.name)
                            .filter_map(|edge| edge["node"]["id"].as_str())
                            .collect();
                        if !ids.is_empty() {
                            for id in ids {
                                if !self.stop_remote(headers, id).await {
                                    return None;
                                }
                            }
                            return Some(record.name.clone());
                        }
                    }
                    (age >= 24 * 60 * 60_000).then(|| record.name.clone())
                }
            })
            .buffer_unordered(4)
            .filter_map(std::future::ready)
            .collect()
            .await;
        if !remove.is_empty() {
            self.running
                .write()
                .map_err(|_| self.state_error())?
                .retain(|_, session| !remove.contains(&session.name));
            records.retain(|record| !remove.contains(&record.name));
            self.save(&records)?;
        }
        Ok(())
    }

    fn catalog(platform: DevicePlatform, id: Option<String>) -> Device {
        let booted = id.is_some();
        Device {
            id: id.unwrap_or_else(|| format!("eas-{}", platform_name(platform))),
            platform,
            name: match platform {
                DevicePlatform::Ios => "iPhone (Expo Simulator)",
                DevicePlatform::Android => "Android (Expo Simulator)",
            }
            .into(),
            version: "Cloud".into(),
            booted,
            physical: false,
        }
    }

    async fn open(&self, device: &Device, workspace_root: Option<&str>) -> HostResult<String> {
        self.check_state()?;
        let headers = self.start_credential().await?;
        let configured = self
            .config
            .app_id
            .as_deref()
            .and_then(nonempty)
            .map(str::to_owned);
        let app = match (configured, workspace_root) {
            (Some(app), _) => Some(app),
            (None, Some(root)) => project_id(&self.processes, Path::new(root)).await,
            (None, None) => None,
        }
        .ok_or_else(|| self.failure("Choose an Expo project for this host in Settings."))?;
        let mut records = self.records()?;
        let pending = {
            let absent = self
                .confirmed_absent
                .lock()
                .map_err(|_| self.state_error())?;
            records
                .iter()
                .filter(|record| !absent.contains(&record.name))
                .count()
        };
        if pending >= self.config.max_concurrent_sessions {
            return Err(self.failure(
                "The Expo session limit is reached. Close a session or wait for cleanup.",
            ));
        }
        let name = format!(
            "tern · {}",
            opaque_id().map_err(|_| self.failure("Could not generate an Expo session name."))?
        );
        records.push(Record {
            name: name.clone(),
            app_id: app.clone(),
            recorded_at: now_ms(),
            session_id: None,
        });
        self.save(&records)?;
        let data = self.graphql(&headers, CREATE, json!({"input": {
            "type": "AGENT_DEVICE", "appId": app, "platform": platform_name(device.platform).to_uppercase(),
            "name": name, "maxRunTimeMinutes": self.config.max_session_minutes,
            "maxIdleTimeMinutes": self.config.idle_minutes, "corsOrigins": ["http://localhost"],
        }})).await.ok();
        let id = data
            .as_ref()
            .and_then(|data| data["deviceRunSession"]["createDeviceRunSession"]["id"].as_str())
            .and_then(nonempty)
            .ok_or_else(|| {
                self.failure("Expo could not confirm the session. Its record is kept for cleanup.")
            })?
            .to_owned();
        records
            .last_mut()
            .ok_or_else(|| {
                self.failure("The Expo reservation is missing. Check the session before retrying.")
            })?
            .session_id = Some(id.clone());
        let result = match self.save(&records) {
            Ok(()) => tokio::select! {
                biased;
                () = super::cancelled(&self.shutdown) => Err(self.failure("The device service is stopping.")),
                result = self.await_running(&headers, &id, name.clone(), device.platform) => result,
            },
            Err(error) => Err(error),
        };
        match result {
            Ok(session) => {
                self.running
                    .write()
                    .map_err(|_| self.state_error())?
                    .insert(id.clone(), session);
                *self.checked.lock().map_err(|_| self.state_error())? = Some(Instant::now());
                Ok(id)
            }
            Err(error) => {
                if self.stop_remote(&headers, &id).await {
                    records.retain(|record| record.name != name);
                    let _ = self.save(&records);
                }
                Err(error)
            }
        }
    }

    async fn await_running(
        &self,
        headers: &HeaderMap,
        id: &str,
        name: String,
        platform: DevicePlatform,
    ) -> HostResult<Running> {
        tokio::time::timeout(Duration::from_secs(15 * 60), async {
            let mut failures = 0;
            loop {
                match self.session(headers, id).await {
                    Ok(state) if terminal(&state) => {
                        return Err(self.failure("The Expo session ended during startup."));
                    }
                    Ok(state)
                        if state["status"] == "IN_PROGRESS"
                            && state["remoteConfig"].is_object() =>
                    {
                        let remote = &state["remoteConfig"];
                        let endpoints = || {
                            let https = !cfg!(test) || self.api.scheme_str() == Some("https");
                            let preview = origin(remote["previewApiUrl"].as_str()?, https)?;
                            let preview_token = nonempty(remote["webPreviewToken"].as_str()?)?;
                            let agent = Endpoint::new(
                                remote["agentDeviceRemoteSessionUrl"].as_str()?,
                                nonempty(remote["agentDeviceRemoteSessionToken"].as_str()?)?,
                                https,
                            )?;
                            Some((preview, preview_token, agent))
                        };
                        let (preview, preview_token, agent) = endpoints().ok_or_else(|| {
                            self.failure("Expo supplied an invalid session endpoint.")
                        })?;
                        let (_, prefix, _) = preview_paths(platform);
                        let uri: Uri = format!("{}{prefix}/api", &preview[..Position::BeforePath])
                            .parse()
                            .map_err(|_| self.failure("Expo supplied an invalid preview URL."))?;
                        let mut remote_id = None;
                        for retry in 0..4 {
                            if retry != 0 {
                                tokio::time::sleep(Duration::from_secs(2)).await;
                            }
                            let Some(auth) = bearer(preview_token) else {
                                break;
                            };
                            if let Ok(api) =
                                self.http.json(Method::GET, uri.clone(), auth, None).await
                                && let Some(id) = api[if platform == DevicePlatform::Ios {
                                    "device"
                                } else {
                                    "serial"
                                }]
                                .as_str()
                                .and_then(nonempty)
                            {
                                remote_id = Some(id.to_owned());
                                break;
                            }
                        }
                        let remote_id = remote_id.ok_or_else(|| {
                            self.failure("The Expo preview did not report a device.")
                        })?;
                        return Ok(Running {
                            name,
                            platform,
                            remote_id,
                            preview,
                            preview_token: preview_token.into(),
                            agent,
                        });
                    }
                    Ok(_) => failures = 0,
                    Err(()) => {
                        failures += 1;
                        if failures >= 4 {
                            return Err(self.failure("Could not check Expo session readiness."));
                        }
                    }
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        })
        .await
        .map_err(|_| self.failure("The Expo session did not start in time."))?
    }

    fn running(&self, id: &str) -> HostResult<Option<Running>> {
        Ok(self
            .running
            .read()
            .map_err(|_| self.state_error())?
            .get(id)
            .cloned())
    }

    fn route(&self, path: &str, query: &HubQuery) -> Option<HubRoute> {
        let platform = [DevicePlatform::Ios, DevicePlatform::Android]
            .into_iter()
            .find(|platform| {
                path.strip_prefix(preview_paths(*platform).0)
                    .is_some_and(|tail| tail.starts_with('/'))
            })?;
        let (prefix, target, protocol) = preview_paths(platform);
        let suffix = path.strip_prefix(prefix)?;
        let helper = (platform == DevicePlatform::Ios)
            .then(|| suffix.strip_prefix("/helper/")?.split_once('/'))
            .flatten();
        let running = self.running.read().ok()?;
        let id = match helper {
            Some((id, _)) => Some(
                percent_encoding::percent_decode_str(id)
                    .decode_utf8()
                    .ok()?,
            ),
            None => query.get("device").map(std::borrow::Cow::Borrowed),
        };
        let session = match id.as_deref() {
            Some(id) => running.get(id),
            None if running.len() == 1 => running.values().next(),
            None => None,
        }
        .filter(|session| session.platform == platform)?;
        let path = match helper {
            Some((_, rest)) => format!("/helper/{}/{rest}", super::segment(&session.remote_id)),
            None => format!("{target}{suffix}"),
        };
        let mut pairs = url::form_urlencoded::Serializer::new(String::new());
        let mut device_present = false;
        for (key, value) in query.pairs() {
            if key == "device" {
                if !device_present {
                    pairs.append_pair(key, &session.remote_id);
                    device_present = true;
                }
            } else {
                pairs.append_pair(key, value);
            }
        }
        let pairs = pairs.finish();
        let search = if pairs.is_empty() {
            String::new()
        } else {
            format!("?{pairs}")
        };
        Some(HubRoute {
            uri: format!("{}{path}{search}", &session.preview[..Position::BeforePath])
                .parse()
                .ok()?,
            headers: bearer(&session.preview_token)?,
            protocols: vec![format!("{protocol}.token.{}", session.preview_token)],
        })
    }
}

impl DeviceHost for EasHost {
    fn summary(&self) -> HostSummary {
        let mut summary = summary(HostKind::Eas, &self.config.id, &self.config.label, true);
        if self.check_state().is_err()
            || self.config.reference == Reference::Invalid
            || (self.config.reference == Reference::None
                && !matches!(self.credential(), Ok(Some(_))))
        {
            let reason = if self.check_state().is_err() {
                "Expo session state was interrupted. Restart tern before retrying."
            } else if self.config.reference == Reference::Invalid {
                "The host's credential reference is invalid or its secret provider is unavailable."
            } else {
                "Sign in to Expo or configure an Expo access token."
            };
            for platform in &mut summary.platforms {
                platform.available = false;
                platform.reason = Some(reason.into());
            }
        }
        summary
    }

    fn ensure_ready<'a>(
        &'a self,
        _phase: &'a (dyn Fn(crate::HostStatus, Option<String>) + Send + Sync),
    ) -> HostTask<'a, ()> {
        Box::pin(async {
            self.check_state()?;
            if self.ledger.is_file()
                && matches!(self.config.reference, Reference::OnePassword { .. })
                && self.cleanup_credential()?.is_none()
            {
                let _ = self.start_credential().await;
            }
            Ok(())
        })
    }

    fn list(&self) -> HostTask<'_, Inventory> {
        Box::pin(async {
            self.check_state()?;
            let due = self
                .checked
                .lock()
                .map_err(|_| self.state_error())?
                .is_none_or(|checked| checked.elapsed() >= Duration::from_secs(15));
            if due && let Some(headers) = self.cleanup_credential()? {
                self.sweep(&headers, false).await?;
                *self.checked.lock().map_err(|_| self.state_error())? = Some(Instant::now());
            }
            let mut devices = vec![
                Self::catalog(DevicePlatform::Ios, None),
                Self::catalog(DevicePlatform::Android, None),
            ];
            devices.extend(
                self.running
                    .read()
                    .map_err(|_| self.state_error())?
                    .iter()
                    .map(|(id, session)| Self::catalog(session.platform, Some(id.clone()))),
            );
            Ok(Inventory {
                devices,
                ends_devices: true,
                ..Inventory::default()
            })
        })
    }

    fn boot<'a>(
        &'a self,
        device: &'a Device,
        workspace_root: Option<&'a str>,
    ) -> HostTask<'a, String> {
        Box::pin(self.open(device, workspace_root))
    }

    fn shutdown<'a>(&'a self, id: &'a str, _platform: DevicePlatform) -> HostTask<'a, ()> {
        Box::pin(async move {
            self.check_state()?;
            let Some(session) = self.running(id)? else {
                return Ok(());
            };
            let headers = self
                .cleanup_credential()?
                .ok_or_else(|| self.failure("Expo credentials are unavailable for cleanup."))?;
            if !self.stop_remote(&headers, id).await {
                // The ledger keeps the slot reserved and the next sweep retries the stop.
                self.running
                    .write()
                    .map_err(|_| self.state_error())?
                    .remove(id);
                return Err(self.failure("Expo did not confirm the stop. Cleanup will retry."));
            }
            self.running
                .write()
                .map_err(|_| self.state_error())?
                .remove(id);
            let mut records = self.records()?;
            records.retain(|record| record.name != session.name);
            self.save(&records)
        })
    }

    fn detail<'a>(&'a self, _device: &'a Device) -> HostTask<'a, Detail> {
        Box::pin(async { Ok(host_detail()) })
    }

    fn action<'a>(&'a self, _device: &'a Device, _action: &'a Value) -> HostTask<'a, ()> {
        Box::pin(async { Err(host_action()) })
    }

    fn hub_ready(&self) -> futures_util::future::BoxFuture<'_, Option<HubReady>> {
        Box::pin(async { Some(HubReady::Routed) })
    }

    fn route_hub<'a>(
        &'a self,
        path: &'a str,
        query: &'a HubQuery,
    ) -> HostTask<'a, Option<HubRoute>> {
        Box::pin(async { Ok(self.route(path, query)) })
    }

    fn screenshot<'a>(&'a self, device: &'a Device) -> HostTask<'a, Bytes> {
        Box::pin(async {
            let (prefix, _, _) = preview_paths(device.platform);
            let error = || {
                operation(
                    "screenshot",
                    "request_failed",
                    json!("Expo preview screenshot failed."),
                )
            };
            let route = self
                .route(
                    &format!("{prefix}/api/screenshot"),
                    &HubQuery::for_device(&device.id),
                )
                .ok_or_else(error)?;
            let (status, body) = self
                .http
                .request(
                    Method::POST,
                    route.uri,
                    route.headers,
                    None,
                    32 * 1024 * 1024,
                )
                .await
                .map_err(|_| error())?;
            status.is_success().then_some(body).ok_or_else(error)
        })
    }

    fn agent_binding<'a>(&'a self, device_id: &'a str) -> HostTask<'a, Option<Binding>> {
        Box::pin(async {
            Ok(self
                .running(device_id)?
                .map(|running| Binding::device(running.agent, running.remote_id)))
        })
    }

    fn release<'a>(&'a self, session: &'a Session) -> HostTask<'a, ()> {
        Box::pin(async {
            if let Some(running) = self.running(&session.device_id)? {
                release(&self.http, &running.agent, session).await?;
            }
            Ok(())
        })
    }

    fn has_cloud_cleanup(&self) -> bool {
        self.ledger.is_file()
    }

    fn stop(&self) -> futures_util::future::BoxFuture<'_, ()> {
        Box::pin(async {
            if async {
                self.check_state()?;
                if let Some(headers) = self.cleanup_credential()? {
                    self.sweep(&headers, true).await?;
                }
                Ok::<_, Value>(())
            }
            .await
            .is_err()
            {
                tracing::warn!(host = %self.config.id, "could not update Expo session records during cleanup");
            }
        })
    }
}

fn preview_paths(platform: DevicePlatform) -> (&'static str, &'static str, &'static str) {
    match platform {
        DevicePlatform::Ios => ("/vendor/serve-sim", "", "serve-sim"),
        DevicePlatform::Android => ("/vendor/serve-emu", "/vendor/serve-emu", "serve-emu"),
    }
}

fn terminal(session: &Value) -> bool {
    matches!(session["status"].as_str(), Some("STOPPED" | "ERRORED"))
}

fn nonempty(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn read_json(path: &Path, limit: u64) -> std::io::Result<Value> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

async fn project_id(processes: &Processes, root: &Path) -> Option<String> {
    use crate::hub::ProcessLimits;
    use std::ffi::OsStr;
    static UUID: std::sync::LazyLock<Result<regex::Regex, regex::Error>> =
        std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r"(?i)\A[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\z",
            )
        });
    let (node, mut processes) = processes.node_and_tools_path();
    let node = node?;
    processes.env.remove(OsStr::new("NODE_OPTIONS"));
    let args = [
        OsStr::new("--input-type=module"),
        OsStr::new("--eval"),
        OsStr::new(include_str!("eas-project.mjs")),
        OsStr::new("--"),
        root.as_os_str(),
    ];
    let result = processes
        .capture(
            node.as_os_str(),
            &args,
            ProcessLimits {
                timeout: Duration::from_secs(5),
                max_output_bytes: 4096,
            },
        )
        .await
        .ok()?;
    let id = result.stdout.trim();
    (result.code == 0 && UUID.as_ref().ok()?.is_match(id)).then(|| id.to_ascii_lowercase())
}

#[cfg(test)]
#[path = "eas_tests.rs"]
mod tests;
