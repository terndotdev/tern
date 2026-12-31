//! Simlock leases are driven by the pinned agent-device CLI and renewed by the host.
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock, Weak},
    time::Duration,
};

use bytes::Bytes;
use futures_util::{StreamExt, stream};
use hyper::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Position;

use super::credential::Reference;
use super::{
    Http, bearer, host_action, host_detail, opaque_id, origin, platform_name, segment, summary,
    valid_host_id,
};
use crate::agent::{Binding, Cli, Endpoint};
use crate::host::{
    Detail, DeviceHost, HostKind, HostResult, HostTask, Inventory, operation, unavailable,
};
use crate::hub::{HubQuery, HubReady, HubRoute};
use crate::process::Processes;
use crate::{Device, DevicePlatform, HostStatus, HostSummary};

const DAEMON_PATH: &str = "/v1/agent-device";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
const RENEW_INTERVAL: Duration = Duration::from_secs(120);

#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Config {
    pub id: String,
    label: String,
    gateway_url: String,
    agent_token: Value,
    #[serde(skip)]
    reference: Reference,
    max_leases: usize,
    max_lease_minutes: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            gateway_url: String::new(),
            agent_token: Value::Null,
            reference: Reference::None,
            max_leases: 2,
            max_lease_minutes: 60,
        }
    }
}

impl Config {
    pub fn with_secret_providers(mut self, providers: &Value) -> Self {
        self.reference = Reference::from_settings(&self.agent_token, providers);
        self
    }

    pub fn validate(mut self) -> Option<Self> {
        self.id = self.id.trim().into();
        self.label = self.label.trim().into();
        let url = origin(self.gateway_url.trim(), false)?;
        self.gateway_url = url[..Position::BeforePath].into();
        (valid_host_id(&self.id)
            && !self.label.is_empty()
            && url.path() == "/"
            && (1..=20).contains(&self.max_leases)
            && (5..=240).contains(&self.max_lease_minutes))
        .then_some(self)
    }
}

struct Lease {
    device: Device,
    session: String,
    dir: TempDir,
    config_path: PathBuf,
    install_dir: PathBuf,
    endpoint: Endpoint,
    renew: tokio::sync::Mutex<()>,
    ended: tokio::sync::Notify,
}

pub(crate) struct SimlockHost {
    config: Config,
    lease_dir: PathBuf,
    processes: Processes,
    cli: Cli,
    runtime: Arc<Runtime>,
    shutdown: tokio::sync::watch::Receiver<bool>,
    catalog: tokio::sync::Mutex<Option<(tokio::time::Instant, Vec<Device>)>>,
}

struct Runtime {
    gateway: String,
    http: Http,
    leases: RwLock<BTreeMap<String, Arc<Lease>>>,
}

