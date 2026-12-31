//! The provider instances the settings ask for and the list of their snapshots
//! (`ProviderInstanceRegistry.ts` and `ProviderRegistry.ts`).
//!
//! - **Instances.** Each settings change reconciles the instances: one whose entry changed only
//!   in name, color or usage access stays; any other change builds it again; an entry that
//!   cannot run (a driver tern does not run, a config that does not read, a secret it cannot
//!   read, a failed start) is listed as unavailable with the reason.
//! - **The list.** Every snapshot an instance publishes replaces its row, merged with the row
//!   before (`list::merge`), and the list is published in its order. A row that changed is saved
//!   to the status cache, which stands in for an instance's first check after a restart.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use crate::driver::{CreateInput, Driver, Host, Instance, UsageAccess};
use crate::instances::config;
use crate::list::{cache, merge};
use crate::manifest::compatibility;
use crate::order::order_providers;

mod refresh;

/// How a live instance shows: the name and color it was built with, and the ones the settings
/// give it now.
struct Presentation {
    created: [Option<String>; 2],
    current: [Option<String>; 2],
    /// The driver's name, for an instance whose own name was cleared.
    default_name: Option<&'static str>,
    /// [`Metadata::receives_custom_skills`](crate::driver::Metadata::receives_custom_skills).
    receives_custom_skills: bool,
    /// Whether the server hands the driver's sessions the hooks written in its settings
    /// (`customHooks`), as `tern_protocol::hooks::AGENTS` lists it.
    receives_custom_hooks: bool,
    /// Whether the instance says where its own global skills are
    /// ([`Instance::skill_folders`]).
    manages_global_skills: bool,
    /// Whether the instance was closed, after which it lists nothing more over the one that
    /// replaced it.
    closed: bool,
}

const PRESENTATION_KEYS: [&str; 2] = ["displayName", "accentColor"];

fn presentation_of(entry: &Value) -> [Option<String>; 2] {
    PRESENTATION_KEYS.map(|key| {
        entry[key]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    })
}

impl Presentation {
    /// `withLivePresentation`: the snapshot with the name and color the instance has now, where
    /// they changed since it was built.
    fn restamp(&self, mut snapshot: Value) -> Value {
        let Some(object) = snapshot.as_object_mut() else {
            return snapshot;
        };
        if self.receives_custom_skills {
            object.insert("receivesCustomSkills".into(), Value::Bool(true));
        }
        if self.receives_custom_hooks {
            object.insert("receivesCustomHooks".into(), Value::Bool(true));
        }
        if self.manages_global_skills {
            object.insert("managesGlobalSkills".into(), Value::Bool(true));
        }
        for (index, key) in PRESENTATION_KEYS.iter().enumerate() {
            if self.current[index] == self.created[index] {
                continue;
            }
            let stamped = self.current[index].clone().or_else(|| {
                (index == 0)
                    .then(|| self.default_name.map(str::to_owned))
                    .flatten()
            });
            match stamped {
                Some(value) => {
                    object.insert((*key).into(), Value::String(value));
                }
                None => {
                    object.shift_remove(*key);
                }
            }
        }
        snapshot
    }
}

struct Live {
    id: String,
    entry: Value,
    instance: Arc<dyn Instance>,
    usage_access: UsageAccess,
    presentation: Arc<Mutex<Presentation>>,
    follow: tokio::task::AbortHandle,
}

/// A row for the list: an instance that was built or renamed.
struct Listing {
    instance: Arc<dyn Instance>,
    presentation: Arc<Mutex<Presentation>>,
    /// The status saved before the server started, which stands in until the first check.
    cached: Option<Value>,
    /// Whether the row is saved also before the first check.
    save: bool,
}

struct Unavailable {
    id: String,
    entry: Value,
    snapshot: Value,
    /// Waiting on a secret it could not read: not built again on an unrelated settings change.
    parked: bool,
}

