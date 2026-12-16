//! Reconciles saved remote hosts and keeps unchanged connections and claims.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use futures_util::{StreamExt, stream};
use ring::digest::{SHA256, digest};
use serde_json::Value;

use crate::agent::Cli;
use crate::cloud::{eas, simlock};
use crate::host::{DeviceHost, HostResult};
use crate::process::Processes;
use crate::ssh::command::{Config as SshConfig, Ssh};
use crate::ssh::{SshHost, local_target};
use crate::state::StateFeed;
use crate::{HostEntry, update_status};

pub(crate) struct Registry {
    pub state_dir: PathBuf,
    pub cli: Cli,
    pub shutdown: tokio::sync::watch::Sender<bool>,
    processes: Processes,
    hosts: RwLock<Hosts>,
}

#[derive(Default)]
struct Hosts {
    configured: Vec<Config>,
    live: Vec<Registered>,
}

#[derive(Clone)]
struct Registered {
    config: Config,
    host: Remote,
    present: Arc<AtomicBool>,
}

#[derive(Clone)]
enum Remote {
    Ssh(Arc<SshHost>),
    Cloud(Arc<dyn DeviceHost>),
}

impl Remote {
    fn device(&self) -> Arc<dyn DeviceHost> {
        match self {
            Self::Ssh(host) => host.clone(),
            Self::Cloud(host) => host.clone(),
        }
    }

    fn entry(&self) -> HostEntry {
        let host = self.device();
        (host.summary(), host)
    }

    fn ssh(&self) -> Option<&Arc<SshHost>> {
        match self {
            Self::Ssh(host) => Some(host),
            Self::Cloud(_) => None,
        }
    }
}

#[derive(Clone, PartialEq)]
enum Config {
    Ssh(SshConfig),
    Eas(eas::Config),
    Simlock(simlock::Config),
}

impl Config {
    fn id(&self) -> &str {
        match self {
            Self::Ssh(config) => &config.id,
            Self::Eas(config) => &config.id,
            Self::Simlock(config) => &config.id,
        }
    }

    fn collect(settings: &Value) -> impl Iterator<Item = Self> {
        let hosts = |key: &str| settings[key].as_array().into_iter().flatten().cloned();
        let ssh = hosts("deviceHosts").filter_map(|value| {
            if value.get("kind").is_some_and(|kind| kind != "ssh") {
                return None;
            }
            serde_json::from_value::<SshConfig>(value)
                .ok()?
                .validate()
                .map(Self::Ssh)
        });
        let eas = hosts("easDeviceHosts").filter_map(|value| {
            if value["kind"] != "eas" {
                return None;
            }
            serde_json::from_value::<eas::Config>(value)
                .ok()?
                .with_secret_providers(&settings["secretProviders"])
                .validate()
                .map(Self::Eas)
        });
        let simlock = hosts("simlockDeviceHosts").filter_map(|value| {
            if settings["simlockDeviceHostsEnabled"] != true || value["kind"] != "simlock" {
                return None;
            }
            serde_json::from_value::<simlock::Config>(value)
                .ok()?
                .with_secret_providers(&settings["secretProviders"])
                .validate()
                .map(Self::Simlock)
        });
        ssh.chain(eas).chain(simlock)
    }
}

fn unavailable(id: &str) -> Value {
    serde_json::json!({
        "_tag": "DeviceHostUnavailableError", "hostId": id,
        "reason": "The remote host registry was interrupted. Restart tern and retry.",
    })
}

impl Registry {
    pub fn new(base: &Path, processes: Processes) -> Self {
        let base = std::path::absolute(base).unwrap_or_else(|_| base.to_owned());
        Self {
            cli: Cli::new(&base, processes.clone()),
            shutdown: tokio::sync::watch::channel(false).0,
            state_dir: base.join("userdata"),
            processes,
            hosts: RwLock::default(),
        }
    }

    pub fn entries(&self) -> HostResult<Vec<HostEntry>> {
        Ok(self
            .hosts
            .read()
            .map_err(|_| unavailable(crate::LOCAL_HOST_ID))?
            .live
            .iter()
            .map(|entry| entry.host.entry())
            .collect())
    }

    fn remote(&self, id: &str) -> HostResult<Option<Remote>> {
        let hosts = self.hosts.read().map_err(|_| unavailable(id))?;
        Ok(hosts
            .live
            .iter()
            .find(|entry| entry.config.id() == id)
            .map(|entry| entry.host.clone()))
    }

    pub fn ssh(&self, id: &str) -> HostResult<Option<Arc<SshHost>>> {
        Ok(self.remote(id)?.and_then(|host| host.ssh().cloned()))
    }

    pub fn get(&self, id: &str) -> HostResult<Option<HostEntry>> {
        Ok(self.remote(id)?.map(|host| host.entry()))
    }

