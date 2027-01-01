//! What the servers' resource readings say, apart from drawing them: how much
//! tern itself uses, what an agent is called, whether a server is too old to
//! report its use, and which of a thread's agents weigh on a server that runs
//! short.

#[cfg(not(target_family = "wasm"))]
mod own_process;

#[cfg(not(target_family = "wasm"))]
pub use own_process::OwnProcess;
use tern_core::RpcError;
use tern_protocol::ids::ThreadId;
use tern_protocol::performance::{Level, Pressure, SUBSCRIBE};

use crate::resources::{cpu, memory};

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
