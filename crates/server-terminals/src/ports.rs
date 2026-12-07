//! Local server port discovery and process-group stopping.
//!
//! Ported from `upstream/apps/server/src/preview/PortScanner.ts`.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use http_body_util::Empty;
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use url::Url;

use crate::process::AGENT_THREAD_ENV;

const POLL_INTERVAL: Duration = Duration::from_secs(3);
const LSOF_TIMEOUT: Duration = Duration::from_secs(5);
const PS_TIMEOUT: Duration = Duration::from_secs(5);
const WEB_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const WEB_PROBE_CACHE_TTL: Duration = Duration::from_secs(15);
const STOP_GRACE: Duration = Duration::from_secs(3);
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(250);
const MAX_CONFIGURED_URLS: usize = 32;
const MAX_PREVIEW_URL_LEN: usize = 2048;
#[cfg(target_os = "linux")]
const PROC_FD_WALK_LIMIT: usize = 50_000;
#[cfg(target_os = "linux")]
const SOCKET_OWNER_ATTEMPTS: usize = 3;

const LSOF_LOCAL_HOSTS: &[&str] = &[
    "localhost",
    "127.0.0.1",
    "0.0.0.0",
    "::1",
    "*",
    "[::]",
    "[::1]",
];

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

#[derive(Clone, Debug, PartialEq, Eq)]
struct ServerOwner {
    terminal: Option<TerminalOwner>,
    agent: Option<AgentOwner>,
}

impl ServerOwner {
    fn unowned() -> Self {
        Self {
            terminal: None,
            agent: None,
        }
    }
}

#[derive(Clone, Debug)]
struct TerminalRegistration {
    owner: TerminalOwner,
    process_ids: HashSet<u32>,
}

#[derive(Clone, Debug)]
struct WebProbeCacheEntry {
    pid: Option<u32>,
    is_web: bool,
    expires_at: Instant,
}

struct WebProbeSnapshot {
    discovered: Vec<DiscoveredLocalServer>,
    configured: HashMap<String, DiscoveredLocalServer>,
}

struct ListenerEntry {
    configured_urls: Vec<String>,
    last_snapshot: Vec<DiscoveredLocalServer>,
    sender: mpsc::UnboundedSender<DiscoveredLocalServerList>,
}