impl SimlockHost {
    pub fn new(
        config: Config,
        state_dir: &Path,
        processes: Processes,
        cli: Cli,
        shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Self {
        Self {
            runtime: Arc::new(Runtime {
                gateway: config.gateway_url.clone(),
                http: Http::default(),
                leases: RwLock::default(),
            }),
            lease_dir: state_dir.join("device/simlock").join(&config.id),
            config,
            processes,
            cli,
            shutdown,
            catalog: tokio::sync::Mutex::default(),
        }
    }

    fn lease_error(&self) -> Value {
        self.failure("Simlock lease state was interrupted. Restart tern before retrying.")
    }

    fn failure(&self, reason: &str) -> Value {
        unavailable(&self.summary(), reason)
    }

    async fn endpoint(&self) -> HostResult<Endpoint> {
        let base = format!("{}{DAEMON_PATH}", self.config.gateway_url);
        let saved = self
            .config
            .reference
            .read(&self.config.agent_token, &self.processes)
            .await
            .map_err(|why| self.failure(why))?;
        let mut token = saved.as_str();
        if token.is_empty() {
            let configured = self
                .processes
                .get("AGENT_DEVICE_DAEMON_BASE_URL")
                .and_then(OsStr::to_str)
                .and_then(|value| origin(value.trim().trim_end_matches('/'), false));
            if configured.as_ref().is_some_and(|url| url.as_str() == base) {
                token = self
                    .processes
                    .get("AGENT_DEVICE_DAEMON_AUTH_TOKEN")
                    .and_then(OsStr::to_str)
                    .unwrap_or_default()
                    .trim();
            }
        }
        Endpoint::new(&base, token, false)
            .ok_or_else(|| self.failure("Configure a Simlock agent token for this gateway."))
    }

    async fn catalog(&self) -> HostResult<Vec<Device>> {
        let mut cached = self.catalog.lock().await;
        if let Some((at, devices)) = &*cached
            && at.elapsed() < Duration::from_secs(60)
        {
            return Ok(devices.clone());
        }
        let endpoint = self.endpoint().await?;
        let (catalog, phones) = tokio::join!(
            self.runtime.get("/v1/catalog", &endpoint),
            self.runtime.get("/v1/status", &endpoint)
        );
        let catalog =
            catalog.map_err(|_| self.failure("Could not read the Simlock gateway catalog."))?;
        let mut devices = catalog_devices(catalog, phones.unwrap_or(Value::Null))
            .ok_or_else(|| self.failure("The Simlock gateway returned an invalid catalog."))?;
        devices.sort_by(|left, right| left.id.cmp(&right.id));
        devices.dedup_by(|left, right| left.id == right.id);
        *cached = Some((tokio::time::Instant::now(), devices.clone()));
        Ok(devices)
    }

    async fn open(&self, device: &Device, workspace: Option<&str>) -> HostResult<String> {
        let error = || self.failure("Could not open the Simlock lease.");
        let count = self
            .runtime
            .leases
            .read()
            .map_err(|_| self.lease_error())?
            .len();
        if count >= self.config.max_leases {
            return Err(self.failure("The Simlock lease limit is reached. Close a lease first."));
        }

        let session = format!("tern-{}", opaque_id().map_err(|_| error())?);
        let endpoint = self.endpoint().await?;
        std::fs::create_dir_all(&self.lease_dir).map_err(|_| error())?;
        let dir = tempfile::Builder::new()
            .prefix("lease-")
            .tempdir_in(&self.lease_dir)
            .map_err(|_| error())?;
        let config_path = dir.path().join("agent-device.json");
        endpoint
            .write(&config_path, Some(dir.path()))
            .map_err(|_| error())?;
        let install_dir = workspace
            .and_then(|path| tern_server_paths::canonicalize(path).ok())
            .filter(|path| path.is_dir())
            .unwrap_or_else(|| dir.path().to_owned());
        let mut lease = Lease {
            device: device.clone(),
            session,
            dir,
            config_path,
            install_dir,
            endpoint,
            renew: tokio::sync::Mutex::new(()),
            ended: tokio::sync::Notify::new(),
        };
        let boot = async {
            self.command(
                &lease,
                &[
                    "connect",
                    "proxy",
                    "--daemon-base-url",
                    lease.endpoint.url.as_str(),
                ],
                COMMAND_TIMEOUT,
            )
            .await?;
            let mut args = vec![
                "open",
                "--platform",
                platform_name(device.platform),
                "--device",
                &device.name,
            ];
            let os;
            if device.physical {
                let encoded = device
                    .id
                    .split_once('@')
                    .and_then(|(_, tail)| tail.split_once(':'))
                    .map(|(os, _)| os)
                    .ok_or_else(error)?;
                os = percent_encoding::percent_decode_str(encoded)
                    .decode_utf8()
                    .map_err(|_| error())?;
                args.extend(["--physical", "--os", &os]);
            }
            self.command(&lease, &args, Duration::from_secs(7 * 60))
                .await?;
            read_lease_id(&lease).ok_or_else(error)
        };
        let result = tokio::select! {
            biased;
            () = super::cancelled(&self.shutdown) => Err(self.failure("The device service is stopping.")),
            result = boot => result,
        };
        let id = match result {
            Ok(id) => id,
            Err(error) => {
                if self
                    .command(&lease, &["close"], Duration::from_secs(20))
                    .await
                    .is_err()
                    && let Some(id) = read_lease_id(&lease)
                {
                    let _ = self
                        .runtime
                        .request(
                            Method::DELETE,
                            &format!("/v1/leases/{}", segment(&id)),
                            &lease.endpoint,
                        )
                        .await;
                }
                return Err(error);
            }
        };
        lease.device.id = id.clone();
        lease.device.booted = true;
        let lease = Arc::new(lease);
        self.runtime
            .leases
            .write()
            .map_err(|_| self.lease_error())?
            .insert(id.clone(), lease.clone());
        tokio::spawn(renew_loop(
            Arc::downgrade(&self.runtime),
            lease,
            Duration::from_secs(self.config.max_lease_minutes * 60),
        ));
        Ok(id)
    }

    async fn command(&self, lease: &Lease, args: &[&str], timeout: Duration) -> HostResult<()> {
        let mut args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        args.extend([
            OsStr::new("--session"),
            OsStr::new(&lease.session),
            OsStr::new("--config"),
            lease.config_path.as_os_str(),
            OsStr::new("--json"),
        ]);
        self.cli
            .run(&lease.install_dir, &args, timeout)
            .await
            .map_err(|_| self.failure("The agent-device command failed on Simlock."))
    }

    fn route(&self, path: &str, query: &HubQuery) -> Option<HubRoute> {
        let (id, action) = if path == "/vendor/serve-sim/helper/ws" {
            (std::borrow::Cow::Borrowed(query.get("device")?), "input")
        } else {
            let id = path
                .strip_prefix("/vendor/serve-sim/helper/")?
                .strip_suffix("/stream.avcc")?;
            if id.contains('/') {
                return None;
            }
            (
                percent_encoding::percent_decode_str(id)
                    .decode_utf8()
                    .ok()?,
                "stream",
            )
        };
        let lease = self.runtime.lease(&id).ok()??;
        Some(HubRoute {
            uri: format!(
                "{}/v1/leases/{}/{action}",
                self.runtime.gateway,
                segment(&id)
            )
            .parse()
            .ok()?,
            headers: bearer(&lease.endpoint.token)?,
            protocols: Vec::new(),
        })
    }
}

impl Runtime {
    fn lease(&self, id: &str) -> Result<Option<Arc<Lease>>, ()> {
        Ok(self.leases.read().map_err(|_| ())?.get(id).cloned())
    }

