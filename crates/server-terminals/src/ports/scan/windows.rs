//! Listeners on Windows, as upstream's `process/windowsTcpListeners.ts` reads them: `netstat` lists
//! them with the program each belongs to, and the process table says the rest.
//!
//! Compiled for the tests on every OS.

use std::collections::HashMap;

use super::{LSOF_LOCAL_HOSTS, ServerOwner};
use crate::ports::DiscoveredLocalServer;

#[cfg(windows)]
pub(super) use system::{listeners, names, read_agent_threads};

/// A socket that listens on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Listener {
    pub(super) port: u16,
    pub(super) pid: Option<u32>,
}

/// The listeners in what `netstat -ano` printed.
pub(super) fn parse_netstat(raw: &str) -> Vec<Listener> {
    raw.lines().filter_map(parse_netstat_line).collect()
}

fn parse_netstat_line(line: &str) -> Option<Listener> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let [protocol, local, foreign, .., pid] = fields.as_slice() else {
        return None;
    };
    // The state is written in the language of Windows. Only a listener has no port on the other
    // side.
    if !protocol.eq_ignore_ascii_case("TCP") || !foreign.ends_with(":0") {
        return None;
    }
    let (host, port) = local.rsplit_once(':')?;
    if !LSOF_LOCAL_HOSTS.contains(&host) {
        return None;
    }
    Some(Listener {
        port: port.parse().ok().filter(|&port| port > 0)?,
        pid: pid.parse().ok().filter(|&pid| pid > 0),
    })
}

/// The server on each port. One that programs of different owners share has none.
pub(super) fn servers(
    listeners: &[Listener],
    owners: &HashMap<u32, ServerOwner>,
    names: &HashMap<u32, String>,
) -> Vec<DiscoveredLocalServer> {
    let mut seen: HashMap<u16, DiscoveredLocalServer> = HashMap::new();
    for &Listener { port, pid } in listeners {
        let owner = pid.and_then(|pid| owners.get(&pid));
        if let Some(existing) = seen.get_mut(&port) {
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
                process_name: pid.and_then(|pid| names.get(&pid)).cloned(),
                pid,
                terminal: owner.and_then(|owner| owner.terminal.clone()),
                agent: owner.and_then(|owner| owner.agent.clone()),
            },
        );
    }
    let mut servers: Vec<DiscoveredLocalServer> = seen.into_values().collect();
    servers.sort_by_key(|server| server.port);
    servers
}

#[cfg(windows)]
mod system {
    use std::collections::HashMap;
    use std::path::Path;
    use std::time::Duration;

    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    use super::{Listener, parse_netstat};
    use crate::ports::scan::AgentListener;
    use crate::process::{AGENT_THREAD_ENV, normalize_child_command_name};
    use crate::util::{CommandFailure, output_within};

    const NETSTAT_TIMEOUT: Duration = Duration::from_secs(5);

    /// What listens on this computer now. `None` when `netstat` fails for one of the two address
    /// families: a list with only one would hide a program that shares a port on the other.
    pub(in crate::ports::scan) async fn listeners() -> Option<Vec<Listener>> {
        let (v4, v6) = tokio::join!(netstat("tcp"), netstat("tcpv6"));
        let mut listeners = parse_netstat(&v4?);
        listeners.extend(parse_netstat(&v6?));
        Some(listeners)
    }

    async fn netstat(protocol: &str) -> Option<String> {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let mut command =
            tokio::process::Command::new(Path::new(&root).join(r"System32\netstat.exe"));
        command.args(["-ano", "-p", protocol]);
        let failure = match output_within(&mut command, NETSTAT_TIMEOUT).await {
            Ok(output) if output.status.success() => {
                return Some(String::from_utf8_lossy(&output.stdout).into_owned());
            }
            Ok(output) => output.status.to_string(),
            Err(CommandFailure::TimedOut) => "it took too long".to_owned(),
            Err(CommandFailure::Io(error)) => error.to_string(),
        };
        // The next scan is seconds away, so this is no warning.
        tracing::debug!("could not list {protocol} listeners with netstat: {failure}");
        None
    }