#[derive(Clone, Debug)]
struct AgentListener {
    thread_id: String,
    is_agent_cli: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ProcessTableRow {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: i32,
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
        let mut map = self
            .terminal_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        self.terminal_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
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
        self.listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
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
        self.listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id);
        self.release_retain();
    }

    fn release_retain(&self) {
        let prev = self.retain_count.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            self.socket_owners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            self.socket_owner_misses
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            let mut threads = self
                .agent_threads
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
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
            let listeners = self
                .listeners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let mut listeners = self
            .listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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

    pub async fn stop_server(
        self: &Arc<Self>,
        pid: u32,
        port: u16,
    ) -> Result<(), StopLocalServerError> {
        {
            let _guard = self.scan_lock.lock().await;
            self.socket_owners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|_, (owner_pid, _)| *owner_pid != pid);
        }
        self.agent_threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&pid);
        self.agent_scan_pending.store(true, Ordering::SeqCst);

        let listed = self
            .scan(&[])
            .await
            .into_iter()
            .any(|server| server.pid == Some(pid) && server.port == port && server.is_owned());
        if !listed {
            return Err(StopLocalServerError::NotFound);
        }

        let table = read_process_table().await?;
        if !table.contains_key(&pid) {
            return Ok(());
        }
        let Some(group) = stoppable_process_group(&table, pid, std::process::id(), None) else {
            return Err(StopLocalServerError::SharedGroup);
        };
        let members: Vec<u32> = table
            .values()
            .filter(|row| row.pgid == group)
            .map(|row| row.pid)
            .collect();

        if !signal_group(group, Signal::SIGTERM)? {
            if self.retain_count.load(Ordering::SeqCst) > 0 {
                self.poll_tick().await;
            }
            return Ok(());
        }
        let deadline = Instant::now() + STOP_GRACE;
        while Instant::now() < deadline {
            tokio::time::sleep(STOP_POLL_INTERVAL).await;
            if let Ok(current) = read_process_table().await {
                let alive = members
                    .iter()
                    .any(|member| current.get(member).is_some_and(|r| r.pgid == group));
                if !alive {
                    if self.retain_count.load(Ordering::SeqCst) > 0 {
                        self.poll_tick().await;
                    }
                    return Ok(());
                }
            }
        }
        let _ = signal_group(group, Signal::SIGKILL)?;
        if self.retain_count.load(Ordering::SeqCst) > 0 {
            self.poll_tick().await;
        }
        Ok(())
    }

    async fn scan_unlocked(&self, configured_urls: &[String]) -> WebProbeSnapshot {
        if !self.listener_discovery {
            return self.probe_web_servers(&[], configured_urls).await;
        }
        let terminal_owners: HashMap<u32, ServerOwner> = {
            let map = self
                .terminal_processes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut owners = HashMap::new();
            for reg in map.values() {
                for &pid in &reg.process_ids {
                    owners.insert(
                        pid,
                        ServerOwner {
                            terminal: Some(reg.owner.clone()),
                            agent: None,
                        },
                    );
                }
            }
            owners
        };
        let cached_agent_active = self
            .agent_threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .any(Option::is_some);
        let agents_possible = self.running_agents.load(Ordering::SeqCst) > 0
            || self.agent_scan_pending.load(Ordering::SeqCst)
            || cached_agent_active;

        if terminal_owners.is_empty() && configured_urls.is_empty() && !agents_possible {
            return WebProbeSnapshot {
                discovered: Vec::new(),
                configured: HashMap::new(),
            };
        }

        #[cfg(target_os = "linux")]
        if let Some(servers) = self
            .scan_proc_listeners(&terminal_owners, agents_possible)
            .await
        {
            return self.probe_web_servers(&servers, configured_urls).await;
        }

        if self.lsof_missing.load(Ordering::SeqCst) {
            return self.probe_web_servers(&[], configured_urls).await;
        }

        let mut cmd = tokio::process::Command::new("lsof");
        cmd.args(["-iTCP", "-sTCP:LISTEN", "-P", "-n", "-F", "pcn"])
            .kill_on_drop(true);
        let output = match tokio::time::timeout(LSOF_TIMEOUT, cmd.output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                self.lsof_missing.store(true, Ordering::SeqCst);
                return self.probe_web_servers(&[], configured_urls).await;
            }
            _ => return self.probe_web_servers(&[], configured_urls).await,
        };
        if output.stdout.len() > 1024 * 1024 {
            return self.probe_web_servers(&[], configured_urls).await;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let pids = lsof_process_ids(&stdout);
        let owners = if agents_possible {
            self.with_agent_owners(terminal_owners, &pids).await
        } else {
            terminal_owners
        };
        let listeners = parse_lsof_output(&stdout, &owners);
        self.probe_web_servers(&listeners, configured_urls).await
    }

    async fn with_agent_owners(
        &self,
        mut terminal_owners: HashMap<u32, ServerOwner>,
        pids: &[u32],
    ) -> HashMap<u32, ServerOwner> {
        self.agent_scan_pending.store(false, Ordering::SeqCst);
        let unowned: Vec<u32> = pids
            .iter()
            .copied()
            .filter(|pid| !terminal_owners.contains_key(pid))
            .collect();
        let threads = self.read_agent_threads(&unowned).await;
        for (pid, listener) in threads {
            if let Some(listener) = listener
                && !listener.is_agent_cli
            {
                terminal_owners.insert(
                    pid,
                    ServerOwner {
                        terminal: None,
                        agent: Some(AgentOwner {
                            thread_id: listener.thread_id,
                        }),
                    },
                );
            }
        }
        terminal_owners
    }

    async fn read_agent_threads(&self, pids: &[u32]) -> HashMap<u32, Option<AgentListener>> {
        let cached = self
            .agent_threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let unread: Vec<u32> = pids
            .iter()
            .copied()
            .filter(|pid| !cached.contains_key(pid))
            .collect();
        let read = if unread.is_empty() {
            HashMap::new()
        } else {
            read_agent_threads_os(&unread, &self.agent_scan_pending).await
        };
        let mut next = HashMap::new();
        for &pid in pids {
            if let Some(val) = cached.get(&pid).or_else(|| read.get(&pid)) {
                next.insert(pid, val.clone());
            }
        }
        *self
            .agent_threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next.clone();
        next
    }

    #[cfg(target_os = "linux")]
    async fn scan_proc_listeners(
        &self,
        terminal_owners: &HashMap<u32, ServerOwner>,
        agents_possible: bool,
    ) -> Option<Vec<DiscoveredLocalServer>> {
        let tables = tokio::task::spawn_blocking(|| {
            let mut tables = Vec::new();
            for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
                match std::fs::read_to_string(path) {
                    Ok(text) => tables.push(text),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return None,
                }
            }
            Some(tables)
        })
        .await
        .ok()
        .flatten()?;
        if tables.is_empty() || tables.iter().any(|t| !t.trim_start().starts_with("sl")) {
            return None;
        }
        let listeners: Vec<(u16, String)> =
            tables.iter().flat_map(|t| parse_proc_net_tcp(t)).collect();
        let inodes: HashSet<String> = listeners.iter().map(|(_, i)| i.clone()).collect();
        let (known, known_misses) = {
            let owners = self
                .socket_owners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let misses = self
                .socket_owner_misses
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            (owners, misses)
        };
        let unseen: HashSet<String> = inodes
            .iter()
            .filter(|inode| {
                !known.contains_key(*inode)
                    && known_misses.get(*inode).copied().unwrap_or(0) < SOCKET_OWNER_ATTEMPTS
            })
            .cloned()
            .collect();
        let found = if unseen.is_empty() {
            HashMap::new()
        } else {
            find_proc_socket_owners(&unseen, self.lsof_missing.load(Ordering::SeqCst)).await?
        };
        let mut owners = HashMap::new();
        for (inode, val) in known
            .into_iter()
            .chain(found.iter().map(|(k, v)| (k.clone(), v.clone())))
        {
            if inodes.contains(&inode) {
                owners.insert(inode, val);
            }
        }
        let mut misses: HashMap<String, usize> = known_misses
            .into_iter()
            .filter(|(inode, _)| inodes.contains(inode))
            .collect();
        for inode in unseen {
            if !found.contains_key(&inode) {
                *misses.entry(inode).or_insert(0) += 1;
            }
        }
        *self
            .socket_owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = owners.clone();
        *self
            .socket_owner_misses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = misses;
        let pids: Vec<u32> = owners
            .values()
            .map(|(pid, _)| *pid)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let server_owners = if agents_possible {
            self.with_agent_owners(terminal_owners.clone(), &pids).await
        } else {
            terminal_owners.clone()
        };
        let mut seen: HashMap<u16, DiscoveredLocalServer> = HashMap::new();
        for (port, inode) in listeners {
            let sock_owner = owners.get(&inode);
            let owner = sock_owner.and_then(|(pid, _)| server_owners.get(pid));
            if let Some(existing) = seen.get_mut(&port)
                && (existing.pid.is_some() || sock_owner.is_none())
            {
                if owner.is_none() {
                    existing.terminal = None;
                    existing.agent = None;
                }
                continue;
            }
            seen.insert(
                port,
                DiscoveredLocalServer {
                    host: "localhost".to_owned(),
                    port,
                    url: format!("http://localhost:{port}"),
                    process_name: sock_owner.and_then(|(_, name)| name.clone()),
                    pid: sock_owner.map(|(pid, _)| *pid),
                    terminal: owner.and_then(|o| o.terminal.clone()),
                    agent: owner.and_then(|o| o.agent.clone()),
                },
            );
        }
        let mut out: Vec<DiscoveredLocalServer> = seen.into_values().collect();
        out.sort_by_key(|s| s.port);
        Some(out)
    }

    async fn probe_web_servers(
        &self,
        servers: &[DiscoveredLocalServer],
        configured_urls: &[String],
    ) -> WebProbeSnapshot {
        self.probe_web_servers_with_tls(servers, configured_urls, tls_config())
            .await
    }

    async fn probe_web_servers_with_tls(
        &self,
        servers: &[DiscoveredLocalServer],
        configured_urls: &[String],
        tls: &Arc<rustls::ClientConfig>,
    ) -> WebProbeSnapshot {
        let now = Instant::now();
        let cached = self
            .web_probe_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let groups = make_web_probe_groups(servers, configured_urls);
        let mut results = Vec::with_capacity(groups.len());
        let mut to_probe = Vec::new();
        for group in groups {
            if let Some(entry) = cached.get(&group.configured_key)
                && entry.pid == group.server.pid
                && entry.expires_at > now
            {
                results.push((group, entry.clone(), false));
            } else {
                to_probe.push(group);
            }
        }
        for group in to_probe {
            let pid = group.server.pid;
            let is_web = probe_web_url_with_tls(&group.url, tls).await;
            results.push((
                group,
                WebProbeCacheEntry {
                    pid,
                    is_web,
                    expires_at: Instant::now() + WEB_PROBE_CACHE_TTL,
                },
                true,
            ));
        }
        let completed = Instant::now();
        let mut next_cache: HashMap<String, WebProbeCacheEntry> = cached
            .into_iter()
            .filter(|(_, entry)| entry.expires_at > completed)
            .collect();
        let mut configured = HashMap::new();
        for (group, mut entry, fresh) in results {
            if fresh {
                entry.expires_at = completed + WEB_PROBE_CACHE_TTL;
            }
            let is_web = entry.is_web;
            next_cache.insert(group.configured_key.clone(), entry);
            if is_web {
                let mut srv = group.server;
                srv.url = group.url;
                configured.insert(group.configured_key, srv);
            }
        }
        *self
            .web_probe_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next_cache;
        WebProbeSnapshot {
            discovered: servers.iter().filter(|s| s.is_owned()).cloned().collect(),
            configured,
        }
    }
}