    fn forget(&self, lease: &Lease) -> Result<(), ()> {
        if self
            .leases
            .write()
            .map_err(|_| ())?
            .remove(&lease.device.id)
            .is_some()
        {
            lease.ended.notify_one();
        }
        Ok(())
    }

    async fn get(&self, path: &str, endpoint: &Endpoint) -> Result<Value, ()> {
        self.http
            .json(
                Method::GET,
                format!("{}{path}", self.gateway).parse().map_err(|_| ())?,
                bearer(&endpoint.token).ok_or(())?,
                None,
            )
            .await
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        endpoint: &Endpoint,
    ) -> Result<StatusCode, ()> {
        let uri = format!("{}{path}", self.gateway).parse().map_err(|_| ())?;
        self.http
            .request(
                method,
                uri,
                bearer(&endpoint.token).ok_or(())?,
                path.ends_with("/renew").then_some(&json!({})),
                1024 * 1024,
            )
            .await
            .map(|(status, _)| status)
    }

    // Serialize renew and release for a lease, including releases racing server shutdown.
    async fn release(&self, lease: &Lease) -> Result<(), ()> {
        let _renew = lease.renew.lock().await;
        self.release_locked(lease).await
    }

    async fn release_locked(&self, lease: &Lease) -> Result<(), ()> {
        if self.lease(&lease.device.id)?.is_none() {
            return Ok(());
        }
        let status = self
            .request(
                Method::DELETE,
                &format!("/v1/leases/{}", segment(&lease.device.id)),
                &lease.endpoint,
            )
            .await?;
        if status.is_success() || status == StatusCode::NOT_FOUND {
            self.forget(lease)
        } else {
            Err(())
        }
    }
}

async fn renew_loop(runtime: Weak<Runtime>, lease: Arc<Lease>, max_age: Duration) {
    let deadline = tokio::time::Instant::now() + max_age;
    let mut next = (tokio::time::Instant::now() + RENEW_INTERVAL).min(deadline);
    loop {
        tokio::select! {
            () = lease.ended.notified() => return,
            () = tokio::time::sleep_until(next) => {}
        }
        let Some(runtime) = runtime.upgrade() else {
            return;
        };
        let _renew = lease.renew.lock().await;
        if !matches!(runtime.lease(&lease.device.id), Ok(Some(_))) {
            return;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            if runtime.release_locked(&lease).await.is_ok() {
                return;
            }
            // End routing after the configured maximum age even on a lost response.
            // The gateway expires the lease because renewals stopped.
            if runtime.forget(&lease).is_err() {
                tracing::warn!("Simlock lease state unavailable. Restart tern.");
            }
            tracing::warn!("Simlock did not confirm lease release at its maximum age");
            return;
        }
        let result = runtime
            .request(
                Method::POST,
                &format!("/v1/leases/{}/renew", segment(&lease.device.id)),
                &lease.endpoint,
            )
            .await;
        if result == Ok(StatusCode::NOT_FOUND) {
            if runtime.forget(&lease).is_err() {
                tracing::warn!("Simlock lease state unavailable. Restart tern.");
            }
            return;
        }
        next = (tokio::time::Instant::now() + RENEW_INTERVAL).min(deadline);
    }
}

impl DeviceHost for SimlockHost {
    fn summary(&self) -> HostSummary {
        summary(
            HostKind::Simlock,
            &self.config.id,
            &self.config.label,
            self.cli.installed(),
        )
    }

