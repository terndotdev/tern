//! What the servers' resource readings say, apart from drawing them: how much
//! tern itself uses, what an agent is called, whether a server is too old to
//! report its use, and which of a thread's agents weigh on a server that runs
//! short.

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tern_core::RpcError;
use tern_protocol::ids::ThreadId;
use tern_protocol::performance::{Level, Pressure, SUBSCRIBE};
use tern_protocol::thread_resources::Usage;

use crate::resources::{cpu, memory};

/// Reads how much this process uses. Its CPU use is over the time since the
/// read before, so the first read has none.
#[derive(Default)]
pub struct OwnProcess(Option<System>);

impl OwnProcess {
    pub fn read(&mut self) -> Option<Usage> {
        let baseline = self.0.is_some();
        if self.0.is_none() {
            self.0 = System::new().ok();
        }
        let system = self.0.as_mut()?;
        let pid = Pid::from_u32(std::process::id());
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .without_tasks(),
        );
        let process = system.process(pid)?;
        let cpu = process.cpu_usage();
        Some(Usage {
            resident_bytes: tern_process_memory::used(pid.as_u32(), process.memory()),
            cpu_percent: (baseline && cpu.is_finite()).then_some(cpu),
        })
    }
}

/// The name of the agent that `driver` runs.
pub fn agent_name(driver: &str) -> &str {
    match driver {
        "claudeAgent" => "Claude",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        other => other,
    }
}

/// Whether `error` means the server is older than its resource readings.
pub fn too_old(error: &RpcError) -> bool {
    let RpcError::Defect(detail) = error else {
        return false;
    };
    let Some(message) = detail.as_str().or_else(|| detail["message"].as_str()) else {
        return false;
    };
    message.strip_prefix("Unknown request tag: ") == Some(SUBSCRIBE)
}

/// What `thread`'s agents use while the server runs short of memory or CPU, a
/// line for each among the heaviest, or `None` when they do not weigh on it.
pub fn weighing_on(pressure: &Pressure, thread: &ThreadId) -> Option<String> {
    if pressure.memory != Level::Severe && pressure.cpu != Level::Severe {
        return None;
    }
    let lines: Vec<_> = pressure
        .heaviest
        .iter()
        .filter(|agent| &agent.thread_id == thread)
        .map(|agent| {
            format!(
                "{} ({}, {})",
                agent_name(&agent.provider),
                memory(agent.usage.resident_bytes),
                agent
                    .usage
                    .cpu_percent
                    .map(cpu)
                    .unwrap_or_else(|| "—".into()),
            )
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tern_core::RpcError;

    use super::{SUBSCRIBE, too_old};

    #[test]
    fn only_the_unknown_method_defect_means_the_server_is_old() {
        assert!(too_old(&RpcError::Defect(json!(format!(
            "Unknown request tag: {SUBSCRIBE}"
        )))));
        assert!(!too_old(&RpcError::Defect(json!(
            "Invalid performance subscription mode"
        ))));
        assert!(!too_old(&RpcError::Interrupted));
    }
}
