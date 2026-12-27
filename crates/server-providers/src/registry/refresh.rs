//! Checking providers on request (`refresh`, `refreshInstance`, `refreshUsageLimits` in
//! `ProviderRegistry.ts`). A pass over every instance is shared: a request that comes while one
//! runs waits for it, and a request that goes away does not stop it.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::{BoxFuture, FutureExt, Shared};
use serde_json::Value;

use super::{Registry, lock};
use crate::driver::Instance;

type Pass = Shared<BoxFuture<'static, ()>>;

/// How long a read of the login shell's `PATH` stands.
const PATH_TTL: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Passes {
    all: Mutex<Option<Pass>>,
    usage: Mutex<Option<Pass>>,
    /// When the login shell was last read again.
    path_read: tokio::sync::Mutex<Option<Instant>>,
}

/// The pass in `slot`, or a new one running `work` until it ends.
fn join(slot: &'static str, passes: &Mutex<Option<Pass>>, work: BoxFuture<'static, ()>) -> Pass {
    let mut current = lock(passes);
    if let Some(pass) = current.as_ref() {
        return pass.clone();
    }
    let task = tokio::spawn(work);
    let pass: Pass = async move {
        if let Err(error) = task.await
            && error.is_panic()
        {
            tracing::warn!(slot, "a provider refresh pass panicked");
        }
    }
    .boxed()
    .shared();
    *current = Some(pass.clone());
    pass
}

impl Registry {
    /// `refreshHostPath`: while an enabled instance finds no CLI, the login shell is read again,
    /// and when its `PATH` changed every such instance is built again, since a driver reads the
    /// environment it was built with.
    async fn refresh_host_path(&self) {
        // Held over the read and the builds, so a request that comes meanwhile checks the
        // instances built for the new `PATH`.
        let mut last = self.refresh.path_read.lock().await;
        // A CLI installed where the driver looks besides `PATH`, as Anthropic's installer puts
        // Claude Code in `~/.local/bin`, leaves `PATH` as it was.
        let installed = self.installed_since();
        if !installed.is_empty() {
            self.rebuild(&installed).await;
        }
        if last.is_some_and(|read| read.elapsed() < PATH_TTL) || self.without_cli().is_empty() {
            return;
        }
        let path = || (self.host.environment)().get("PATH").cloned();
        let before = path();
        (self.host.reread_environment)().await;
        *last = Some(Instant::now());
        if path() == before {
            return;
        }
        let missing = self.without_cli();
        if !missing.is_empty() {
            self.rebuild(&missing).await;
        }
    }

    /// The instances without a CLI whose driver now finds one off `PATH`.
    fn installed_since(&self) -> Vec<String> {
        let missing = self.without_cli();
        self.live()
            .into_iter()
            .filter(|(id, _, instance)| missing.contains(id) && instance.cli_installed_since())
            .map(|(id, _, _)| id)
            .collect()
    }

    /// The enabled instances whose CLI the last check did not find.
    fn without_cli(&self) -> Vec<String> {
        self.current()
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["enabled"] == true && row["installed"] == false)
            .filter_map(|row| row["instanceId"].as_str().map(str::to_owned))
            .collect()
    }

    /// `refreshOneSource`: a full check of `instance`, listed unless it was replaced meanwhile.
    async fn refresh_one(self: &Arc<Self>, id: String, instance: Arc<dyn Instance>) {
        instance.snapshot().refresh().await;
        if let Some(row) = self.row_of(&id, &instance) {
            self.sync_row(row);
        }
    }

    /// Checks every instance, or joins the pass that does; answers the list after it.
    pub fn refresh_all(self: &Arc<Self>) -> BoxFuture<'_, Value> {
        Box::pin(async move {
            self.refresh_host_path().await;
            let registry = self.clone();
            let work = async move {
                let checks = registry
                    .live()
                    .into_iter()
                    .map(|(id, _, instance)| registry.refresh_one(id, instance));
                futures_util::future::join_all(checks).await;
                *lock(&registry.refresh.all) = None;
            };
            join("all", &self.refresh.all, work.boxed()).await;
            self.current()
        })
    }

    /// Checks instance `id`; an unknown id answers the list as it is.
    pub fn refresh_instance<'a>(self: &'a Arc<Self>, id: &'a str) -> BoxFuture<'a, Value> {
        Box::pin(async move {
            self.refresh_host_path().await;
            // A missing local command at startup has no live instance to
            // refresh. Retry this exact entry after the user fixes the file.
            let retry_local = lock(&self.instances).unavailable.iter().any(|item| {
                item.id == id
                    && item.entry["driver"] == crate::drivers::acp_registry::DRIVER
                    && item.entry["config"]["source"] == "local"
                    && !item.parked
            });
            if retry_local {
                self.rebuild(&[id.to_owned()]).await;
            }
            if let Some(instance) = self.instance(id) {
                let registry = self.clone();
                let id = id.to_owned();
                // Detached, so the check completes and lists even if the request goes away.
                let _ = tokio::spawn(async move { registry.refresh_one(id, instance).await }).await;
            }
            self.current()
        })
    }

    /// `refreshUsageLimits`: reads the usage limits of instance `id`, or of every instance in
    /// one shared pass. A successful turn can defer to the session's own usage report.
    pub fn refresh_usage<'a>(
        self: &'a Arc<Self>,
        id: Option<&'a str>,
        unless_reported_since: Option<Instant>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let refresh = move |registry: Arc<Registry>,
                                id: String,
                                instance: Arc<dyn Instance>| async move {
                if instance.snapshot().get()["enabled"] != true {
                    return;
                }
                instance
                    .snapshot()
                    .refresh_usage_unless_reported(unless_reported_since)
                    .await;
                if let Some(row) = registry.row_of(&id, &instance) {
                    registry.sync_row(row);
                }
            };
            match id {
                Some(id) => {
                    if let Some(instance) = self.instance(id) {
                        let task = tokio::spawn(refresh(self.clone(), id.to_owned(), instance));
                        let _ = task.await;
                    }
                }
                None => {
                    let registry = self.clone();
                    let work = async move {
                        let reads = registry
                            .live()
                            .into_iter()
                            .map(|(id, _, instance)| refresh(registry.clone(), id, instance));
                        futures_util::future::join_all(reads).await;
                        *lock(&registry.refresh.usage) = None;
                    };
                    join("usage", &self.refresh.usage, work.boxed()).await;
                }
            }
        })
    }
}