struct WebProbeGroup {
    server: DiscoveredLocalServer,
    url: String,
    configured_key: String,
}

fn make_web_probe_groups(
    servers: &[DiscoveredLocalServer],
    configured_urls: &[String],
) -> Vec<WebProbeGroup> {
    let by_key: HashMap<String, &DiscoveredLocalServer> = servers
        .iter()
        .map(|s| (local_server_key(&s.host, s.port), s))
        .collect();
    let mut groups = Vec::new();
    let mut seen_resources = HashSet::new();
    for raw in configured_urls {
        let Ok(url) = Url::parse(raw) else {
            continue;
        };
        let port = url_port(&url);
        let host = url.host_str().unwrap_or("localhost");
        let server_key = local_server_key(host, port);
        let resource_key = web_probe_cache_key(&url);
        if !seen_resources.insert(resource_key.clone()) {
            continue;
        }
        let server = by_key
            .get(&server_key)
            .copied()
            .cloned()
            .unwrap_or_else(|| DiscoveredLocalServer {
                host: host.to_owned(),
                port,
                url: raw.clone(),
                process_name: None,
                pid: None,
                terminal: None,
                agent: None,
            });
        groups.push(WebProbeGroup {
            server,
            url: raw.clone(),
            configured_key: resource_key,
        });
    }
    groups
}

