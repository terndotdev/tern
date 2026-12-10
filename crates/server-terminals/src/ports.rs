//! Local server port discovery and process-group stopping.
//!
//! Ported from `upstream/apps/server/src/preview/PortScanner.ts`.

mod probe;
mod scan;
mod stop;
#[cfg(test)]
mod tests;

pub use probe::normalize_configured_urls;
pub use scan::parse_port_from_lsof_name;
pub use stop::{ProcessTableRow, stoppable_process_group};

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, mpsc};

use crate::util::{LockExt, now_iso};

use self::probe::{WebProbeCacheEntry, project_web_probe_snapshot};
use self::scan::AgentListener;

const PS_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalOwner {
    pub thread_id: String,
    pub terminal_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentOwner {
    pub thread_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredLocalServer {
    pub host: String,
    pub port: u16,
    pub url: String,
    pub process_name: Option<String>,
    pub pid: Option<u32>,
    pub terminal: Option<TerminalOwner>,
    pub agent: Option<AgentOwner>,
}

impl DiscoveredLocalServer {
    pub fn is_owned(&self) -> bool {
        self.terminal.is_some() || self.agent.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredLocalServerList {
    pub servers: Vec<DiscoveredLocalServer>,
    pub scanned_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configured_url_probing: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopLocalServerError {
    NotFound,
    SharedGroup,
    Unsupported,
    SignalFailed(String),
}

impl StopLocalServerError {
    pub fn to_wire_json(&self) -> Value {
        let (reason, message) = match self {
            Self::NotFound => ("not-found", "This server is no longer running."),
            Self::SharedGroup => (
                "shared-group",
                "This server shares a process group with T3 Code, an agent, or a terminal shell, so it can't be stopped on its own.",
            ),
            Self::Unsupported => (
                "unsupported",
                "Stopping servers is not supported on this environment's platform.",
            ),
            Self::SignalFailed(_) => (
                "signal-failed",
                "The server's processes could not be signaled.",
            ),
        };
        json!({
            "_tag": "PreviewStopLocalServerError",
            "reason": reason,
            "message": message,
        })
    }
}

#[derive(Clone, Debug)]
struct TerminalRegistration {
    owner: TerminalOwner,
    process_ids: HashSet<u32>,
}

struct ListenerEntry {
    configured_urls: Vec<String>,
    last_snapshot: Vec<DiscoveredLocalServer>,
    sender: mpsc::UnboundedSender<DiscoveredLocalServerList>,
}

pub struct PortSubscription {
    pub initial: DiscoveredLocalServerList,
    pub updates: mpsc::UnboundedReceiver<DiscoveredLocalServerList>,
    id: u64,
    discovery: Arc<PortDiscovery>,
}

impl Drop for PortSubscription {
    fn drop(&mut self) {
        self.discovery.release_subscription(self.id);
    }
}

/// Holds one discovery retain count until a `PortSubscription` takes it over.
struct RetainGuard {
    discovery: Arc<PortDiscovery>,
    armed: bool,
}

impl Drop for RetainGuard {
    fn drop(&mut self) {
        if self.armed {
            self.discovery.release_retain();
        }
    }
}

pub struct PortDiscovery {
    listener_discovery: bool,
    terminal_processes: Mutex<HashMap<String, TerminalRegistration>>,
    listeners: Mutex<HashMap<u64, ListenerEntry>>,
    next_listener_id: AtomicU64,
    retain_count: AtomicUsize,
    running_agents: AtomicUsize,
    agent_scan_pending: AtomicBool,
    lsof_missing: AtomicBool,
    web_probe_cache: Mutex<HashMap<String, WebProbeCacheEntry>>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    socket_owners: Mutex<HashMap<String, (u32, Option<String>)>>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    socket_owner_misses: Mutex<HashMap<String, usize>>,
    agent_threads: Mutex<HashMap<u32, Option<AgentListener>>>,
    scan_lock: AsyncMutex<()>,
    poll_started: AtomicBool,
}

pub struct AgentGuard {
    discovery: Arc<PortDiscovery>,
}

impl Drop for AgentGuard {
    fn drop(&mut self) {
        self.discovery.running_agents.fetch_sub(1, Ordering::SeqCst);
        self.discovery
            .agent_scan_pending
            .store(true, Ordering::SeqCst);
    }
}

impl PortDiscovery {
    pub fn new() -> Arc<Self> {
        let listener_discovery = std::env::var("T3CODE_PORT_DISCOVERY").as_deref() != Ok("0");
        Arc::new(Self {
            listener_discovery,
            terminal_processes: Mutex::default(),
            listeners: Mutex::default(),
            next_listener_id: AtomicU64::new(1),
            retain_count: AtomicUsize::new(0),
            running_agents: AtomicUsize::new(0),
            agent_scan_pending: AtomicBool::new(true),
            lsof_missing: AtomicBool::new(false),
            web_probe_cache: Mutex::default(),
            socket_owners: Mutex::default(),
            socket_owner_misses: Mutex::default(),
            agent_threads: Mutex::default(),
            scan_lock: AsyncMutex::new(()),
            poll_started: AtomicBool::new(false),
        })
    }

    pub fn track_agent(self: &Arc<Self>) -> AgentGuard {
        self.running_agents.fetch_add(1, Ordering::SeqCst);
        AgentGuard {
            discovery: self.clone(),
        }
    }

    pub fn register_terminal_processes(
        &self,
        thread_id: &str,
        terminal_id: &str,
        process_ids: &[u32],
    ) {
        let key = format!("{thread_id}\0{terminal_id}");
        let pids: HashSet<u32> = process_ids.iter().copied().filter(|&p| p > 0).collect();
        let mut map = self.terminal_processes.lock_unpoisoned();
        if pids.is_empty() {
            map.remove(&key);
        } else {
            map.insert(
                key,
                TerminalRegistration {
                    owner: TerminalOwner {
                        thread_id: thread_id.to_owned(),
                        terminal_id: terminal_id.to_owned(),
                    },
                    process_ids: pids,
                },
            );
        }
    }

    pub fn unregister_terminal(&self, thread_id: &str, terminal_id: &str) {
        let key = format!("{thread_id}\0{terminal_id}");
        self.terminal_processes.lock_unpoisoned().remove(&key);
    }

    pub async fn scan(self: &Arc<Self>, configured_urls: &[String]) -> Vec<DiscoveredLocalServer> {
        let normalized = normalize_configured_urls(configured_urls);
        let _guard = self.scan_lock.lock().await;
        let snapshot = self.scan_unlocked(&normalized).await;
        project_web_probe_snapshot(&snapshot, &normalized)
    }

    pub async fn subscribe(self: &Arc<Self>, configured_urls: Vec<String>) -> PortSubscription {
        self.ensure_poll_loop();
        let normalized = normalize_configured_urls(&configured_urls);
        let was_idle = self.retain_count.fetch_add(1, Ordering::SeqCst) == 0;
        // Own the retain count from here on: if the caller cancels this future during either
        // scan below, dropping the guard releases the count instead of leaking it forever.
        let mut retain = RetainGuard {
            discovery: self.clone(),
            armed: true,
        };
        if was_idle {
            self.poll_tick().await;
        }
        let servers = self.scan(&normalized).await;
        let initial = DiscoveredLocalServerList {
            servers: servers.clone(),
            scanned_at: now_iso(),
            configured_url_probing: Some(true),
        };
        let (sender, updates) = mpsc::unbounded_channel();
        let id = self.next_listener_id.fetch_add(1, Ordering::Relaxed);
        self.listeners.lock_unpoisoned().insert(
            id,
            ListenerEntry {
                configured_urls: normalized,
                last_snapshot: servers,
                sender,
            },
        );
        // `PortSubscription` now owns the count and releases it on drop.
        retain.armed = false;
        PortSubscription {
            initial,
            updates,
            id,
            discovery: self.clone(),
        }
    }

    fn release_subscription(&self, id: u64) {
        self.listeners.lock_unpoisoned().remove(&id);
        self.release_retain();
    }

    fn release_retain(&self) {
        let prev = self.retain_count.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            self.socket_owners.lock_unpoisoned().clear();
            self.socket_owner_misses.lock_unpoisoned().clear();
            let mut threads = self.agent_threads.lock_unpoisoned();
            if threads.values().any(Option::is_some) {
                self.agent_scan_pending.store(true, Ordering::SeqCst);
            }
            threads.clear();
        }
    }

    fn ensure_poll_loop(self: &Arc<Self>) {
        if self.poll_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let discovery = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(POLL_INTERVAL).await;
                let Some(discovery) = discovery.upgrade() else {
                    return;
                };
                if discovery.retain_count.load(Ordering::SeqCst) > 0 {
                    discovery.poll_tick().await;
                }
            }
        });
    }

    async fn poll_tick(self: &Arc<Self>) {
        let configured_urls: Vec<String> = {
            let listeners = self.listeners.lock_unpoisoned();
            let mut urls = HashSet::new();
            for entry in listeners.values() {
                for url in &entry.configured_urls {
                    urls.insert(url.clone());
                }
            }
            urls.into_iter().collect()
        };
        let snapshot = {
            let _guard = self.scan_lock.lock().await;
            self.scan_unlocked(&configured_urls).await
        };
        let scanned_at = now_iso();
        let mut listeners = self.listeners.lock_unpoisoned();
        for entry in listeners.values_mut() {
            let next = project_web_probe_snapshot(&snapshot, &entry.configured_urls);
            if entry.last_snapshot == next {
                continue;
            }
            entry.last_snapshot = next.clone();
            let _ = entry.sender.send(DiscoveredLocalServerList {
                servers: next,
                scanned_at: scanned_at.clone(),
                configured_url_probing: Some(true),
            });
        }
    }
}