    pub async fn reconcile(
        &self,
        state: &Arc<StateFeed>,
        settings: &Value,
        fixed: &[HostEntry],
    ) -> HostResult<()> {
        let mut used: BTreeSet<_> = fixed
            .iter()
            .map(|(summary, _)| summary.id.clone())
            .collect();
        let configured: Vec<_> = Config::collect(settings)
            .filter(|config| used.insert(config.id().to_owned()))
            .collect();

        let existing = {
            let hosts = self
                .hosts
                .read()
                .map_err(|_| unavailable(crate::LOCAL_HOST_ID))?;
            if hosts.configured == configured {
                return Ok(());
            }
            hosts.live.clone()
        };

        let live = stream::iter(configured.iter().cloned())
            .map(|config| {
                let existing = &existing;
                async move {
                    if let Some(entry) = existing.iter().find(|entry| entry.config == config) {
                        return Some(entry.clone());
                    }
                    let present = Arc::new(AtomicBool::new(true));
                    let host = match &config {
                        Config::Ssh(config) => {
                            let ssh = Ssh::new(
                                config.clone(),
                                self.processes.clone(),
                                owner(&self.state_dir, &config.id),
                            );
                            if local_target::is_local(&ssh).await {
                                return None;
                            }
                            let present = present.clone();
                            let state = Arc::downgrade(state);
                            let id = config.id.clone();
                            Remote::Ssh(Arc::new(SshHost::new(
                                ssh,
                                Arc::new(move |status, detail| {
                                    if let Some(state) = state.upgrade() {
                                        state.publish_if(|state| {
                                            if !present.load(Ordering::Acquire) {
                                                return false;
                                            }
                                            update_status(state, &id, status, detail);
                                            true
                                        });
                                    }
                                }),
                            )))
                        }
                        Config::Eas(config) => Remote::Cloud(Arc::new(eas::EasHost::new(
                            config.clone(),
                            &self.state_dir,
                            self.processes.clone(),
                            self.shutdown.subscribe(),
                        ))),
                        Config::Simlock(config) => {
                            Remote::Cloud(Arc::new(simlock::SimlockHost::new(
                                config.clone(),
                                &self.state_dir,
                                self.processes.clone(),
                                self.cli.clone(),
                                self.shutdown.subscribe(),
                            )))
                        }
                    };
                    Some(Registered {
                        config,
                        host,
                        present,
                    })
                }
            })
            .buffered(4)
            .filter_map(std::future::ready)
            .collect::<Vec<_>>()
            .await;

        let mut removed = Vec::new();
        let same: BTreeSet<_> = existing
            .into_iter()
            .filter_map(|old| {
                if live
                    .iter()
                    .any(|entry| Arc::ptr_eq(&entry.present, &old.present))
                {
                    return Some(old.config.id().to_owned());
                }

                removed.push(old);
                None
            })
            .collect();

        let next_summaries = fixed
            .iter()
            .map(|(summary, _)| (summary.clone(), false))
            .chain(live.iter().map(|entry| {
                let summary = entry.host.device().summary();
                match entry.host.ssh().and_then(|ssh| ssh.failed_summary()) {
                    Some(failed) => (failed, true),
                    None => (summary, false),
                }
            }))
            .collect::<Vec<_>>();
        {
            let mut hosts = self
                .hosts
                .write()
                .map_err(|_| unavailable(crate::LOCAL_HOST_ID))?;
            for old in &removed {
                old.present.store(false, Ordering::Release);
            }
            *hosts = Hosts { configured, live };
        }

        state.publish(|state| {
            let known =
                |id: &str| same.contains(id) || fixed.iter().any(|(entry, _)| entry.id == id);
            state.host_statuses.retain(|host, _| known(host));
            state.devices.retain(|device| known(&device.host_id));
            state.sessions.retain(|session| known(&session.host_id));
            if let Some(booting) = &mut state.booting_devices {
                booting.retain(|entry| known(&entry.device.host_id));
            }
            // Preserve the more recent inspected metadata of fixed hosts.
            let mut summaries = Vec::with_capacity(next_summaries.len());
            for (mut summary, failed) in next_summaries {
                if failed {
                    update_status(
                        state,
                        &summary.id,
                        crate::HostStatus::Failed,
                        summary.tool_inspection_error.clone(),
                    );
                } else if let Some(current) = state
                    .hosts
                    .iter()
                    .find(|current| current.id == summary.id && known(&current.id))
                {
                    summary = current.clone();
                }
                summaries.push(summary);
            }
            state.hosts = summaries;
        });
        stream::iter(removed)
            .for_each_concurrent(4, |entry| async move { entry.host.device().stop().await })
            .await;
        Ok(())
    }
}

fn owner(state_dir: &Path, id: &str) -> String {
    use std::fmt::Write;
    let directory = state_dir.to_string_lossy();
    let environment = std::fs::read_to_string(state_dir.join("environment-id"))
        .unwrap_or_else(|_| directory.to_string());
    let hash = digest(
        &SHA256,
        format!("{environment}\0{directory}\0{id}").as_bytes(),
    );
    let mut value = String::with_capacity(24);
    for byte in &hash.as_ref()[..12] {
        let _ = write!(value, "{byte:02x}");
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceService, Request, Settings};
    use tern_server_wire::Answer;

    #[tokio::test]
    async fn interrupted_registry_fails_queued_callers_without_publishing() {
        let temp = tempfile::tempdir().unwrap();
        let mut service = DeviceService::new(Settings::open(temp.path().join("settings.json")), []);
        service.registry = Some(Registry::new(temp.path(), Processes::new(temp.path())));
        let service = Arc::new(service);
        let before = service.state.wire();
        let guard = service.lifecycle.lock().await;
        let mut calls = Vec::new();
        for _ in 0..2 {
            let service = service.clone();
            calls.push(tokio::spawn(async move {
                service
                    .call(
                        Request::decode("device.list", Some(serde_json::json!({}))).unwrap(),
                        None,
                    )
                    .await
            }));
        }
        let registry = service.registry.as_ref().unwrap();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _hosts = registry.hosts.write().unwrap();
            panic!("interrupted reconciliation");
        }));
        drop(guard);
        for task in calls {
            let answer = tokio::time::timeout(std::time::Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap();
            assert!(
                matches!(answer, Answer::Exit(Err(ref error)) if error["reason"].as_str().unwrap().contains("Restart"))
            );
        }
        assert!(service.host("remote").is_err());
        assert_eq!(service.state.wire(), before);
    }
}
