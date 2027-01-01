//! Device hosts reached through non-interactive OpenSSH.

pub(crate) mod command;
mod forward;
pub(crate) mod local_target;

use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;

use self::command::{Mode, Ssh};
use self::forward::{AgentForward, Forward};
use crate::agent::{Binding, release};
use crate::cloud::Http;
use crate::host::{
    Detail, DeviceHost, HostKind, HostResult, HostSummary, HostTask, PlatformAvailability,
    ToolVersions, unavailable,
};
use crate::hub::{Discovery, HubCommands, HubReady, ProcessLimits};
use crate::local::android;
use crate::local::ios::{Helpers, Keyboards, LanguageHelpers, Simulator};
use crate::local::tools::{AGENT_VERSION, HUB_VERSION};
use crate::{Device, DevicePlatform, HostStatus, Inventory, Session};

type Phase<'a> = dyn Fn(HostStatus, Option<String>) + Send + Sync + 'a;
type Report = Arc<Phase<'static>>;

pub(crate) const SUMMARY_FAILURE: &str =
    "Cannot read the SSH device host state. Restart the server and retry.";

const CHECK_EVERY: Duration = Duration::from_secs(10);
const CHECK_EXIT: Duration = Duration::from_millis(500);
const FAILED_PROBES: u8 = 3;

