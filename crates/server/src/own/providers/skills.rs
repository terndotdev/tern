//! The skills the user writes in tern (`customSkills`), kept on disk as the settings say
//! (`tern_server_provider::custom_skills`), and the agents that read them checked again once they
//! change, so their lists show what a new thread gets.

use std::path::PathBuf;
use std::sync::{Arc, Weak};

use serde_json::Value;
use tern_server_provider::custom_skills;
use tern_server_providers::Registry;

use crate::own::{Settings, spawn_boxed};

/// The drivers that read tern's skills. Antigravity reads skills only from the user's own
/// `~/.gemini`, which tern does not write.
pub(crate) const READERS: [&str; 2] = [tern_server_claude::adapter::instance::DRIVER, "codex"];

/// Writes the skills now, then again each time the settings change them, and checks the
/// instances of [`READERS`] again after a change.
pub(super) fn follow(settings: &Arc<Settings>, root: PathBuf, registry: Weak<Registry>) {
    let mut changes = settings.subscribe();
    let mut written = settings.current()["customSkills"].clone();
    spawn_boxed(Box::pin(async move {
        write(root.clone(), written.clone()).await;
        loop {
            let settings = match changes.recv().await {
                Ok(settings) => settings,
                // Only the latest settings matter.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            let skills = &settings["customSkills"];
            if *skills == written {
                continue;
            }
            written = skills.clone();
            write(root.clone(), written.clone()).await;
            let Some(registry) = registry.upgrade() else {
                return;
            };
            recheck(&registry).await;
        }
    }));
}

/// Writes `skills` to `root` off the runtime; a failure is logged, and the agents keep what the
/// folder held.
async fn write(root: PathBuf, skills: Value) {
    let written = tokio::task::spawn_blocking(move || custom_skills::write(&root, &skills)).await;
    match written {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "the custom skills could not be written"),
        Err(error) => tracing::warn!(%error, "writing the custom skills stopped"),
    }
}

/// Checks each live instance of [`READERS`] again, so its list of skills is current.
async fn recheck(registry: &Arc<Registry>) {
    let checks = registry
        .live()
        .into_iter()
        .filter(|(_, entry, _)| {
            entry["driver"]
                .as_str()
                .is_some_and(|driver| READERS.contains(&driver))
        })
        .map(|(id, _, _)| {
            let registry = registry.clone();
            async move {
                registry.refresh_instance(&id).await;
            }
        });
    futures_util::future::join_all(checks).await;
}
