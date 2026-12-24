//! The skills the user writes in tern (`customSkills`), kept on disk as the settings say
//! (`tern_server_provider::custom_skills`), and the instances of the drivers that receive them
//! checked again once they change, so their lists show what a new thread gets.

use std::path::PathBuf;
use std::sync::{Arc, Weak};

use serde_json::Value;
use tern_server_provider::custom_skills;
use tern_server_providers::Registry;

use crate::own::{Settings, spawn_boxed};

/// Writes the skills now, then again each time the settings change them, and checks the
/// instances of the drivers that receive them again after a change.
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

/// Checks each live instance of a driver that receives the skills again, so its list of skills
/// is current.
async fn recheck(registry: &Arc<Registry>) {
    let receivers = registry
        .live()
        .into_iter()
        .filter(|(_, entry, _)| {
            entry["driver"]
                .as_str()
                .and_then(|kind| registry.driver(kind))
                .is_some_and(|driver| driver.metadata().receives_custom_skills)
        })
        .map(|(id, _, _)| id)
        .collect();
    check_again(registry, receivers).await;
}

/// Checks the instances `ids` again, all at once.
pub(super) async fn check_again(registry: &Arc<Registry>, ids: Vec<String>) {
    let checks = ids.into_iter().map(|id| {
        let registry = registry.clone();
        async move {
            registry.refresh_instance(&id).await;
        }
    });
    futures_util::future::join_all(checks).await;
}
