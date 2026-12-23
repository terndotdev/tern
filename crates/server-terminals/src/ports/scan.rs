//! Listener scans: lsof, /proc, netstat on Windows, and agent ownership of listening processes.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(windows))]
use std::time::Duration;

#[cfg(not(windows))]
use crate::process::AGENT_THREAD_ENV;
use crate::util::LockExt;
#[cfg(not(windows))]
use crate::util::{CommandFailure, output_within};

use super::probe::WebProbeSnapshot;
use super::{AgentOwner, DiscoveredLocalServer, PortDiscovery, TerminalOwner};

#[cfg(any(windows, test))]
mod windows;

const LSOF_LOCAL_HOSTS: &[&str] = &[
    "localhost",
    "127.0.0.1",
    "0.0.0.0",
    "::1",
    "*",
    "[::]",
    "[::1]",
];

#[cfg(target_os = "linux")]
const SOCKET_OWNER_ATTEMPTS: usize = 3;

#[cfg(target_os = "linux")]
const PROC_FD_WALK_LIMIT: usize = 50_000;

#[cfg(not(windows))]
const LSOF_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ServerOwner {
    pub(super) terminal: Option<TerminalOwner>,
    pub(super) agent: Option<AgentOwner>,
}

#[cfg(any(not(windows), test))]
impl ServerOwner {
    fn unowned() -> Self {
        Self {
            terminal: None,
            agent: None,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct AgentListener {
    pub(super) thread_id: String,
    pub(super) is_agent_cli: bool,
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

#[cfg(not(windows))]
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

#[cfg(any(not(windows), test))]
pub(super) fn parse_lsof_output(
    raw: &str,
    owners: &HashMap<u32, ServerOwner>,
) -> Vec<DiscoveredLocalServer> {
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
    #[cfg(windows)]
    {
        let Some(threads) = windows::read_agent_threads(pids.to_vec()).await else {
            agent_scan_pending.store(true, Ordering::SeqCst);
            return HashMap::new();
        };
        threads
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let pid_list = pids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let mut cmd = tokio::process::Command::new("ps");
        cmd.args(["-E", "-ww", "-o", "pid=,ppid=,command=", "-p", &pid_list]);
        let Ok(output) = output_within(&mut cmd, super::PS_TIMEOUT).await else {
            agent_scan_pending.store(true, Ordering::SeqCst);
            return HashMap::new();
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        parse_ps_environment_threads(&stdout, std::process::id())
    }
}

#[cfg(not(windows))]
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

impl PortDiscovery {
    pub(super) async fn scan_unlocked(&self, configured_urls: &[String]) -> WebProbeSnapshot {
        if !self.listener_discovery {
            return self.probe_web_servers(&[], configured_urls).await;
        }
        let terminal_owners: HashMap<u32, ServerOwner> = {
            let map = self.terminal_processes.lock_unpoisoned();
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
            .lock_unpoisoned()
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

        let listeners = self.scan_listeners(terminal_owners, agents_possible).await;
        self.probe_web_servers(&listeners, configured_urls).await
    }

    #[cfg(windows)]
    async fn scan_listeners(
        &self,
        terminal_owners: HashMap<u32, ServerOwner>,
        agents_possible: bool,
    ) -> Vec<DiscoveredLocalServer> {
        let Some(listeners) = windows::listeners().await else {
            return Vec::new();
        };
        let pids: Vec<u32> = listeners
            .iter()
            .filter_map(|listener| listener.pid)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let owners = if agents_possible {
            self.with_agent_owners(terminal_owners, &pids).await
        } else {
            terminal_owners
        };
        windows::servers(&listeners, &owners, &windows::names(pids).await)
    }

    #[cfg(not(windows))]
    async fn scan_listeners(
        &self,
        terminal_owners: HashMap<u32, ServerOwner>,
        agents_possible: bool,
    ) -> Vec<DiscoveredLocalServer> {
        #[cfg(target_os = "linux")]
        if let Some(servers) = self
            .scan_proc_listeners(&terminal_owners, agents_possible)
            .await
        {
            return servers;
        }

        if self.lsof_missing.load(Ordering::SeqCst) {
            return Vec::new();
        }

        let mut cmd = tokio::process::Command::new("lsof");
        cmd.args(["-iTCP", "-sTCP:LISTEN", "-P", "-n", "-F", "pcn"]);
        let output = match output_within(&mut cmd, LSOF_TIMEOUT).await {
            Ok(output) => output,
            Err(CommandFailure::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                self.lsof_missing.store(true, Ordering::SeqCst);
                return Vec::new();
            }
            _ => return Vec::new(),
        };
        if output.stdout.len() > 1024 * 1024 {
            return Vec::new();
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let pids = lsof_process_ids(&stdout);
        let owners = if agents_possible {
            self.with_agent_owners(terminal_owners, &pids).await
        } else {
            terminal_owners
        };
        parse_lsof_output(&stdout, &owners)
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
        let cached = self.agent_threads.lock_unpoisoned().clone();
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
        *self.agent_threads.lock_unpoisoned() = next.clone();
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
            let owners = self.socket_owners.lock_unpoisoned().clone();
            let misses = self.socket_owner_misses.lock_unpoisoned().clone();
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
        *self.socket_owners.lock_unpoisoned() = owners.clone();
        *self.socket_owner_misses.lock_unpoisoned() = misses;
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
}