#[derive(Default)]
struct Instances {
    live: Vec<Live>,
    unavailable: Vec<Unavailable>,
}

/// What became of an entry.
enum Built {
    Live(Box<Live>),
    Unavailable(Unavailable),
}

pub struct Registry {
    host: Arc<Host>,
    drivers: Vec<Arc<dyn Driver>>,
    me: Weak<Registry>,
    /// One reconcile at a time.
    reconciling: tokio::sync::Mutex<()>,
    instances: Mutex<Instances>,
    /// The providers, in order, as the config stream sends them.
    list: watch::Sender<Value>,
    /// Bumped whenever the live instances change, for streams that follow one instance.
    instance_changes: watch::Sender<u64>,
    /// Whether [`Registry::start`] has built the instances the settings asked for then.
    started: watch::Sender<bool>,
    /// Rows to save, in the order they changed.
    saves: mpsc::UnboundedSender<Value>,
    refresh: refresh::Passes,
    /// Whether a manifest fetch for the compatibility ratings runs.
    rating: std::sync::atomic::AtomicBool,
    tasks: Mutex<Vec<tokio::task::AbortHandle>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn now() -> String {
    tern_server_wire::time::format_iso(jiff::Timestamp::now())
}

impl Registry {
    /// A registry of `drivers`' instances. Nothing runs until [`Registry::start`].
    pub fn new(host: Arc<Host>, drivers: Vec<Arc<dyn Driver>>) -> Arc<Self> {
        let (saves, writes) = mpsc::unbounded_channel();
        let registry = Arc::new_cyclic(|me| Self {
            host: host.clone(),
            drivers,
            me: me.clone(),
            reconciling: tokio::sync::Mutex::new(()),
            instances: Mutex::new(Instances::default()),
            list: watch::channel(json!([])).0,
            instance_changes: watch::channel(0).0,
            started: watch::channel(false).0,
            saves,
            refresh: refresh::Passes::default(),
            rating: std::sync::atomic::AtomicBool::new(false),
            tasks: Mutex::new(Vec::new()),
        });
        let writer = tokio::spawn(save_rows(host.status_cache_dir(), writes));
        lock(&registry.tasks).push(writer.abort_handle());
        registry
    }

