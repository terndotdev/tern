use std::sync::Arc;

use serde::Serialize;
use serde_json::{Value, json};
use tern_protocol::device::DevicePlatform;
use tokio::sync::{broadcast, watch};

use crate::host::{HostKind, HostSummary};

pub const LOCAL_HOST_ID: &str = tern_protocol::device::LOCAL_HOST_ID;
pub const HUB_BASE_PATH: &str = "/api/device-hub";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub platform: DevicePlatform,
    pub name: String,
    pub version: String,
    pub booted: bool,
    pub physical: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListedDevice {
    pub host_id: String,
    #[serde(flatten)]
    pub device: Device,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub thread_id: String,
    pub host_id: String,
    pub device_id: String,
    pub platform: DevicePlatform,
    pub opened_at: String,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HostStatus {
    #[default]
    Disabled,
    Idle,
    Installing,
    Starting,
    Ready,
    Failed,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostStatusEntry {
    pub status: HostStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub android_discovery_incomplete: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub incomplete_platforms: Vec<DevicePlatform>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BootingDevice {
    pub thread_id: String,
    #[serde(flatten)]
    pub device: ListedDevice,
}

#[derive(Clone, Default)]
pub(crate) struct State {
    pub hosts: Vec<HostSummary>,
    pub host_status: HostStatus,
    pub host_status_detail: Option<Option<String>>,
    pub host_statuses: std::collections::BTreeMap<String, HostStatusEntry>,
    pub devices: Vec<ListedDevice>,
    pub sessions: Vec<Session>,
    pub booting_devices: Option<Vec<BootingDevice>>,
    pub onboarding_completed: bool,
    pub agent_access_enabled: bool,
    pub revision: u64,
}

enum SnapshotAudience {
    Client,
    Agent,
}

impl State {
    fn wire(&self, audience: SnapshotAudience) -> Value {
        let mut hosts = Vec::new();
        let mut eas_hosts = Vec::new();
        let mut simlock_hosts = Vec::new();
        for host in &self.hosts {
            match host.kind {
                HostKind::Local | HostKind::Ssh => hosts.push(host),
                HostKind::Eas => eas_hosts.push(host),
                HostKind::Simlock => simlock_hosts.push(host),
            }
        }
        // Agents use a single host lookup list. Client snapshots keep the groups separate.
        if matches!(audience, SnapshotAudience::Agent) {
            hosts.extend_from_slice(&eas_hosts);
            hosts.extend_from_slice(&simlock_hosts);
        }
        let mut value = json!({
            "supportsHostRetry": true,
            "supportsToolUpdate": true,
            "supportsToolInspection": true,
            "supportsEasHosts": true,
            "supportsSimlockHosts": true,
            "hostStatus": self.host_status,
            "hostStatuses": self.host_statuses,
            "hosts": hosts,
            "easHosts": eas_hosts,
            "simlockHosts": simlock_hosts,
            "devices": self.devices,
            "sessions": self.sessions,
            "onboardingCompleted": self.onboarding_completed,
            "agentAccessEnabled": self.agent_access_enabled,
            "hubBasePath": HUB_BASE_PATH,
            "revision": self.revision,
        });
        if let Some(detail) = &self.host_status_detail {
            value["hostStatusDetail"] = json!(detail);
        }
        if let Some(booting) = &self.booting_devices {
            value["bootingDevices"] = json!(booting);
        }
        value
    }
}

/// One writer commits each revision and queues its frame under the same lock. A very slow
/// client resumes from a complete snapshot when it falls behind the bounded queue.
pub(crate) struct StateFeed {
    snapshot: watch::Sender<State>,
    changes: broadcast::Sender<Arc<Value>>,
}

impl StateFeed {
    pub fn new(state: State) -> Self {
        Self {
            snapshot: watch::channel(state).0,
            changes: broadcast::channel(64).0,
        }
    }

    pub fn snapshot(&self) -> State {
        self.snapshot.borrow().clone()
    }

    pub fn wire(&self) -> Value {
        self.snapshot.borrow().wire(SnapshotAudience::Client)
    }

    pub fn agent_wire(&self) -> Value {
        self.snapshot.borrow().wire(SnapshotAudience::Agent)
    }

    pub fn publish(&self, update: impl FnOnce(&mut State)) {
        self.publish_if(|state| {
            update(state);
            true
        });
    }

    pub fn publish_if(&self, update: impl FnOnce(&mut State) -> bool) {
        self.snapshot.send_if_modified(|state| {
            if !update(state) {
                return false;
            }
            state.revision += 1;
            if self.changes.receiver_count() > 0 {
                let _ = self
                    .changes
                    .send(Arc::new(state.wire(SnapshotAudience::Client)));
            }
            true
        });
    }

    pub fn subscribe(&self) -> (Value, Subscription) {
        let state = self.snapshot.borrow();
        let changes = self.changes.subscribe();
        let initial = state.wire(SnapshotAudience::Client);
        let subscription = Subscription {
            changes,
            snapshot: self.snapshot.subscribe(),
            revision: state.revision,
        };
        (initial, subscription)
    }
}

pub struct Subscription {
    changes: broadcast::Receiver<Arc<Value>>,
    snapshot: watch::Receiver<State>,
    revision: u64,
}

impl Subscription {
    pub async fn next(&mut self) -> Option<Arc<Value>> {
        loop {
            let item = match self.changes.recv().await {
                Ok(item) => item,
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    Arc::new(self.snapshot.borrow().wire(SnapshotAudience::Client))
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            };
            let revision = item["revision"]
                .as_u64()
                .expect("every state has a revision");
            if revision > self.revision {
                self.revision = revision;
                return Some(item);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_snapshots_have_the_same_wire_fields() {
        let feed = StateFeed::new(State::default());
        let expected = json!({
            "supportsHostRetry": true,
            "supportsToolUpdate": true,
            "supportsToolInspection": true,
            "supportsEasHosts": true,
            "supportsSimlockHosts": true,
            "hostStatus": "disabled",
            "hostStatuses": {},
            "hosts": [],
            "easHosts": [],
            "simlockHosts": [],
            "devices": [],
            "sessions": [],
            "onboardingCompleted": false,
            "agentAccessEnabled": false,
            "hubBasePath": "/api/device-hub",
            "revision": 0,
        });
        assert_eq!(feed.wire(), expected);
        assert_eq!(feed.agent_wire(), expected);
    }

    #[test]
    fn mixed_agent_snapshot_keeps_group_order_and_separate_groups() {
        let host = |id: &str, kind| HostSummary {
            id: id.into(),
            kind,
            label: id.into(),
            platforms: Vec::new(),
            hub_installed: true,
            agent_device_installed: false,
            tools: None,
            tool_inspection_error: None,
        };
        let ssh = host("ssh-2", HostKind::Ssh);
        let local = host("local", HostKind::Local);
        let eas_first = host("eas-2", HostKind::Eas);
        let eas_second = host("eas-1", HostKind::Eas);
        let simlock_first = host("simlock-2", HostKind::Simlock);
        let simlock_second = host("simlock-1", HostKind::Simlock);
        let feed = StateFeed::new(State {
            hosts: vec![
                simlock_first.clone(),
                ssh.clone(),
                eas_first.clone(),
                local.clone(),
                simlock_second.clone(),
                eas_second.clone(),
            ],
            host_status_detail: Some(None),
            booting_devices: Some(Vec::new()),
            revision: 7,
            ..State::default()
        });

        let mut expected = feed.wire();
        assert_eq!(expected["hosts"], json!([ssh, local]));
        assert_eq!(expected["easHosts"], json!([eas_first, eas_second]));
        assert_eq!(
            expected["simlockHosts"],
            json!([simlock_first, simlock_second])
        );
        assert_eq!(expected.get("hostStatusDetail"), Some(&Value::Null));
        assert_eq!(expected["bootingDevices"], json!([]));
        assert_eq!(expected["revision"], 7);

        expected["hosts"] = json!([
            ssh,
            local,
            eas_first,
            eas_second,
            simlock_first,
            simlock_second
        ]);
        assert_eq!(feed.agent_wire(), expected);
    }
}
