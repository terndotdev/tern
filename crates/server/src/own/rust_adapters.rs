//! The provider registry the turns run on: the bridge's adapter for every driver, and the Rust
//! adapters `TERN_RUST_ADAPTERS` names in place of the bridge's for their driver's row.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use serde_json::Value;
use tern_server_acp::adapter::{AcpAdapter, AcpHost, Drivers, SelfInvocation};
use tern_server_provider::mcp_sessions::{McpSessionConfig, McpSessions};
use tern_server_provider::registry::BUILT_IN_DRIVERS;
use tern_server_provider::{EventSink, ProviderAdapter, Registry, RustAdapters};

use super::{Own, bridge};

/// The registry for a bridge started with `command`, whose adapter is `bridge_adapter`.
pub(super) fn registry(
    own: &Arc<Own>,
    command: &bridge::Command,
    bridge_adapter: Arc<dyn ProviderAdapter>,
    sink: EventSink,
) -> Registry {
    let mut registry = BUILT_IN_DRIVERS
        .into_iter()
        .fold(Registry::new(bridge_adapter.clone()), |registry, driver| {
            registry.route(driver, bridge_adapter.clone())
        });
    let drivers = acp_drivers(&RustAdapters::from_env());
    if drivers != Drivers::default() {
        let adapter: Arc<dyn ProviderAdapter> =
            AcpAdapter::new(acp_host(own, command), bridge_adapter, sink, drivers);
        for driver in acp_rows(drivers) {
            registry = registry.route(driver, adapter.clone());
        }
    }
    registry
}

/// The drivers the Rust ACP adapter runs: `acpRegistry` with `acp`, and Antigravity's
/// existing mode with `antigravity`.
fn acp_drivers(rust: &RustAdapters) -> Drivers {
    Drivers {
        acp_registry: rust.enabled("acp"),
        antigravity: rust.enabled("antigravity"),
    }
}

/// The registry rows the adapter takes for `drivers`.
fn acp_rows(drivers: Drivers) -> Vec<&'static str> {
    [
        (drivers.acp_registry, "acpRegistry"),
        (drivers.antigravity, "antigravity"),
    ]
    .into_iter()
    .filter_map(|(enabled, row)| enabled.then_some(row))
    .collect()
}

fn acp_host(own: &Arc<Own>, command: &bridge::Command) -> AcpHost {
    let settings = Arc::downgrade(&own.settings);
    let attachments_dir = own.assets.attachments_dir().to_owned();
    AcpHost {
        instance: Arc::new(move |instance_id| {
            let settings = settings.upgrade()?;
            let current = settings.for_bridge(&settings.current());
            current["providerInstances"]
                .get(instance_id)
                .filter(|entry| !entry.is_null())
                .cloned()
        }),
        environment: bridge_environment(command),
        // Agents reach the thread's MCP server through `tern-server acp-mcp-bridge`.
        invocation: SelfInvocation {
            command: own.server_program().display().to_string(),
            entrypoint: None,
        },
        mcp: Arc::new(ThreadMcp {
            mcp: Arc::downgrade(&own.turns.mcp),
        }),
        resolve_attachment_path: Arc::new(move |attachment: &Value| {
            super::assets::names::resolve(&attachments_dir, attachment)
        }),
        attachments_dir: own.assets.attachments_dir().into(),
        server_version: crate::store::baseline::SERVER_VERSION.to_owned(),
        antigravity: Arc::new(tern_server_acp::antigravity::host::NoAntigravityHost),
    }
}

/// The environment the bridge runs with, which the agents it starts inherit.
fn bridge_environment(command: &bridge::Command) -> HashMap<String, String> {
    let mut environment: HashMap<String, String> = if command.clear_env {
        HashMap::new()
    } else {
        std::env::vars().collect()
    };
    for (key, value) in &command.env {
        environment.insert(
            key.to_string_lossy().into_owned(),
            value.to_string_lossy().into_owned(),
        );
    }
    environment
}

/// The threads' MCP sessions, as `Mcp::prepare` left them.
struct ThreadMcp {
    mcp: Weak<super::mcp::Mcp>,
}

impl McpSessions for ThreadMcp {
    fn read(&self, thread_id: &str) -> Option<McpSessionConfig> {
        let session = self.mcp.upgrade()?.session(thread_id)?;
        Some(McpSessionConfig {
            thread_id: session.thread_id,
            endpoint: session.endpoint,
            authorization_header: session.authorization_header,
            capabilities: session.capabilities,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_runs_on_the_rust_adapter_only_when_named() {
        let unset = acp_drivers(&RustAdapters::default());
        assert_eq!(unset, Drivers::default());
        assert!(acp_rows(unset).is_empty());
        assert_eq!(
            acp_rows(acp_drivers(&RustAdapters::parse("acp"))),
            ["acpRegistry"]
        );
        assert_eq!(
            acp_rows(acp_drivers(&RustAdapters::parse("antigravity"))),
            ["antigravity"]
        );
        assert_eq!(
            acp_rows(acp_drivers(&RustAdapters::parse("acp, Antigravity"))),
            ["acpRegistry", "antigravity"]
        );
    }
}