    /// Builds the instances the settings ask for, the list from what each last showed, and
    /// follows the settings from now on.
    pub fn start(self: &Arc<Self>) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            // Subscribed before the first read, so no change falls between.
            let changes = self.host.settings.subscribe();
            self.reconcile(&self.host.settings(), true, &[]).await;
            self.started.send_replace(true);
            let watcher = tokio::spawn(follow_settings(self.me.clone(), changes));
            lock(&self.tasks).push(watcher.abort_handle());
        })
    }

    /// Waits until [`Registry::start`] has built the instances, as upstream's registry has them
    /// before the server answers; a turn or a sign-in that came earlier would find none.
    pub async fn ready(&self) {
        let mut started = self.started.subscribe();
        // The sender lives as long as `self`, so the wait ends only when the start does.
        let _ = started.wait_for(|started| *started).await;
    }

    /// Stops every instance and what the registry runs.
    pub fn close(&self) {
        for task in lock(&self.tasks).drain(..) {
            task.abort();
        }
        let live = std::mem::take(&mut lock(&self.instances).live);
        for live in live {
            close(&live);
        }
    }

    /// The providers as the config snapshot carries them.
    pub fn current(&self) -> Value {
        self.list.borrow().clone()
    }

    /// Each change of the providers, from now on.
    pub fn changes(&self) -> watch::Receiver<Value> {
        self.list.subscribe()
    }

    /// Each change of the live instances, from now on.
    pub fn instance_changes(&self) -> watch::Receiver<u64> {
        self.instance_changes.subscribe()
    }

    /// The live instance `id`.
    pub fn instance(&self, id: &str) -> Option<Arc<dyn Instance>> {
        lock(&self.instances)
            .live
            .iter()
            .find(|live| live.id == id)
            .map(|live| live.instance.clone())
    }

    /// Every live instance with its id and its entry in the settings.
    pub fn live(&self) -> Vec<(String, Value, Arc<dyn Instance>)> {
        lock(&self.instances)
            .live
            .iter()
            .map(|live| (live.id.clone(), live.entry.clone(), live.instance.clone()))
            .collect()
    }

    pub fn host(&self) -> &Arc<Host> {
        &self.host
    }

    /// The registered driver of `kind`.
    pub fn driver(&self, kind: &str) -> Option<Arc<dyn Driver>> {
        self.drivers
            .iter()
            .find(|driver| driver.kind() == kind)
            .cloned()
    }

    /// The drivers whose default instance is listed without settings.
    pub fn default_instances(&self) -> Vec<&'static str> {
        self.drivers
            .iter()
            .filter(|driver| driver.metadata().has_default_instance)
            .map(|driver| driver.kind())
            .collect()
    }

    /// The effective entries, including built-in instances the settings leave out.
    pub(crate) fn configured_instances(&self, settings: &Value) -> Vec<(String, Value)> {
        let mut entries = config::instances(settings, &self.default_instances());
        for (_, entry) in &mut entries {
            self.host.settings.apply_provider_defaults(entry);
        }
        entries
    }

    /// Builds the instances again from the settings now; `rebuild` names instances to build
    /// again even when their entries did not change.
    pub fn rebuild<'a>(&'a self, rebuild: &'a [String]) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.reconcile(&self.host.settings(), false, rebuild).await })
    }

    /// `reconcile`: the live and unavailable instances made to match `settings`.
    async fn reconcile(&self, settings: &Value, boot: bool, rebuild: &[String]) {
        let _reconciling = self.reconciling.lock().await;
        let wanted = self.configured_instances(settings);
        // Instances that leave or change go first, so no instance runs twice; the ones that stay
        // stay reachable while the others are built.
        let (replaced, previous_unavailable) = {
            let mut instances = lock(&self.instances);
            let (kept, replaced): (Vec<Live>, Vec<Live>) = std::mem::take(&mut instances.live)
                .into_iter()
                .partition(|live| {
                    wanted
                        .iter()
                        .find(|(id, _)| *id == live.id)
                        .is_some_and(|(_, entry)| {
                            !rebuild.contains(&live.id) && config::runtime_equal(&live.entry, entry)
                        })
                });
            instances.live = kept;
            (replaced, std::mem::take(&mut instances.unavailable))
        };
        let instance_set_changed = !replaced.is_empty();
        for live in &replaced {
            close(live);
        }
        let mut live = Vec::new();
        let mut unavailable = Vec::new();
        let mut renamed = Vec::new();
        let mut added = Vec::new();
        for (id, entry) in &wanted {
            let kept = {
                let mut instances = lock(&self.instances);
                let index = instances.live.iter().position(|live| live.id == *id);
                index.map(|index| instances.live.swap_remove(index))
            };
            if let Some(mut kept_live) = kept {
                if kept_live.entry != *entry {
                    {
                        let mut presentation = lock(&kept_live.presentation);
                        presentation.current = presentation_of(entry);
                    }
                    let allowed = entry["usageAccess"] == "allowed";
                    if allowed != kept_live.usage_access.allowed() {
                        kept_live.usage_access.set(allowed);
                        let instance = kept_live.instance.clone();
                        tokio::spawn(async move { instance.snapshot().refresh_usage().await });
                    }
                    kept_live.entry = entry.clone();
                    renamed.push(kept_live.id.clone());
                }
                live.push(kept_live);
                continue;
            }
            if let Some(parked) = previous_unavailable
                .iter()
                .find(|parked| parked.id == *id && parked.parked && parked.entry == *entry)
                .filter(|_| !rebuild.contains(id))
            {
                unavailable.push(Unavailable {
                    id: parked.id.clone(),
                    entry: parked.entry.clone(),
                    snapshot: parked.snapshot.clone(),
                    parked: true,
                });
                continue;
            }
            match self.build(id, entry).await {
                Built::Live(built) => {
                    added.push(built.id.clone());
                    live.push(*built);
                }
                Built::Unavailable(built) => unavailable.push(built),
            }
        }
        let unavailable_rows: Vec<Value> = unavailable
            .iter()
            .map(|entry| entry.snapshot.clone())
            .collect();
        let known: Vec<String> = live
            .iter()
            .map(|live| live.id.clone())
            .chain(unavailable.iter().map(|entry| entry.id.clone()))
            .collect();
        let rows = live
            .iter()
            .filter(|live| added.contains(&live.id) || renamed.contains(&live.id))
            .map(|live| Listing {
                instance: live.instance.clone(),
                presentation: live.presentation.clone(),
                cached: boot
                    .then(|| cache::read(&self.host.status_cache_dir(), &live.id))
                    .flatten(),
                save: !boot,
            })
            .collect();
        {
            let mut instances = lock(&self.instances);
            instances.live = live;
            instances.unavailable = unavailable;
        }
        if instance_set_changed || !added.is_empty() {
            self.instance_changes.send_modify(|version| *version += 1);
        }
        self.publish_rows(rows, unavailable_rows, &known);
    }

    /// `buildEntry`: a live instance, or why the entry cannot run.
    async fn build(&self, id: &str, entry: &Value) -> Built {
        let driver_kind = entry["driver"].as_str().unwrap_or_default();
        let unavailable = |reason: String, parked: bool| {
            Built::Unavailable(Unavailable {
                id: id.to_owned(),
                entry: entry.clone(),
                snapshot: config::unavailable(id, entry, &reason, &now()),
                parked,
            })
        };
        let Some(driver) = self
            .drivers
            .iter()
            .find(|driver| driver.kind() == driver_kind)
        else {
            return unavailable(
                format!("Driver '{driver_kind}' is not registered in this build."),
                false,
            );
        };
        if let Some(reason) = driver.blocked(entry) {
            return unavailable(reason, false);
        }
        let config = if entry["config"].is_object() {
            entry["config"].clone()
        } else {
            json!({})
        };
        if let Err(detail) = driver.check_config(&config) {
            return unavailable(
                format!("Invalid config for instance '{id}': {detail}"),
                false,
            );
        }
        let enabled = if entry["enabled"] == false || config["enabled"] == false {
            false
        } else {
            entry["enabled"]
                .as_bool()
                .or(config["enabled"].as_bool())
                .unwrap_or(driver.metadata().enabled_by_default)
        };
        let secrets = config::secret_references(entry);
        if enabled && !secrets.is_empty() {
            return unavailable(
                format!(
                    "Could not read {} from its secret provider. Unlock it, then refresh.",
                    secrets.join(", ")
                ),
                true,
            );
        }
        let presentation = presentation_of(entry);
        let usage_access = UsageAccess::new(entry["usageAccess"] == "allowed");
        let created = driver
            .create(CreateInput {
                instance_id: id.to_owned(),
                display_name: presentation[0].clone(),
                accent_color: presentation[1].clone(),
                environment: entry["environment"].clone(),
                enabled,
                usage_access: usage_access.clone(),
                config,
                host: self.host.clone(),
            })
            .await;
        let instance = match created {
            Ok(instance) => instance,
            Err(detail) => {
                return unavailable(
                    format!("Driver '{driver_kind}' failed to create instance: {detail}"),
                    false,
                );
            }
        };
        let presentation = Arc::new(Mutex::new(Presentation {
            created: presentation.clone(),
            current: presentation,
            default_name: (!driver.metadata().snapshot_omits_display_name)
                .then_some(driver.metadata().display_name),
            receives_custom_skills: driver.metadata().receives_custom_skills,
            receives_custom_hooks: tern_protocol::hooks::agent(driver.kind()).is_some(),
            manages_global_skills: !instance.skill_folders().is_empty(),
            closed: false,
        }));
        // Subscribed here and not in the task, which may first run after a check has ended.
        let follow = tokio::spawn(follow_instance(
            self.me.clone(),
            instance.snapshot().subscribe(),
            instance.clone(),
            presentation.clone(),
        ));
        instance.snapshot().start();
        Built::Live(Box::new(Live {
            id: id.to_owned(),
            entry: entry.clone(),
            instance,
            usage_access,
            presentation,
            follow: follow.abort_handle(),
        }))
    }

    /// The live instance `id`'s snapshot as the list shows it.
    pub(crate) fn row_of(&self, id: &str, instance: &Arc<dyn Instance>) -> Option<Value> {
        let instances = lock(&self.instances);
        let live = instances
            .live
            .iter()
            .find(|live| live.id == id && Arc::ptr_eq(&live.instance, instance))?;
        Some(lock(&live.presentation).restamp(instance.snapshot().get()))
    }

    /// `upsertProviders`: `rows` merged into the list, the unavailable rows replaced, rows of
    /// instances not in `known` dropped, and the list published when it changed. The rows are
    /// read and saved as [`Registry::sync_row`] does.
    fn publish_rows(&self, rows: Vec<Listing>, unavailable: Vec<Value>, known: &[String]) {
        self.list.send_if_modified(|list| {
            let before = list.clone();
            let mut providers: Vec<Value> = list.as_array().cloned().unwrap_or_default();
            providers.retain(|row| known.iter().any(|id| row["instanceId"] == **id));
            for row in unavailable {
                upsert_row(&mut providers, row, true);
            }
            let mut touched = Vec::new();
            for listing in rows {
                let (snapshot, checked) = listing.instance.snapshot().latest();
                let row = lock(&listing.presentation).restamp(snapshot);
                if checked || listing.save {
                    touched.push(row["instanceId"].clone());
                }
                let cached = listing.cached.map(|cached| cache::hydrate(&cached, &row));
                let stands_in = cached.is_some() && !checked;
                // Under a check that has ended too, which keeps the models it could not list.
                if let Some(cached) = cached {
                    upsert_row(&mut providers, cached, false);
                }
                if !stands_in {
                    upsert_row(&mut providers, row, false);
                }
            }
            order_providers(&mut providers);
            self.rate(&mut providers);
            for row in &providers {
                if touched.contains(&row["instanceId"]) {
                    let _ = self.saves.send(row.clone());
                }
            }
            *list = Value::Array(providers);
            *list != before
        });
        self.refresh_ratings();
    }

    /// An instance's row, merged into the list and saved when it changed.
    ///
    /// `read` runs while the list is locked, and the row is handed to the writer before the list
    /// is let go. A row read or saved outside could replace a newer one.
    pub(crate) fn sync_row(&self, read: impl FnOnce() -> Option<Value>) {
        self.list.send_if_modified(|list| {
            let Some(row) = read() else {
                return false;
            };
            let mut providers: Vec<Value> = list.as_array().cloned().unwrap_or_default();
            let id = row["instanceId"].clone();
            let previous = providers
                .iter()
                .find(|known| known["instanceId"] == id)
                .cloned();
            upsert_row(&mut providers, row, false);
            order_providers(&mut providers);
            self.rate(&mut providers);
            let merged = providers
                .iter()
                .find(|known| known["instanceId"] == id)
                .cloned();
            if previous == merged {
                return false;
            }
            *list = Value::Array(providers);
            if let Some(row) = merged {
                let _ = self.saves.send(row);
            }
            true
        });
        self.refresh_ratings();
    }

    /// `classifyCompatibility`: each row rated against the manifest now.
    fn rate(&self, providers: &mut [Value]) {
        let manifest = self.host.manifest.current();
        let bundled = crate::manifest::bundled();
        for row in providers.iter_mut() {
            *row = compatibility::apply(row, &manifest["compatibility"], &bundled["compatibility"]);
        }
    }

    /// `refreshCompatibility`: fetches a newer manifest if the hour is up, then rates the list
    /// again; one at a time.
    pub(crate) fn refresh_ratings(&self) {
        use std::sync::atomic::Ordering;
        if self.rating.swap(true, Ordering::SeqCst) {
            return;
        }
        let registry = self.me.clone();
        let manifest = self.host.manifest.clone();
        tokio::spawn(async move {
            manifest.refresh(crate::manifest::Refresh::Hourly).await;
            let Some(registry) = registry.upgrade() else {
                return;
            };
            registry.list.send_if_modified(|list| {
                let mut providers: Vec<Value> = list.as_array().cloned().unwrap_or_default();
                registry.rate(&mut providers);
                let rated = Value::Array(providers);
                let changed = *list != rated;
                *list = rated;
                changed
            });
            registry.rating.store(false, Ordering::SeqCst);
        });
    }
}

