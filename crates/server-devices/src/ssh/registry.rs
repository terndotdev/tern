//! Reconciles saved SSH hosts and keeps unchanged connections and claims.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use futures_util::{StreamExt, stream};
use ring::digest::{SHA256, digest};
use serde_json::Value;

use super::command::{Config, Ssh};
use super::{SshHost, local_target};
use crate::host::DeviceHost;
use crate::process::Processes;
use crate::state::StateFeed;
use crate::{HostEntry, update_status};

pub(crate) struct Registry {
    state_dir: PathBuf,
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
    host: Arc<SshHost>,
    present: Arc<AtomicBool>,
}

impl Registry {
    pub fn new(base: &Path, cwd: &Path) -> Self {
        let base = std::path::absolute(base).unwrap_or_else(|_| base.to_owned());
        Self {
            state_dir: base.join("userdata"),
            processes: Processes::new(cwd),
            hosts: RwLock::default(),
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn fake_processes(mut self, processes: Processes) -> Self {
        self.processes = processes;
        self
    }

    pub fn entries(&self) -> Vec<HostEntry> {
        self.hosts
            .read()
            .expect("SSH registry")
            .live
            .iter()
            .map(|entry| {
                (
                    entry.host.summary(),
                    entry.host.clone() as Arc<dyn DeviceHost>,
                )
            })
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<HostEntry> {
        let hosts = self.hosts.read().expect("SSH registry");
        let entry = hosts.live.iter().find(|entry| entry.config.id == id)?;
        Some((entry.host.summary(), entry.host.clone()))
    }

    pub async fn reconcile(&self, state: &Arc<StateFeed>, settings: &Value, fixed: &[HostEntry]) {
        let mut used: BTreeSet<_> = fixed
            .iter()
            .map(|(summary, _)| summary.id.clone())
            .collect();
        let configured: Vec<_> = settings["deviceHosts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|value| value.get("kind").is_none_or(|kind| kind == "ssh"))
            .filter_map(|value| {
                serde_json::from_value::<Config>(value.clone())
                    .ok()?
                    .validate()
            })
            .filter(|config| used.insert(config.id.clone()))
            .collect();

        let existing = {
            let hosts = self.hosts.read().expect("SSH registry");
            if hosts.configured == configured {
                return;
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
                    let ssh = Ssh::new(
                        config.clone(),
                        self.processes.clone(),
                        owner(&self.state_dir, &config.id),
                    );
                    if local_target::is_local(&ssh).await {
                        return None;
                    }
                    let present = Arc::new(AtomicBool::new(true));
                    let host = SshHost::new(ssh, {
                        let present = present.clone();
                        let state = Arc::downgrade(state);
                        let id = config.id.clone();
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
                        })
                    });
                    Some(Registered {
                        config,
                        host: Arc::new(host),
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
                if live.iter().any(|entry| Arc::ptr_eq(&entry.host, &old.host)) {
                    return Some(old.config.id.clone());
                }
                old.present.store(false, Ordering::Release);
                removed.push(old);
                None
            })
            .collect();

        let next_summaries = fixed
            .iter()
            .map(|(summary, _)| summary.clone())
            .chain(live.iter().map(|entry| entry.host.summary()))
            .collect::<Vec<_>>();
        *self.hosts.write().expect("SSH registry") = Hosts { configured, live };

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
            let mut summaries = next_summaries;
            for summary in &mut summaries {
                if let Some(current) = state
                    .hosts
                    .iter()
                    .find(|current| current.id == summary.id && known(&current.id))
                {
                    *summary = current.clone();
                }
            }
            state.hosts = summaries;
        });
        stream::iter(removed)
            .for_each_concurrent(4, |entry| async move { entry.host.stop().await })
            .await;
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