    fn ensure_ready<'a>(
        &'a self,
        phase: &'a (dyn Fn(HostStatus, Option<String>) + Send + Sync),
    ) -> HostTask<'a, ()> {
        Box::pin(async {
            if !self.cli.installed() {
                phase(HostStatus::Installing, None);
            }
            self.cli.ensure().await.map(|_| ())
        })
    }

    fn list(&self) -> HostTask<'_, Inventory> {
        Box::pin(async {
            if self.runtime.leases.is_poisoned() {
                return Err(self.lease_error());
            }
            let mut devices = self.catalog().await?;
            devices.extend(
                self.runtime
                    .leases
                    .read()
                    .map_err(|_| self.lease_error())?
                    .values()
                    .map(|lease| lease.device.clone()),
            );
            Ok(Inventory {
                devices,
                ends_devices: true,
                ..Inventory::default()
            })
        })
    }

    fn boot<'a>(&'a self, device: &'a Device, workspace: Option<&'a str>) -> HostTask<'a, String> {
        Box::pin(self.open(device, workspace))
    }

    fn shutdown<'a>(&'a self, id: &'a str, _platform: DevicePlatform) -> HostTask<'a, ()> {
        Box::pin(async {
            if let Some(lease) = self.runtime.lease(id).map_err(|_| self.lease_error())? {
                self.runtime
                    .release(&lease)
                    .await
                    .map_err(|_| self.failure("Simlock did not confirm the lease release."))?;
            }
            Ok(())
        })
    }

    fn detail<'a>(&'a self, _device: &'a Device) -> HostTask<'a, Detail> {
        Box::pin(async { Ok(host_detail()) })
    }

    fn action<'a>(&'a self, _device: &'a Device, _action: &'a Value) -> HostTask<'a, ()> {
        Box::pin(async { Err(host_action()) })
    }

    fn screenshot<'a>(&'a self, device: &'a Device) -> HostTask<'a, Bytes> {
        Box::pin(async {
            let error = || {
                operation(
                    "screenshot",
                    "request_failed",
                    json!("Could not screenshot the Simlock device."),
                )
            };
            let lease = self
                .runtime
                .lease(&device.id)
                .map_err(|_| self.lease_error())?
                .ok_or_else(error)?;
            let file = tempfile::Builder::new()
                .suffix(".png")
                .tempfile_in(lease.dir.path())
                .map_err(|_| error())?;
            self.command(
                &lease,
                &["screenshot", file.path().to_str().ok_or_else(error)?],
                COMMAND_TIMEOUT,
            )
            .await?;
            let meta = tokio::fs::metadata(file.path())
                .await
                .map_err(|_| error())?;
            if meta.len() > 32 * 1024 * 1024 {
                return Err(error());
            }
            Ok(Bytes::from(
                tokio::fs::read(file.path()).await.map_err(|_| error())?,
            ))
        })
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

    fn agent_binding<'a>(&'a self, device_id: &'a str) -> HostTask<'a, Option<Binding>> {
        Box::pin(async {
            Ok(self
                .runtime
                .lease(device_id)
                .map_err(|_| self.lease_error())?
                .map(|lease| {
                    Binding::shared(
                        lease.endpoint.clone(),
                        lease.session.clone(),
                        lease.dir.path().to_owned(),
                        lease.install_dir.clone(),
                    )
                }))
        })
    }

    fn stop(&self) -> futures_util::future::BoxFuture<'_, ()> {
        Box::pin(async move {
            let leases: Vec<_> = match self.runtime.leases.read() {
                Ok(leases) => leases.values().cloned().collect(),
                Err(_) => {
                    tracing::warn!("Simlock lease state unavailable. Restart tern.");
                    return;
                }
            };
            stream::iter(leases).for_each_concurrent(4, |lease| async move {
                if self.runtime.release(&lease).await.is_err() {
                    let _ = self.runtime.forget(&lease);
                    tracing::warn!(host = %self.config.id, "Simlock did not confirm lease release");
                }
            }).await;
        })
    }
}