/// Replaces `row`'s instance's row (merged unless `replace`), or adds it.
fn upsert_row(providers: &mut Vec<Value>, row: Value, replace: bool) {
    let position = providers
        .iter()
        .position(|known| known["instanceId"] == row["instanceId"]);
    let mut merged = if replace {
        row
    } else {
        merge::merge(position.map(|index| &providers[index]), &row)
    };
    if let Some(object) = merged.as_object_mut() {
        object.shift_remove("updateState");
    }
    match position {
        Some(index) => providers[index] = merged,
        None => providers.push(merged),
    }
}

fn close(live: &Live) {
    // Aborting does not stop a row that is being listed on another thread.
    lock(&live.presentation).closed = true;
    live.follow.abort();
    live.instance.snapshot().close();
    if let Some(auth) = live.instance.auth() {
        auth.close();
    }
    live.instance.close();
}

/// Lists `instance` again on each of its `changes`, while it is live.
async fn follow_instance(
    registry: Weak<Registry>,
    mut changes: watch::Receiver<Value>,
    instance: Arc<dyn Instance>,
    presentation: Arc<Mutex<Presentation>>,
) {
    while changes.changed().await.is_ok() {
        let Some(registry) = registry.upgrade() else {
            return;
        };
        registry.sync_row(|| {
            let presentation = lock(&presentation);
            (!presentation.closed).then(|| presentation.restamp(instance.snapshot().get()))
        });
    }
}