fn script(owner: &str, mode: Mode) -> String {
    format!(
        "const owner = {};\nconst mode = {};\nconst hubVersion = {};\nconst agentVersion = {};\nconst hubOutput = {};\n{}",
        json!(owner),
        json!(mode.name()),
        json!(HUB_VERSION),
        json!(AGENT_VERSION),
        json!(include_str!("ssh/hub-output.cjs")),
        include_str!("ssh/bootstrap.cjs"),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Probe {
    node_path: String,
    platforms: Vec<PlatformAvailability>,
    tools: Option<ToolVersions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentStarted {
    daemon_port: u16,
    token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Started {
    #[serde(flatten)]
    probe: Probe,
    hub_port: u16,
    hub_token: String,
    /// serve-sim's helpers beside the remote hub, for iOS settings and permissions.
    #[serde(default)]
    helpers: Helpers,
}

impl Probe {
    fn valid(&self) -> bool {
        !self.node_path.is_empty() && !self.node_path.chars().any(char::is_control)
    }
}

pub(crate) struct SshHost {
    inner: Arc<Inner>,
}

struct Inner {
    ssh: Arc<Ssh>,
    summary: Mutex<HostSummary>,
    connection: AsyncMutex<Connection>,
    agent: AsyncMutex<Option<AgentForward>>,
    agent_http: Http,
    languages: Arc<LanguageHelpers>,
    report: Report,
}

#[derive(Default)]
struct Connection {
    activated: bool,
    generation: u64,
    forward: Option<Forward>,
}

impl SshHost {
    fn identity(ssh: &Ssh) -> HostSummary {
        HostSummary {
            id: ssh.config.id.clone(),
            label: ssh.config.label.clone(),
            kind: HostKind::Ssh,
            platforms: Vec::new(),
            hub_installed: false,
            agent_device_installed: false,
            tools: None,
            tool_inspection_error: None,
        }
    }

    pub(crate) fn failed_summary(&self) -> Option<HostSummary> {
        self.inner
            .summary
            .is_poisoned()
            .then(|| self.inner.failure())
    }

    pub(crate) fn new(ssh: Ssh, report: Report) -> Self {
        let summary = Self::identity(&ssh);
        Self {
            inner: Arc::new(Inner {
                ssh: Arc::new(ssh),
                summary: Mutex::new(summary),
                connection: AsyncMutex::default(),
                agent: AsyncMutex::default(),
                agent_http: Http::default(),
                // In this owner's folder there, where its commands run.
                languages: LanguageHelpers::new("keyboard-language".into()),
                report,
            }),
        }
    }
}

impl Inner {
    fn failure(&self) -> HostSummary {
        let mut summary = SshHost::identity(&self.ssh);
        summary.tool_inspection_error = Some(SUMMARY_FAILURE.into());
        summary
    }

    fn lock_summary(&self) -> HostResult<std::sync::MutexGuard<'_, HostSummary>> {
        self.summary.lock().map_err(|_| self.error(SUMMARY_FAILURE))
    }

    fn check_summary(&self) -> HostResult<()> {
        drop(self.lock_summary()?);
        Ok(())
    }

    fn publish_probe(&self, probe: &Probe, running: bool) -> HostResult<HostSummary> {
        let mut summary = self.lock_summary()?;
        summary.platforms.clone_from(&probe.platforms);
        summary.tools.clone_from(&probe.tools);
        summary.hub_installed = running
            || probe.tools.as_ref().is_some_and(|tools| {
                tools
                    .hub
                    .installed_versions
                    .contains(&tools.hub.required_version)
            });
        summary.agent_device_installed = probe.tools.as_ref().is_some_and(|tools| {
            tools
                .agent
                .installed_versions
                .contains(&tools.agent.required_version)
        });
        Ok(summary.clone())
    }

    fn error(&self, reason: &str) -> Value {
        unavailable(&SshHost::identity(&self.ssh), reason)
    }

    async fn probe(&self) -> HostResult<HostSummary> {
        self.check_summary()?;
        let output = self
            .ssh
            .bootstrap(Mode::Probe)
            .await
            .map_err(|why| self.error(&why))?;
        let Some(probe) = result_line::<Probe>(&output.stdout).filter(Probe::valid) else {
            return Err(self.error("The SSH host returned an invalid device inventory."));
        };
        self.publish_probe(&probe, false)
    }

    async fn connect(&self) -> HostResult<Forward> {
        self.check_summary()?;
        let output = self
            .ssh
            .bootstrap(Mode::Start)
            .await
            .map_err(|why| self.error(&why))?;
        let Some(started) =
            result_line::<Started>(&output.stdout).filter(|value| value.probe.valid())
        else {
            return Err(self.error("The SSH host did not report valid device hub endpoints."));
        };
        if started.hub_port == 0
            || started.hub_token.is_empty()
            || !started
                .hub_token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.~-".contains(&byte))
        {
            return Err(self.error("The SSH host did not report a usable device hub endpoint."));
        }
        self.publish_probe(&started.probe, true)?;
        let mut error = None;
        for _ in 0..3 {
            self.check_summary()?;
            let result = Forward::start(&self.ssh, &started).await;
            self.check_summary()?;
            match result {
                Ok(forward) => return Ok(forward),
                Err(why) if why.retry => error = Some(why.message),
                Err(why) => return Err(self.error(&why.message)),
            }
        }
        Err(self.error(
            error
                .as_deref()
                .unwrap_or("The SSH device port forward did not start."),
        ))
    }

    async fn ensure(self: &Arc<Self>, phase: &Phase<'_>) -> HostResult<()> {
        self.check_summary()?;
        let mut state = self.connection.lock().await;
        let known = discovery(&self.lock_summary()?.platforms);
        let current = state
            .forward
            .as_mut()
            .and_then(|forward| forward.alive().then_some(forward.discovery));
        // A previously missing Android SDK may have been installed on the remote host
        // while the iOS forward stayed running.
        if known.android && current == Some(known) {
            return Ok(());
        }
        let summary = self.probe().await?;
        if current == Some(discovery(&summary.platforms)) {
            return Ok(());
        }
        if !summary.platforms.iter().any(|platform| platform.available) {
            let messages = summary
                .platforms
                .iter()
                .filter_map(|platform| platform.reason.as_deref())
                .collect::<Vec<_>>()
                .join(" ");
            return Err(self.error(if messages.is_empty() {
                "The SSH host has no supported device platforms."
            } else {
                &messages
            }));
        }
        let detail = if summary.hub_installed {
            None
        } else {
            Some(summary.tools.as_ref().map_or_else(
                || "Installing device hub…".into(),
                |tools| format!("Installing device hub {}…", tools.hub.required_version),
            ))
        };
        phase(
            if summary.hub_installed {
                HostStatus::Starting
            } else {
                HostStatus::Installing
            },
            detail,
        );
        if let Some(forward) = state.forward.take() {
            forward.stop().await;
        }
        state.activated = true;
        let forward = self.connect().await?;
        state.generation = state.generation.wrapping_add(1);
        state.forward = Some(forward);
        tokio::spawn(Self::supervise(Arc::downgrade(self), state.generation));
        Ok(())
    }

    async fn supervise(owner: Weak<Self>, generation: u64) {
        let mut misses = 0;
        let mut last_check = Instant::now();
        loop {
            tokio::time::sleep(CHECK_EXIT).await;
            let Some(inner) = owner.upgrade() else { return };
            let mut state = inner.connection.lock().await;
            if !state.activated || generation != state.generation {
                return;
            }
            if inner.summary.is_poisoned() {
                (inner.report)(HostStatus::Failed, Some(SUMMARY_FAILURE.into()));
                return;
            }
            let live = state
                .forward
                .as_mut()
                .and_then(|forward| forward.alive().then(|| forward.origin.clone()));
            let disconnect = match live {
                None => true,
                Some(origin) if last_check.elapsed() >= CHECK_EVERY => {
                    drop(state);
                    let healthy = forward::healthy(&origin).await;
                    state = inner.connection.lock().await;
                    if !state.activated || generation != state.generation {
                        return;
                    }
                    last_check = Instant::now();
                    misses = if healthy { 0 } else { misses + 1 };
                    misses >= FAILED_PROBES
                }
                Some(_) => false,
            };
            if !disconnect {
                continue;
            }
            if let Some(forward) = state.forward.take() {
                forward.stop().await;
            }
            if inner.summary.is_poisoned() {
                (inner.report)(HostStatus::Failed, Some(SUMMARY_FAILURE.into()));
                return;
            }
            (inner.report)(
                HostStatus::Starting,
                Some("Reconnecting to device host…".into()),
            );
            drop(state);
            drop(inner);
            let mut backoff = Duration::from_secs(1);
            loop {
                tokio::time::sleep(backoff).await;
                let Some(inner) = owner.upgrade() else { return };
                let mut state = inner.connection.lock().await;
                if !state.activated || generation != state.generation || state.forward.is_some() {
                    return;
                }
                match inner.connect().await {
                    Ok(forward) => {
                        state.forward = Some(forward);
                        (inner.report)(HostStatus::Ready, None);
                        break;
                    }
                    Err(error) => (inner.report)(
                        HostStatus::Failed,
                        error["reason"].as_str().map(str::to_owned),
                    ),
                }
                if inner.summary.is_poisoned() {
                    return;
                }
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
            misses = 0;
            last_check = Instant::now();
        }
    }

    async fn bind_agent(&self, device_id: &str) -> HostResult<Option<Binding>> {
        self.check_summary()?;
        let mut agent = self.agent.lock().await;
        self.check_summary()?;
        if let Some(forward) = agent.as_mut()
            && forward.alive()
            && forward.endpoint.healthy(&self.agent_http).await
        {
            self.check_summary()?;
            return Ok(Some(Binding::host(
                forward.endpoint.clone(),
                device_id.into(),
            )));
        }
        if let Some(forward) = agent.take() {
            forward.stop().await;
        }
        self.check_summary()?;
        let output = self
            .ssh
            .bootstrap(Mode::AgentStart)
            .await
            .map_err(|reason| self.error(&reason))?;
        let started = result_line::<AgentStarted>(&output.stdout)
            .filter(|value| value.daemon_port != 0)
            .ok_or_else(|| self.error("The SSH host did not report an agent-device endpoint."))?;
        self.check_summary()?;
        let result = AgentForward::start(
            &self.ssh,
            &self.agent_http,
            started.daemon_port,
            &started.token,
        )
        .await;
        match result {
            Ok(forward) => {
                self.check_summary()?;
                let binding = Binding::host(forward.endpoint.clone(), device_id.into());
                *agent = Some(forward);
                Ok(Some(binding))
            }
            Err(()) => {
                let _ = self.ssh.bootstrap(Mode::StopAgent).await;
                Err(self.error("Could not forward the SSH agent-device daemon."))
            }
        }
    }

    async fn stop_agent(&self) {
        let mut agent = self.agent.lock().await;
        if let Some(forward) = agent.take() {
            forward.stop().await;
            let _ = self.ssh.bootstrap(Mode::StopAgent).await;
        }
    }

    async fn stop(&self) {
        self.languages.stop().await;
        let mut agent = self.agent.lock().await;
        if let Some(forward) = agent.take() {
            forward.stop().await;
        }
        let mut state = self.connection.lock().await;
        state.generation = state.generation.wrapping_add(1);
        if let Some(forward) = state.forward.take() {
            forward.stop().await;
        }
        if std::mem::take(&mut state.activated) {
            let _ = self.ssh.bootstrap(Mode::Stop).await;
        }
    }

    /// The remote Node and serve-sim helpers the running hub reported.
    async fn simulator_tools(&self) -> HostResult<(String, Helpers)> {
        let mut state = self.connection.lock().await;
        self.check_summary()?;
        if let Some(forward) = state.forward.as_mut()
            && forward.alive()
        {
            return Ok((forward.node_path.clone(), forward.helpers.clone()));
        }
        Err(self.error("Device host is reconnecting. Retry after it reconnects."))
    }

    async fn operations(&self) -> HostResult<Arc<crate::hub::HubOperations>> {
        let mut state = self.connection.lock().await;
        self.check_summary()?;
        if let Some(forward) = state.forward.as_mut()
            && forward.alive()
        {
            return Ok(forward.operations.clone());
        }
        Err(self.error("Device host is reconnecting. Retry after it reconnects."))
    }
}

impl DeviceHost for SshHost {
    fn summary(&self) -> HostSummary {
        self.inner
            .lock_summary()
            .map(|summary| summary.clone())
            .unwrap_or_else(|_| self.inner.failure())
    }

    fn inspect(&self) -> HostTask<'_, HostSummary> {
        Box::pin(self.inner.probe())
    }

    fn platform_availability(
        &self,
        platform: DevicePlatform,
    ) -> HostTask<'_, Option<PlatformAvailability>> {
        Box::pin(async move {
            let cached = self
                .inner
                .lock_summary()?
                .platforms
                .iter()
                .find(|value| value.platform == platform && value.available)
                .cloned();
            if cached.is_some() {
                return Ok(cached);
            }
            Ok(self
                .inner
                .probe()
                .await?
                .platforms
                .into_iter()
                .find(|value| value.platform == platform))
        })
    }

    fn ensure_ready<'a>(&'a self, phase: &'a Phase<'a>) -> HostTask<'a, ()> {
        Box::pin(self.inner.ensure(phase))
    }

    fn hub_ready(&self) -> BoxFuture<'_, Option<HubReady>> {
        Box::pin(async {
            let mut state = self.inner.connection.try_lock().ok()?;
            self.inner.check_summary().ok()?;
            let forward = state.forward.as_mut()?;
            forward
                .alive()
                .then(|| HubReady::Direct(forward.endpoint.clone()))
        })
    }

    fn list(&self) -> HostTask<'_, Inventory> {
        Box::pin(async { self.inner.operations().await?.list().await })
    }

    fn prepare_open<'a>(&'a self, device: &'a Device) -> HostTask<'a, ()> {
        Box::pin(async {
            if device.platform != DevicePlatform::Android || device.physical {
                return Ok(());
            }
            let node = {
                let state = self.inner.connection.lock().await;
                self.inner.check_summary()?;
                state
                    .forward
                    .as_ref()
                    .map(|forward| forward.node_path.clone())
                    .ok_or_else(|| self.inner.error("Device hub is not running."))?
            };
            let script = r#"const { spawnSync } = require('node:child_process');
const result = spawnSync(process.env.SERVE_EMU_FFMPEG?.trim() || 'ffmpeg', ['-hide_banner', '-encoders'], { encoding: 'utf8', timeout: 10000 });
if (result.status !== 0 || !/^\s*V\S*[ \t]+libx264(?:[ \t]|$)/m.test((result.stdout || '') + '\n' + (result.stderr || ''))) process.exitCode = 1;"#;
            let result = self
                .inner
                .ssh
                .run(
                    &node,
                    &["-e", script],
                    ProcessLimits {
                        timeout: Duration::from_secs(15),
                        max_output_bytes: 64 * 1024,
                    },
                )
                .await;
            if result.is_ok_and(|output| output.code == 0) {
                return Ok(());
            }
            Err(json!({
                "_tag": "DevicePlatformUnavailableError", "hostId": self.inner.ssh.config.id,
                "platform": "android", "reason": "Android emulator video needs working ffmpeg with the libx264 encoder. Install it on the device host's PATH or set SERVE_EMU_FFMPEG there, then retry opening the emulator.",
            }))
        })
    }

    fn boot<'a>(&'a self, device: &'a Device, _root: Option<&'a str>) -> HostTask<'a, String> {
        Box::pin(async { self.inner.operations().await?.boot(device).await })
    }

    fn attach<'a>(&'a self, device: &'a Device) -> HostTask<'a, ()> {
        Box::pin(async { self.inner.operations().await?.attach(device).await })
    }

    fn detail<'a>(&'a self, device: &'a Device) -> HostTask<'a, Detail> {
        Box::pin(async {
            self.inner.check_summary()?;
            if device.platform == DevicePlatform::Android {
                return Ok(android::read_detail(&*self.inner.ssh, &device.id).await);
            }
            let (node, helpers) = self.inner.simulator_tools().await?;
            // The panel reads this as it shows the device, before anyone types there.
            if device.booted {
                let ssh: Arc<dyn HubCommands> = self.inner.ssh.clone();
                self.inner.languages.prepare(&ssh, &device.id).await;
            }
            Ok(
                Simulator::new(&*self.inner.ssh, &node, &helpers, &device.id)
                    .read_detail()
                    .await,
            )
        })
    }

    fn action<'a>(&'a self, device: &'a Device, input: &'a Value) -> HostTask<'a, ()> {
        Box::pin(async {
            self.inner.check_summary()?;
            if device.platform == DevicePlatform::Android {
                return android::action(&*self.inner.ssh, &device.id, input).await;
            }
            let (node, helpers) = self.inner.simulator_tools().await?;
            Simulator::new(&*self.inner.ssh, &node, &helpers, &device.id)
                .action(input)
                .await
        })
    }

    fn set_keyboard_language<'a>(
        &'a self,
        device: &'a Device,
        language: &'a str,
        known: &'a mut Keyboards,
    ) -> HostTask<'a, ()> {
        Box::pin(async {
            self.inner.check_summary()?;
            let (node, helpers) = self.inner.simulator_tools().await?;
            let ssh: Arc<dyn HubCommands> = self.inner.ssh.clone();
            Simulator::new(&*self.inner.ssh, &node, &helpers, &device.id)
                .switch_keyboard_language(&self.inner.languages, &ssh, language, known)
                .await
        })
    }

    fn shutdown<'a>(&'a self, id: &'a str, platform: DevicePlatform) -> HostTask<'a, ()> {
        Box::pin(async move { self.inner.operations().await?.shutdown(id, platform).await })
    }

    fn screenshot<'a>(&'a self, device: &'a Device) -> HostTask<'a, Bytes> {
        Box::pin(async { self.inner.operations().await?.screenshot(device).await })
    }

    fn agent_binding<'a>(&'a self, device_id: &'a str) -> HostTask<'a, Option<Binding>> {
        Box::pin(self.inner.bind_agent(device_id))
    }

    fn release<'a>(&'a self, claim: &'a Session) -> HostTask<'a, ()> {
        Box::pin(async {
            self.inner.operations().await?;
            let agent = self.inner.agent.lock().await;
            if let Some(forward) = agent.as_ref() {
                release(&self.inner.agent_http, &forward.endpoint, claim).await?;
            }
            Ok(())
        })
    }

    fn stop_agent(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.inner.stop_agent())
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.inner.stop())
    }
}

fn discovery(platforms: &[PlatformAvailability]) -> Discovery {
    let available = |platform| {
        platforms
            .iter()
            .any(|entry| entry.platform == platform && entry.available)
    };
    let android = available(DevicePlatform::Android);
    Discovery {
        ios: available(DevicePlatform::Ios),
        android,
        avds: android,
    }
}

fn result_line<T: serde::de::DeserializeOwned>(output: &str) -> Option<T> {
    serde_json::from_str(
        output
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())?,
    )
    .ok()
}

#[cfg(test)]
mod tests;
