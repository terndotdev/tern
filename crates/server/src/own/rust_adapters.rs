//! The provider registry the turns run on: the bridge's adapter for every driver, and the Rust
//! adapters `TERN_RUST_ADAPTERS` names in place of the bridge's for their driver's row.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use serde_json::Value;
use tern_server_acp::adapter::{AcpAdapter, AcpHost, SelfInvocation};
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
    let rust = RustAdapters::from_env();
    if rust.enabled("acp") {
        let adapter: Arc<dyn ProviderAdapter> =
            AcpAdapter::new(acp_host(own, command), bridge_adapter, sink);
        registry = registry.route("acpRegistry", adapter);
    }
    registry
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
        invocation: self_invocation(command),
        mcp: Arc::new(ThreadMcp {
            mcp: Arc::downgrade(&own.turns.mcp),
        }),
        resolve_attachment_path: Arc::new(move |attachment: &Value| {
            super::assets::names::resolve(&attachments_dir, attachment)
        }),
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

/// How the bridge runs itself: its program and, from source, the script after the flags.
///
/// Node's own flags, such as the source bridge's `--import` preload, are left out, which
/// matches upstream on purpose (`resolveSelfInvocation` takes only `argv[1]`), so the stdio MCP
/// entry of a source bridge fails as the bridge's own ACP path does. Revisit after the 18k
/// switch; 18k-16 runs `tern-server acp-mcp-bridge` here instead.
fn self_invocation(command: &bridge::Command) -> SelfInvocation {
    let mut args = command.args.iter().map(|arg| arg.to_string_lossy());
    let mut entrypoint = None;
    while let Some(arg) = args.next() {
        if arg == "--import" {
            args.next();
            continue;
        }
        if !arg.starts_with('-') {
            entrypoint = Some(arg.into_owned());
            break;
        }
    }
    SelfInvocation {
        command: command.program.display().to_string(),
        entrypoint,
    }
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
