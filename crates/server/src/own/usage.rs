//! `server.getUsageSummary` in own mode: the provider instances the settings and the registry
//! make, handed to `tern-server-usage`, which reads the folders the user allowed.

use std::path::PathBuf;

use serde_json::Value;
use tern_protocol::usage::{
    READ_INVALID_WINDOW, READ_SCAN_FAILED, UsageReadError, UsageSummaryInput,
};
use tern_server_paths::programs;
use tern_server_providers::instances::config;
use tern_server_store::settings::Settings;
use tern_server_usage::sources::{self, Instance};

use super::{Outcome, Own};

/// The summary `input` asks for, or a `UsageReadError`.
pub async fn summary(own: &Own, input: &Value) -> Outcome {
    let input: UsageSummaryInput = serde_json::from_value(input.clone()).map_err(|error| {
        UsageReadError::new(
            READ_INVALID_WINDOW,
            format!("The usage request does not read: {error}"),
        )
        .to_value()
    })?;
    // The registry knows which drivers have a default instance and the environment provider
    // programs start with; until it has started there is nothing to read yet.
    let Some(registry) = own.providers.registry() else {
        return Err(UsageReadError::new(
            READ_SCAN_FAILED,
            "The providers are still starting. Try again in a moment.",
        )
        .to_value());
    };
    let settings = own.settings.current();
    let instances: Vec<Instance> = config::instances(&settings, &registry.default_instances())
        .into_iter()
        .map(|(id, entry)| Instance {
            enabled: config::enabled(&entry),
            id,
            entry,
        })
        .collect();
    let environment = (registry.host().environment)();
    let home = programs::home(&environment)
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .unwrap_or_default();
    let state_dir = own.state_dir();
    let resolved = sources::resolve(
        &instances,
        &sources::Host {
            home: &home,
            cwd: &own.cwd,
            environment: &environment,
            state_dir: &state_dir,
        },
    );
    own.usage
        .summary(
            input,
            resolved,
            &state_dir,
            Settings::usage_pricing(&settings),
        )
        .await
        .map(|summary| serde_json::to_value(summary).unwrap_or(Value::Null))
        .map_err(|error| error.to_value())
}