fn tls_config() -> &'static Arc<rustls::ClientConfig> {
    static TLS: LazyLock<Arc<rustls::ClientConfig>> = LazyLock::new(|| {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .expect("supported TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth(),
        )
    });
    &TLS
}

async fn probe_web_url_with_tls(raw: &str, tls: &Arc<rustls::ClientConfig>) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let port = url_port(&url);
    // `localhost` can be served on either loopback family, as fetch resolves it upstream.
    let addrs = match host {
        "localhost" | "0.0.0.0" => vec![
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
        ],
        other => match format!("{other}:{port}").parse::<SocketAddr>() {
            Ok(addr) => vec![addr],
            Err(_) => return false,
        },
    };
    let path_and_query = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    };
    let host_header = if url.port().is_some() {
        format!("{host}:{port}")
    } else {
        host.to_owned()
    };
    let secure = url.scheme() == "https";
    let hostname = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let tls = tls.clone();
    let future = async move {
        let stream = connect_first(&addrs).await?;
        if secure {
            let name = rustls_pki_types::ServerName::try_from(hostname).ok()?;
            let stream = tokio_rustls::TlsConnector::from(tls)
                .connect(name, stream)
                .await
                .ok()?;
            probe_http(stream, &path_and_query, &host_header).await
        } else {
            probe_http(stream, &path_and_query, &host_header).await
        }
    };
    tokio::time::timeout(WEB_PROBE_TIMEOUT, future)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

async fn connect_first(addrs: &[SocketAddr]) -> Option<TcpStream> {
    for addr in addrs {
        if let Ok(stream) = TcpStream::connect(addr).await {
            return Some(stream);
        }
    }
    None
}

async fn probe_http<S>(stream: S, path: &str, host: &str) -> Option<bool>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = http1::handshake(TokioIo::new(stream)).await.ok()?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = hyper::Request::builder()
        .method("GET")
        .uri(path)
        .header("host", host)
        .header("connection", "close")
        .body(Empty::<Bytes>::new())
        .ok()?;
    let res = sender.send_request(req).await.ok()?;
    let status = res.status().as_u16();
    if matches!(status, 301 | 302 | 303 | 307 | 308)
        && res
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| !v.trim().is_empty())
    {
        return Some(true);
    }
    if !(200..300).contains(&status) || status == 204 || status == 205 {
        return Some(false);
    }
    let ct = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase());
    Some(matches!(
        ct.as_deref(),
        Some("text/html" | "application/xhtml+xml")
    ))
}

fn is_loopback_host(host: &str) -> bool {
    matches!(
        host,
        "localhost" | "127.0.0.1" | "0.0.0.0" | "::1" | "[::1]"
    )
}

fn local_server_key(host: &str, port: u16) -> String {
    let prefix = if is_loopback_host(host) {
        "loopback".to_owned()
    } else {
        host.to_ascii_lowercase()
    };
    format!("{prefix}:{port}")
}

fn url_port(url: &Url) -> u16 {
    url.port_or_known_default().unwrap_or(80)
}

fn web_probe_cache_key(url: &Url) -> String {
    let mut copy = url.clone();
    copy.set_fragment(None);
    copy.into()
}

pub fn normalize_configured_urls(urls: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in urls.iter().take(MAX_CONFIGURED_URLS) {
        if raw.len() > MAX_PREVIEW_URL_LEN {
            continue;
        }
        let Ok(mut url) = Url::parse(raw) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        let Some(host) = url.host_str() else {
            continue;
        };
        if !is_loopback_host(host) {
            continue;
        }
        if host == "0.0.0.0" {
            let _ = url.set_host(Some("localhost"));
        }
        let href: String = url.into();
        if href.len() <= MAX_PREVIEW_URL_LEN && seen.insert(href.clone()) {
            out.push(href);
        }
    }
    out
}

