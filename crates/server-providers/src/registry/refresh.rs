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
    /// The `PATH` providers were last built with, and when it was read.
    path: Mutex<Option<(Instant, Option<String>)>>,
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
    /// `refreshHostPath`: when the login shell's `PATH` changed since the last look, every
    /// enabled instance that found no CLI is built again, since a driver reads the environment
    /// it was built with.
    async fn refresh_host_path(&self) {
        let path = {
            let mut last = lock(&self.refresh.path);
            if last
                .as_ref()
                .is_some_and(|(read, _)| read.elapsed() < PATH_TTL)
            {
                return;
            }
            let path = (self.host.environment)().get("PATH").cloned();
            let changed = last.as_ref().is_some_and(|(_, before)| *before != path);
            *last = Some((Instant::now(), path));
            changed
        };
        if !path {
            return;
        }
        let missing: Vec<String> = self
            .current()
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["enabled"] == true && row["installed"] == false)
            .filter_map(|row| row["instanceId"].as_str().map(str::to_owned))
            .collect();
        if !missing.is_empty() {
            self.rebuild(&missing).await;
        }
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