    /// The names of programs `pids`, such as `node`.
    pub(in crate::ports::scan) async fn names(pids: Vec<u32>) -> HashMap<u32, String> {
        read(pids, ProcessRefreshKind::nothing(), |process| {
            normalize_child_command_name(&process.name().to_string_lossy())
        })
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(pid, name)| Some((pid, name?)))
        .collect()
    }

    /// Which of programs `pids` an agent of a thread started, by the thread in their environment.
    /// `None` when the process table cannot be read.
    pub(in crate::ports::scan) async fn read_agent_threads(
        pids: Vec<u32>,
    ) -> Option<HashMap<u32, Option<AgentListener>>> {
        let what = ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::Always)
            .with_environ(UpdateKind::Always);
        read(pids, what, |process| {
            let thread_id = process.environ().iter().find_map(|entry| {
                let (name, value) = entry.to_str()?.split_once('=')?;
                (name == AGENT_THREAD_ENV && !value.is_empty()).then(|| value.to_owned())
            })?;
            let is_devtools = process.cmd().iter().any(|arg| {
                arg.to_string_lossy()
                    .starts_with("--remote-debugging-port=")
            });
            (!is_devtools).then(|| AgentListener {
                thread_id,
                is_agent_cli: process.parent().map(Pid::as_u32) == Some(std::process::id()),
            })
        })
        .await
    }

    /// `describe` for each of `pids` that runs, with `what` read of it.
    async fn read<T: Send + 'static>(
        pids: Vec<u32>,
        what: ProcessRefreshKind,
        describe: impl Fn(&sysinfo::Process) -> T + Send + 'static,
    ) -> Option<HashMap<u32, T>> {
        tokio::task::spawn_blocking(move || {
            let mut system = System::new().ok()?;
            let ids: Vec<Pid> = pids.iter().copied().map(Pid::from_u32).collect();
            system.refresh_processes_specifics(ProcessesToUpdate::Some(&ids), true, what);
            Some(
                system
                    .processes()
                    .iter()
                    .map(|(pid, process)| (pid.as_u32(), describe(process)))
                    .collect(),
            )
        })
        .await
        .ok()
        .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{AgentOwner, TerminalOwner};

    // Not on macOS, Linux: it asks Windows for the programs that listen.
    #[cfg(windows)]
    #[tokio::test]
    async fn the_system_says_what_listens_and_which_thread_started_it() {
        let here = std::process::id();
        for address in ["127.0.0.1:0", "[::1]:0"] {
            let socket = std::net::TcpListener::bind(address).unwrap();
            let expected = Listener {
                port: socket.local_addr().unwrap().port(),
                pid: Some(here),
            };
            let listed = listeners().await.unwrap();
            assert!(listed.contains(&expected), "{expected:?} in {listed:?}");
        }

        let program = tokio::process::Command::new("ping.exe")
            .args(["-n", "60", "127.0.0.1"])
            .env(crate::process::AGENT_THREAD_ENV, "t-1")
            .stdout(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = program.id().unwrap();
        let threads = read_agent_threads(vec![pid, here]).await.unwrap();
        let agent = threads[&pid].as_ref().unwrap();
        assert_eq!(agent.thread_id, "t-1");
        assert!(agent.is_agent_cli);
        // The thread whose agent runs the tests, if one does.
        let own = std::env::var(crate::process::AGENT_THREAD_ENV).ok();
        let here = threads[&here].as_ref().map(|agent| &*agent.thread_id);
        assert_eq!(here, own.as_deref());
        let names = names(vec![pid]).await;
        assert!(names[&pid].eq_ignore_ascii_case("ping"), "{names:?}");
    }

    #[test]
    fn netstat_lists_what_listens_on_this_computer() {
        // As a Korean Windows prints it.
        let raw = "\r
활성 연결\r
\r
  프로토콜  로컬 주소              외부 주소              상태            PID\r
  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       1040\r
  TCP    127.0.0.1:5173         0.0.0.0:0              LISTENING       7312\r
  TCP    127.0.0.1:5173         127.0.0.1:50122        ESTABLISHED     7312\r
  TCP    192.168.0.7:139        0.0.0.0:0              LISTENING       4\r
  TCP    [::]:8000              [::]:0                 LISTENING       912\r
  TCP    [::1]:3000             [::]:0                 LISTENING       0\r
  TCP    [fe80::1%4]:3001       [::]:0                 LISTENING       912\r
";
        let listener = |port, pid| Listener { port, pid };
        assert_eq!(
            parse_netstat(raw),
            [
                listener(135, Some(1040)),
                listener(5173, Some(7312)),
                listener(8000, Some(912)),
                listener(3000, None),
            ]
        );
    }

    #[test]
    fn a_port_shared_with_a_program_of_nobody_has_no_owner() {
        let owned = |terminal: Option<&str>, agent: Option<&str>| ServerOwner {
            terminal: terminal.map(|thread| TerminalOwner {
                thread_id: thread.to_owned(),
                terminal_id: "term-1".to_owned(),
            }),
            agent: agent.map(|thread| AgentOwner {
                thread_id: thread.to_owned(),
            }),
        };
        let owners = HashMap::from([
            (100, owned(Some("t-1"), None)),
            (200, owned(None, Some("t-2"))),
        ]);
        let listener = |port, pid| Listener { port, pid };
        let listed = servers(
            &[
                listener(8000, Some(200)),
                listener(5173, Some(100)),
                listener(5173, Some(100)),
                listener(8000, Some(300)),
            ],
            &owners,
            &HashMap::from([(100, "node".to_owned())]),
        );
        let ports: Vec<u16> = listed.iter().map(|server| server.port).collect();
        assert_eq!(ports, [5173, 8000]);
        assert_eq!(listed[0].process_name.as_deref(), Some("node"));
        assert_eq!(
            listed[0]
                .terminal
                .as_ref()
                .map(|owner| owner.thread_id.as_str()),
            Some("t-1")
        );
        assert!(!listed[1].is_owned());
    }
}