fn project_web_probe_snapshot(
    snapshot: &WebProbeSnapshot,
    configured_urls: &[String],
) -> Vec<DiscoveredLocalServer> {
    let mut visible_by_server: HashMap<String, DiscoveredLocalServer> = HashMap::new();
    let mut first_configured_by_server: HashMap<String, String> = HashMap::new();
    for raw in normalize_configured_urls(configured_urls) {
        let Ok(url) = Url::parse(&raw) else {
            continue;
        };
        let port = url_port(&url);
        let server_key = local_server_key(url.host_str().unwrap_or("localhost"), port);
        first_configured_by_server
            .entry(server_key.clone())
            .or_insert_with(|| raw.clone());
        if visible_by_server.contains_key(&server_key) {
            continue;
        }
        if let Some(configured) = snapshot.configured.get(&web_probe_cache_key(&url)) {
            let mut srv = configured.clone();
            srv.url = raw;
            visible_by_server.insert(server_key, srv);
        }
    }
    for server in &snapshot.discovered {
        let key = local_server_key(&server.host, server.port);
        if visible_by_server.contains_key(&key) {
            continue;
        }
        let mut srv = server.clone();
        if let Some(configured_url) = first_configured_by_server.get(&key) {
            srv.url = configured_url.clone();
        }
        visible_by_server.insert(key, srv);
    }
    let mut out: Vec<DiscoveredLocalServer> = visible_by_server.into_values().collect();
    out.sort_by_key(|s| s.port);
    out
}

pub fn parse_port_from_lsof_name(name: &str) -> Option<u16> {
    let trimmed = name.split(' ').next()?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (host, port_part) = trimmed.rsplit_once(':')?;
    if !LSOF_LOCAL_HOSTS.contains(&host) {
        return None;
    }
    let port = port_part.parse::<u16>().ok()?;
    (port > 0).then_some(port)
}

fn lsof_process_ids(raw: &str) -> Vec<u32> {
    let mut pids = HashSet::new();
    let mut pid: Option<u32> = None;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            pid = rest.parse::<u32>().ok().filter(|&p| p > 0);
        } else if let Some(rest) = line.strip_prefix('n')
            && let Some(p) = pid
            && parse_port_from_lsof_name(rest).is_some()
        {
            pids.insert(p);
        }
    }
    pids.into_iter().collect()
}

fn parse_lsof_output(raw: &str, owners: &HashMap<u32, ServerOwner>) -> Vec<DiscoveredLocalServer> {
    let mut seen: HashMap<u16, DiscoveredLocalServer> = HashMap::new();
    let mut pid: Option<u32> = None;
    let mut process_name: Option<String> = None;
    for line in raw.lines() {
        if line.is_empty() {
            continue;
        }
        let (tag, value) = line.split_at(1);
        match tag {
            "p" => {
                pid = value.parse::<u32>().ok().filter(|&p| p > 0);
                process_name = None;
            }
            "c" => {
                let trimmed = value.trim();
                process_name = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            }
            "n" => {
                let Some(port) = parse_port_from_lsof_name(value) else {
                    continue;
                };
                let owner = pid.and_then(|p| owners.get(&p)).cloned();
                if let Some(existing) = seen.get_mut(&port) {
                    if owner.is_none() {
                        let unowned = ServerOwner::unowned();
                        existing.terminal = unowned.terminal;
                        existing.agent = unowned.agent;
                    }
                    continue;
                }
                seen.insert(
                    port,
                    DiscoveredLocalServer {
                        host: "localhost".to_owned(),
                        port,
                        url: format!("http://localhost:{port}"),
                        process_name: process_name.clone(),
                        pid,
                        terminal: owner.as_ref().and_then(|o| o.terminal.clone()),
                        agent: owner.as_ref().and_then(|o| o.agent.clone()),
                    },
                );
            }
            _ => {}
        }
    }
    let mut out: Vec<DiscoveredLocalServer> = seen.into_values().collect();
    out.sort_by_key(|s| s.port);
    out
}

#[cfg(target_os = "linux")]
fn proc_local_address(hex: &str) -> bool {
    if hex.len() == 8 {
        return hex == "00000000" || hex == "0100007F";
    }
    if hex.len() != 32 {
        return false;
    }
    hex.chars().all(|c| c == '0')
        || (hex.starts_with("000000000000000000000000") && &hex[24..] == "01000000")
        || (hex.starts_with("0000000000000000FFFF0000") && proc_local_address(&hex[24..]))
}

