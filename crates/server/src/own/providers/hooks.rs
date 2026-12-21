//! The hooks the user writes in tern (`customHooks`), kept on disk in each agent's format as the
//! settings say (`tern_server_provider::custom_hooks`). Sessions read them as they start, so a
//! change reaches the next thread and needs no check of the instances.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use tern_server_provider::custom_hooks;

use crate::own::{Settings, spawn_boxed};

/// Writes the hooks now, then again each time the settings change them.
pub(super) fn follow(settings: &Arc<Settings>, root: PathBuf) {
    let mut changes = settings.subscribe();
    let mut written = settings.current()["customHooks"].clone();
    spawn_boxed(Box::pin(async move {
        write(root.clone(), written.clone()).await;
        loop {
            let settings = match changes.recv().await {
                Ok(settings) => settings,
                // Only the latest settings matter.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            let hooks = &settings["customHooks"];
            if *hooks == written {
                continue;
            }
            written = hooks.clone();
            write(root.clone(), written.clone()).await;
        }
    }));
}

/// Writes `hooks` to `root` off the runtime; a failure is logged, and the agents keep what the
/// folder held.
async fn write(root: PathBuf, hooks: Value) {
    let written = tokio::task::spawn_blocking(move || custom_hooks::write(&root, &hooks)).await;
    match written {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "the custom hooks could not be written"),
        Err(error) => tracing::warn!(%error, "writing the custom hooks stopped"),
    }
}