fn read_lease_id(lease: &Lease) -> Option<String> {
    let path = lease
        .dir
        .path()
        .join("remote-connections")
        .join(format!("{}.json", lease.session));
    let bytes = std::fs::read(path).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let id = value["leaseId"].as_str()?.trim();
    (!id.is_empty() && id.len() <= 256 && !id.contains('/')).then(|| id.to_owned())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogPlatform {
    platform: DevicePlatform,
    model_runtimes: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    model_workers: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    model_classes: BTreeMap<String, String>,
    virtual_devices: Option<bool>,
}

fn catalog_devices(catalog: Value, status: Value) -> Option<Vec<Device>> {
    let mut devices = Vec::new();
    for platform in catalog["platforms"].as_array()? {
        if !matches!(platform["platform"].as_str(), Some("ios" | "android")) {
            continue;
        }
        let platform: CatalogPlatform = serde_json::from_value(platform.clone()).ok()?;
        if platform.virtual_devices == Some(false) {
            continue;
        }
        for (model, runtimes) in platform.model_runtimes {
            if let Some(runtime) = runtimes.last()
                && !platform
                    .model_workers
                    .get(&model)
                    .is_some_and(Vec::is_empty)
                && phone_class(platform.model_classes.get(&model).map(String::as_str))
            {
                devices.push(catalog_device(platform.platform, &model, runtime, false));
            }
        }
    }
    let workers = status["workers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|worker| worker["connection"] == "connected" && worker["drained"] == false)
        .filter_map(|worker| worker["id"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    for device in status["devices"].as_array().into_iter().flatten() {
        let spec = &device["spec"];
        if device["physical"] == true
            && phone_class(device["class"].as_str())
            && matches!(
                device["state"].as_str(),
                Some("ready" | "leased" | "reclaiming")
            )
            && device["workerId"]
                .as_str()
                .is_none_or(|worker| workers.contains(worker))
            && let Ok(platform) = serde_json::from_value::<DevicePlatform>(spec["platform"].clone())
            && let (Some(model), Some(runtime)) =
                (spec["model"].as_str(), spec["osVersion"].as_str())
        {
            devices.push(catalog_device(platform, model, runtime, true));
        }
    }
    Some(devices)
}

fn phone_class(class: Option<&str>) -> bool {
    matches!(class, None | Some("phone" | "tablet"))
}

fn catalog_device(platform: DevicePlatform, model: &str, runtime: &str, physical: bool) -> Device {
    let suffix = if physical {
        format!("@{}", segment(runtime))
    } else {
        String::new()
    };
    let family = if platform == DevicePlatform::Ios {
        "iOS"
    } else {
        "Android"
    };
    Device {
        id: format!("simlock:{}{suffix}:{model}", platform_name(platform)),
        platform,
        name: model.into(),
        version: format!("{family} {runtime}"),
        booted: false,
        physical,
    }
}

#[cfg(all(test, unix))]
#[path = "simlock_tests.rs"]
mod tests;