#[cfg(target_os = "linux")]
fn parse_proc_net_tcp(raw: &str) -> Vec<(u16, String)> {
    let mut out = Vec::new();
    for line in raw.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.get(3).copied() != Some("0A") {
            continue;
        }
        let Some((addr, port_hex)) = fields.get(1).and_then(|f| f.split_once(':')) else {
            continue;
        };
        if !proc_local_address(&addr.to_ascii_uppercase()) {
            continue;
        }
        let Ok(port) = u16::from_str_radix(port_hex, 16) else {
            continue;
        };
        if port == 0 {
            continue;
        }
        if let Some(&inode) = fields.get(9)
            && !inode.is_empty()
        {
            out.push((port, inode.to_owned()));
        }
    }
    out
}

#[cfg(target_os = "linux")]
async fn find_proc_socket_owners(
    inodes: &HashSet<String>,
    lsof_missing: bool,
) -> Option<HashMap<String, (u32, Option<String>)>> {
    let inodes = inodes.clone();
    tokio::task::spawn_blocking(move || {
        let mut owners: HashMap<String, (u32, Option<String>)> = HashMap::new();
        let entries = std::fs::read_dir("/proc").ok()?;
        let mut pids = Vec::new();
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && let Ok(pid) = name.parse::<u32>()
            {
                pids.push(pid);
            }
        }
        let mut budget = PROC_FD_WALK_LIMIT;
        for pid in pids {
            if owners.len() == inodes.len() || budget == 0 {
                break;
            }
            let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
                continue;
            };
            let mut matched = Vec::new();
            for fd in fds.flatten() {
                if budget == 0 {
                    break;
                }
                budget -= 1;
                if let Ok(target) = std::fs::read_link(fd.path())
                    && let Some(text) = target.to_str()
                    && let Some(inode) = text
                        .strip_prefix("socket:[")
                        .and_then(|s| s.strip_suffix(']'))
                    && inodes.contains(inode)
                    && !owners.contains_key(inode)
                {
                    matched.push(inode.to_owned());
                }
            }
            if matched.is_empty() {
                continue;
            }
            let name = std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            for inode in matched {
                owners.insert(inode, (pid, name.clone()));
            }
        }
        if budget == 0 && owners.len() < inodes.len() && !lsof_missing {
            return None;
        }
        Some(owners)
    })
    .await
    .ok()
    .flatten()
}

