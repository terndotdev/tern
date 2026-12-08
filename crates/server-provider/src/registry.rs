//! Which adapter runs each provider instance: an instance reaches the adapter of its driver.
//! `tern-server` composes the rows; every one points at the bridge until a driver's Rust adapter
//! takes its row (`docs/bridge-to-rust.md`).

use std::collections::HashMap;
use std::sync::Arc;

use crate::adapter::ProviderAdapter;

/// Upstream's built-in drivers (`BUILT_IN_DRIVERS` in `provider/builtInDrivers.ts`).
pub const BUILT_IN_DRIVERS: [&str; 11] = [
    "codex",
    "claudeAgent",
    "cursor",
    "grok",
    "fx",
    "opencode",
    "antigravity",
    "kiro",
    "pi",
    "muse",
    "acpRegistry",
];

/// The instance-to-adapter registry.
pub struct Registry {
    rows: HashMap<String, Arc<dyn ProviderAdapter>>,
    /// The adapter of a driver with no row of its own.
    fallback: Arc<dyn ProviderAdapter>,
}

impl Registry {
    /// A registry whose every driver reaches `fallback`.
    pub fn new(fallback: Arc<dyn ProviderAdapter>) -> Self {
        Self {
            rows: HashMap::new(),
            fallback,
        }
    }

    /// Routes the driver's instances to `adapter`.
    pub fn route(mut self, driver: &str, adapter: Arc<dyn ProviderAdapter>) -> Self {
        self.rows.insert(driver.to_owned(), adapter);
        self
    }

    /// The adapter of an instance of `driver`, or of an instance whose driver is not known.
    pub fn adapter(&self, driver: Option<&str>) -> &Arc<dyn ProviderAdapter> {
        driver
            .and_then(|driver| self.rows.get(driver))
            .unwrap_or(&self.fallback)
    }

    /// Every adapter the registry holds, once each.
    pub fn adapters(&self) -> Vec<Arc<dyn ProviderAdapter>> {
        let mut adapters: Vec<Arc<dyn ProviderAdapter>> = vec![self.fallback.clone()];
        for adapter in self.rows.values() {
            if !adapters.iter().any(|known| Arc::ptr_eq(known, adapter)) {
                adapters.push(adapter.clone());
            }
        }
        adapters
    }
}

/// The variable that names the drivers whose Rust adapter takes their row.
pub const RUST_ADAPTERS_VARIABLE: &str = "TERN_RUST_ADAPTERS";

/// Which drivers run on their Rust adapter instead of the bridge's: `TERN_RUST_ADAPTERS`, a
/// comma-separated list of names such as `acp` or `acp,codex`, read when the registry is built.
/// A Rust adapter stays dormant until its name is listed, so it can be compared with the bridge
/// before it takes over (`docs/server-orchestration.md`, "Rust adapters").
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RustAdapters {
    names: Vec<String>,
}

impl RustAdapters {
    /// The names in `list`, trimmed and lowercased; empty entries are skipped.
    pub fn parse(list: &str) -> Self {
        Self {
            names: list
                .split(',')
                .map(|name| name.trim().to_ascii_lowercase())
                .filter(|name| !name.is_empty())
                .collect(),
        }
    }

    /// The names in [`RUST_ADAPTERS_VARIABLE`], none when it is not set.
    pub fn from_env() -> Self {
        std::env::var(RUST_ADAPTERS_VARIABLE)
            .map(|list| Self::parse(&list))
            .unwrap_or_default()
    }

    /// Whether the adapter called `name` takes its row.
    pub fn enabled(&self, name: &str) -> bool {
        self.names
            .iter()
            .any(|known| known.eq_ignore_ascii_case(name))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::adapter::{Answer, SessionRuntime};

    struct Named(&'static str);

    impl ProviderAdapter for Named {
        fn name(&self) -> &'static str {
            self.0
        }
        fn capabilities(&self, _: &str) -> Answer {
            Box::pin(async { Ok(Value::Null) })
        }
        fn plan_selection_transition(&self, _: &str, _: Value) -> Answer {
            Box::pin(async { Ok(Value::Null) })
        }
        fn try_handle_prompt_command(&self, _: Value) -> Answer {
            Box::pin(async { Ok(Value::Null) })
        }
        fn open_session(&self, _: &str, _: Value) -> Answer<Arc<dyn SessionRuntime>> {
            Box::pin(async { Err(crate::AdapterError::Closed) })
        }
    }

    #[test]
    fn a_driver_with_its_own_row_leaves_the_fallback() {
        let bridge: Arc<dyn ProviderAdapter> = Arc::new(Named("bridge"));
        let registry = Registry::new(bridge.clone())
            .route("claudeAgent", bridge.clone())
            .route("codex", Arc::new(Named("codex")));
        assert_eq!(registry.adapter(Some("codex")).name(), "codex");
        assert_eq!(registry.adapter(Some("claudeAgent")).name(), "bridge");
        assert_eq!(registry.adapter(Some("custom")).name(), "bridge");
        assert_eq!(registry.adapter(None).name(), "bridge");
        assert_eq!(registry.adapters().len(), 2);
    }

    #[test]
    fn only_the_listed_rust_adapters_take_their_rows() {
        let listed = RustAdapters::parse(" acp , Codex,,");
        assert!(listed.enabled("acp"));
        assert!(listed.enabled("codex"));
        assert!(!listed.enabled("claude"));
        assert!(!RustAdapters::parse("").enabled("acp"));
    }
}
