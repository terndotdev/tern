use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Mutex;

use super::android::AndroidSdk;
use crate::agent::{Cli, Endpoint, release, run_cli};
use crate::cloud::Http;
use crate::host::HostResult;
use crate::process::Processes;
use crate::{AgentBinding, Session};

pub(super) struct Agent {
    cli: Cli,
    cwd: PathBuf,
    state_dir: PathBuf,
    active: Mutex<Option<(Endpoint, PathBuf, PathBuf)>>,
    http: Http,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    http_port: u16,
    token: String,
    version: Option<String>,
}

impl Agent {
    pub fn new(base: &Path, processes: Processes) -> Self {
        let base = std::path::absolute(base).unwrap_or_else(|_| base.to_owned());
        Self {
            cwd: processes.cwd.clone(),
            cli: Cli::new(&base, processes),
            state_dir: base.join("userdata/device/agent-device"),
            active: Mutex::default(),
            http: Http::default(),
        }
    }

    fn registration(&self) -> Option<(Endpoint, Option<String>)> {
        let bytes = std::fs::read(self.state_dir.join("daemon.json")).ok()?;
        let record: Record = serde_json::from_slice(&bytes).ok()?;
        if record.http_port == 0 {
            return None;
        }
        let endpoint = Endpoint::new(
            &format!("http://127.0.0.1:{}", record.http_port),
            &record.token,
            false,
        )?;
        Some((endpoint, record.version))
    }

    pub async fn bind(&self, id: &str) -> HostResult<Option<AgentBinding>> {
        let mut active = self.active.lock().await;
        if let Some((endpoint, _, _)) = active.as_ref()
            && endpoint.healthy(&self.http).await
        {
            return Ok(Some(AgentBinding::host(endpoint.clone(), id.into())));
        }
        let (node, entry) = self.cli.ensure().await?;
        let error = || super::hub_error("Could not start the local agent-device daemon.");
        // The daemon runs adb and the emulator itself, so it gets the SDK the hub found, which
        // may be one only tern knows of, such as Homebrew's.
        let environment = self.cli.environment(&self.cwd);
        let mut processes = AndroidSdk::discover(&environment).process_env(&environment);
        processes.env.extend([
            (
                "AGENT_DEVICE_STATE_DIR".into(),
                self.state_dir.clone().into_os_string(),
            ),
            ("AGENT_DEVICE_DAEMON_SERVER_MODE".into(), "http".into()),
        ]);
        let mut endpoint = None;
        if let Some((registered, version)) = self.registration()
            && version
                .as_deref()
                .is_none_or(|version| version == super::tools::AGENT_VERSION)
            && registered.healthy(&self.http).await
        {
            endpoint = Some(registered);
        }
        if endpoint.is_none() {
            // Listing devices can fail after it started a healthy daemon.
            // Only a compatible registration that answers /health proves readiness.
            let _ = run_cli(
                &processes,
                &node,
                &[
                    entry.as_os_str(),
                    OsStr::new("devices"),
                    OsStr::new("--json"),
                ],
                Duration::from_secs(30),
            )
            .await;
            if let Some((registered, version)) = self.registration()
                && version
                    .as_deref()
                    .is_none_or(|version| version == super::tools::AGENT_VERSION)
                && registered.healthy(&self.http).await
            {
                endpoint = Some(registered);
            }
        }
        let endpoint = endpoint.ok_or_else(error)?;
        *active = Some((endpoint.clone(), node, entry));
        Ok(Some(AgentBinding::host(endpoint, id.into())))
    }

    pub async fn release(&self, claim: &Session) -> Result<(), Value> {
        let active = self.active.lock().await;
        if let Some((endpoint, _, _)) = active.as_ref() {
            release(&self.http, endpoint, claim).await?;
        }
        Ok(())
    }

    pub async fn stop(&self) {
        let mut active = self.active.lock().await;
        if let Some((_, node, entry)) = active.take() {
            let args = [
                entry.as_os_str(),
                OsStr::new("daemon"),
                OsStr::new("stop"),
                OsStr::new("--state-dir"),
                self.state_dir.as_os_str(),
            ];
            let _ = run_cli(
                &self.cli.environment(&self.cwd),
                &node,
                &args,
                Duration::from_secs(10),
            )
            .await;
        }
    }
}