async fn read_agent_threads_os(
    pids: &[u32],
    agent_scan_pending: &AtomicBool,
) -> HashMap<u32, Option<AgentListener>> {
    #[cfg(target_os = "linux")]
    {
        let _ = agent_scan_pending;
        let server_pid = std::process::id();
        let mut out = HashMap::new();
        for &pid in pids {
            let Ok(environ) = std::fs::read(format!("/proc/{pid}/environ")) else {
                out.insert(pid, None);
                continue;
            };
            let thread_id = environ
                .split(|&b| b == 0)
                .filter_map(|entry| std::str::from_utf8(entry).ok())
                .find_map(|entry| entry.strip_prefix(&format!("{AGENT_THREAD_ENV}=")))
                .filter(|v| !v.is_empty())
                .map(str::to_owned);
            let Some(thread_id) = thread_id else {
                out.insert(pid, None);
                continue;
            };
            let is_devtools = std::fs::read(format!("/proc/{pid}/cmdline"))
                .ok()
                .is_some_and(|raw| {
                    String::from_utf8_lossy(&raw).contains("--remote-debugging-port=")
                });
            if is_devtools {
                out.insert(pid, None);
                continue;
            }
            let ppid = std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|s| {
                    let after = s.rfind(')')? + 1;
                    s.get(after..)?
                        .split_whitespace()
                        .nth(1)?
                        .parse::<u32>()
                        .ok()
                });
            out.insert(
                pid,
                Some(AgentListener {
                    thread_id,
                    is_agent_cli: ppid == Some(server_pid),
                }),
            );
        }
        out
    }
    #[cfg(not(target_os = "linux"))]
    {
        let pid_list = pids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let mut cmd = tokio::process::Command::new("ps");
        cmd.args(["-E", "-ww", "-o", "pid=,ppid=,command=", "-p", &pid_list])
            .kill_on_drop(true);
        let Ok(Ok(output)) = tokio::time::timeout(PS_TIMEOUT, cmd.output()).await else {
            agent_scan_pending.store(true, Ordering::SeqCst);
            return HashMap::new();
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        parse_ps_environment_threads(&stdout, std::process::id())
    }
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn parse_ps_environment_threads(raw: &str, server_pid: u32) -> HashMap<u32, Option<AgentListener>> {
    let prefix = format!("{AGENT_THREAD_ENV}=");
    let mut out = HashMap::new();
    for line in raw.lines() {
        let trimmed = line.trim_start();
        let Some((pid_str, _)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        let rest = trimmed
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .trim_start();
        let Some(ppid_str) = rest.split_whitespace().next() else {
            continue;
        };
        let Ok(ppid) = ppid_str.parse::<u32>() else {
            continue;
        };
        let cmdline = rest[ppid_str.len()..].trim_start();
        let thread_id = cmdline
            .split_whitespace()
            .find_map(|tok| tok.strip_prefix(&prefix))
            .filter(|v| !v.is_empty())
            .map(str::to_owned);
        let is_devtools = cmdline
            .split_whitespace()
            .any(|tok| tok.starts_with("--remote-debugging-port="));
        let entry = match thread_id {
            Some(thread_id) if !is_devtools => Some(AgentListener {
                thread_id,
                is_agent_cli: ppid == server_pid,
            }),
            _ => None,
        };
        out.insert(pid, entry);
    }
    out
}

async fn read_process_table() -> Result<HashMap<u32, ProcessTableRow>, StopLocalServerError> {
    let mut cmd = tokio::process::Command::new("ps");
    cmd.args(["-A", "-o", "pid=,ppid=,pgid="])
        .kill_on_drop(true);
    let output = tokio::time::timeout(PS_TIMEOUT, cmd.output())
        .await
        .map_err(|_| StopLocalServerError::SignalFailed("ps timed out".to_owned()))?
        .map_err(|e| StopLocalServerError::SignalFailed(e.to_string()))?;
    if !output.status.success() {
        return Err(StopLocalServerError::SignalFailed(
            "ps exited with error".to_owned(),
        ));
    }
    Ok(parse_process_table(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

fn parse_process_table(raw: &str) -> HashMap<u32, ProcessTableRow> {
    let mut rows = HashMap::new();
    for line in raw.lines() {
        let mut cols = line.split_whitespace();
        if let (Some(Ok(pid)), Some(Ok(ppid)), Some(Ok(pgid))) = (
            cols.next().map(str::parse::<u32>),
            cols.next().map(str::parse::<u32>),
            cols.next().map(str::parse::<i32>),
        ) {
            rows.insert(pid, ProcessTableRow { pid, ppid, pgid });
        }
    }
    rows
}

pub fn stoppable_process_group(
    table: &HashMap<u32, ProcessTableRow>,
    pid: u32,
    server_pid: u32,
    launcher_pid: Option<u32>,
) -> Option<i32> {
    let group = table.get(&pid)?.pgid;
    if group <= 1 {
        return None;
    }
    let mut guarded = HashSet::from([server_pid]);
    if let Some(launcher) = launcher_pid {
        guarded.insert(launcher);
    }
    let mut parent = table.get(&server_pid).map(|r| r.ppid);
    while let Some(p) = parent {
        if p <= 1 || !guarded.insert(p) {
            break;
        }
        parent = table.get(&p).map(|r| r.ppid);
    }
    for row in table.values() {
        if row.pgid == group
            && (guarded.contains(&row.pid)
                || row.ppid == server_pid
                || launcher_pid.is_some_and(|l| row.ppid == l))
        {
            return None;
        }
    }
    Some(group)
}

fn signal_group(group: i32, signal: Signal) -> Result<bool, StopLocalServerError> {
    match kill(Pid::from_raw(-group), signal) {
        Ok(()) => Ok(true),
        Err(nix::errno::Errno::ESRCH) => Ok(false),
        Err(err) => Err(StopLocalServerError::SignalFailed(err.to_string())),
    }
}

fn now_iso() -> String {
    jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn configured_https_preview_is_discovered_after_tls_probe() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // These keys and certificates are generated solely for this test.
        let ca = rustls_pki_types::CertificateDer::from(
            include_bytes!("../tests/fixtures/preview-test-ca.der").to_vec(),
        );
        let cert = rustls_pki_types::CertificateDer::from(
            include_bytes!("../tests/fixtures/preview-test-cert.der").to_vec(),
        );
        let key = rustls_pki_types::PrivatePkcs8KeyDer::from(
            include_bytes!("../tests/fixtures/preview-test-key.der").to_vec(),
        );
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let server = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key.into())
            .unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(ca).unwrap();
        let client = Arc::new(
            rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = tokio_rustls::TlsAcceptor::from(Arc::new(server))
                .accept(stream)
                .await
                .unwrap();
            let mut request = [0; 2048];
            let n = stream.read(&mut request).await.unwrap();
            assert!(
                String::from_utf8_lossy(&request[..n]).starts_with("GET /preview?x=1 HTTP/1.1")
            );
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 0\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let url = format!("https://localhost:{}/preview?x=1", address.port());
        let configured = normalize_configured_urls(std::slice::from_ref(&url));
        let discovery = PortDiscovery::new();
        let snapshot = discovery
            .probe_web_servers_with_tls(&[], &configured, &client)
            .await;
        assert_eq!(snapshot.configured.len(), 1);
        assert_eq!(snapshot.configured.values().next().unwrap().url, url);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn https_probe_rejects_untrusted_certificates() {
        use tokio::net::TcpListener;

        let cert = rustls_pki_types::CertificateDer::from(
            include_bytes!("../tests/fixtures/preview-test-cert.der").to_vec(),
        );
        let key = rustls_pki_types::PrivatePkcs8KeyDer::from(
            include_bytes!("../tests/fixtures/preview-test-key.der").to_vec(),
        );
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key.into())
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let _ = tokio_rustls::TlsAcceptor::from(Arc::new(server))
                .accept(stream)
                .await;
        });
        let url = format!("https://localhost:{}/", address.port());
        assert!(!probe_web_url_with_tls(&url, tls_config()).await);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn localhost_probe_reaches_an_ipv6_only_listener() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let Ok(listener) = TcpListener::bind("[::1]:0").await else {
            return;
        };
        let port = listener.local_addr().unwrap().port();
        if TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .is_ok()
        {
            return;
        }
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            let _ = stream.read(&mut request).await.unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 0\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let url = format!("http://localhost:{port}/");
        assert!(probe_web_url_with_tls(&url, tls_config()).await);
        task.await.unwrap();
    }

    #[test]
    fn parses_lsof_output_and_clears_ownership_on_shared_ports() {
        let raw =
            "p100\ncnode\nn127.0.0.1:5173\np200\ncpython3\nn[::1]:8000\np300\ncother\nn*:8000\n";
        let owners = HashMap::from([
            (
                100,
                ServerOwner {
                    terminal: Some(TerminalOwner {
                        thread_id: "t-1".into(),
                        terminal_id: "term-1".into(),
                    }),
                    agent: None,
                },
            ),
            (
                200,
                ServerOwner {
                    terminal: None,
                    agent: Some(AgentOwner {
                        thread_id: "t-2".into(),
                    }),
                },
            ),
        ]);
        let parsed = parse_lsof_output(raw, &owners);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].port, 5173);
        assert_eq!(
            parsed[0].terminal.as_ref().map(|t| t.thread_id.as_str()),
            Some("t-1")
        );
        assert_eq!(parsed[1].port, 8000);
        assert!(!parsed[1].is_owned());
    }

    #[tokio::test]
    async fn cancelling_subscribe_mid_initial_scan_releases_the_retain_count() {
        let discovery = PortDiscovery::new();
        // Hold the scan lock so the subscribe future parks inside its initial scan.
        let scan_guard = discovery.scan_lock.lock().await;
        let task = tokio::spawn({
            let discovery = discovery.clone();
            async move { discovery.subscribe(Vec::new()).await }
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while discovery.retain_count.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("subscribe should retain discovery before its initial scan");
        assert_eq!(discovery.retain_count.load(Ordering::SeqCst), 1);

        task.abort();
        assert!(task.await.err().is_some_and(|err| err.is_cancelled()));
        assert_eq!(
            discovery.retain_count.load(Ordering::SeqCst),
            0,
            "a cancelled subscribe must not leave discovery retained"
        );
        assert!(
            discovery
                .listeners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );
        drop(scan_guard);

        // A completed subscription still owns exactly one count and releases it on drop.
        let subscription = discovery.subscribe(Vec::new()).await;
        assert_eq!(discovery.retain_count.load(Ordering::SeqCst), 1);
        drop(subscription);
        assert_eq!(discovery.retain_count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn normalizes_configured_urls_and_rejects_remote_hosts() {
        let urls = vec![
            "http://0.0.0.0:3000/app".to_owned(),
            "https://example.com:3000/".to_owned(),
            "ftp://localhost:21".to_owned(),
            "http://127.0.0.1:8080/".to_owned(),
        ];
        assert_eq!(
            normalize_configured_urls(&urls),
            vec![
                "http://localhost:3000/app".to_owned(),
                "http://127.0.0.1:8080/".to_owned(),
            ]
        );
    }

    #[test]
    fn refuses_shared_server_or_shell_process_group_when_stopping() {
        let table = HashMap::from([
            (
                10,
                ProcessTableRow {
                    pid: 10,
                    ppid: 1,
                    pgid: 10,
                },
            ),
            (
                20,
                ProcessTableRow {
                    pid: 20,
                    ppid: 10,
                    pgid: 20,
                },
            ),
            (
                30,
                ProcessTableRow {
                    pid: 30,
                    ppid: 20,
                    pgid: 30,
                },
            ),
            (
                31,
                ProcessTableRow {
                    pid: 31,
                    ppid: 20,
                    pgid: 20,
                },
            ),
        ]);
        assert_eq!(stoppable_process_group(&table, 30, 10, None), Some(30));
        assert_eq!(stoppable_process_group(&table, 31, 10, None), None);
    }
}