/// Reconciles the instances on every settings change, reading the settings again each time,
/// since a change may be older than the read before it.
async fn follow_settings(
    registry: Weak<Registry>,
    mut changes: tokio::sync::broadcast::Receiver<Value>,
) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match changes.recv().await {
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return,
        }
        let Some(registry) = registry.upgrade() else {
            return;
        };
        let settings = registry.host.settings();
        registry.reconcile(&settings, false, &[]).await;
    }
}

/// Saves each changed row to the status cache, one at a time and in order.
async fn save_rows(dir: std::path::PathBuf, mut rows: mpsc::UnboundedReceiver<Value>) {
    while let Some(row) = rows.recv().await {
        // Rows that changed again while one was written are saved once, as they are last.
        let mut latest: HashMap<String, Value> = HashMap::new();
        let mut order = Vec::new();
        let mut push = |row: Value| {
            let id = row["instanceId"].as_str().unwrap_or_default().to_owned();
            if !latest.contains_key(&id) {
                order.push(id.clone());
            }
            latest.insert(id, row);
        };
        push(row);
        while let Ok(row) = rows.try_recv() {
            push(row);
        }
        let dir = dir.clone();
        let batch: Vec<Value> = order
            .into_iter()
            .filter_map(|id| latest.remove(&id))
            .collect();
        let _ = tokio::task::spawn_blocking(move || {
            for row in &batch {
                cache::write(&dir, row);
            }
        })
        .await;
    }
}

#[cfg(test)]
mod tests;
