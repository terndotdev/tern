//! Terminal session manager: PTY lifecycle, per-viewer grid/reply ownership, history
//! persistence, subprocess polling, and event/metadata streams.
//!
//! Ported from `upstream/apps/server/src/terminal/Manager.ts` and `OutputProtocol.ts`.

mod attach;
mod close;
mod error;
mod event;
mod grid;
mod input;
mod lifecycle;
mod open;
mod paste;
mod persist;
mod session;
mod streams;
mod subprocess;
#[cfg(test)]
mod tests;

pub use error::TerminalError;
pub use event::TerminalEvent;
pub use input::{
    AttachInput, ClearInput, CloseInput, ObserveInput, OpenInput, ResizeInput, WriteInput,
    WritePhase, decode_attach_input, decode_clear_input, decode_close_input, decode_observe_input,
    decode_open_input, decode_resize_input, decode_write_input, is_valid_env_key,
};
pub use session::SessionStatus;
pub use streams::{AttachStream, EventSubscription, MetadataSubscription};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tern_server_store::settings::{Settings, limits};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::buffer::PersistenceCursor;
use crate::ports::PortDiscovery;
use crate::process::{current_base_env, home_directory};
use crate::store::HistoryStore;
use crate::util::LockExt;
use crate::viewers::Viewers;

use self::paste::PasteSlot;
use self::persist::{PersistCommand, spawn_persist_worker};
use self::session::{SessionKey, SessionState};
use self::subprocess::QuietState;

pub const DEFAULT_HISTORY_BYTE_LIMIT: usize = 8 * 1024 * 1024;
pub const DEFAULT_SNAPSHOT_HISTORY_BYTES: usize = 512 * 1024;

pub struct TerminalManager {
    history_store: Arc<HistoryStore>,
    settings: Option<Arc<Settings>>,
    ports: Arc<PortDiscovery>,
    manager_id: String,
    app_version: String,
    sessions: Mutex<HashMap<SessionKey, SessionState>>,
    closed_keys: Mutex<HashSet<SessionKey>>,
    /// The terminals being ended after their session is gone.
    endings: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    viewers: Mutex<HashMap<String, Viewers>>,
    thread_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    subscribers: Mutex<HashMap<u64, mpsc::UnboundedSender<TerminalEvent>>>,
    next_sub_id: AtomicU64,
    next_process_instance_id: AtomicU64,
    active_pastes: Mutex<HashMap<u64, PasteSlot>>,
    /// How long a split paste may go without a write.
    paste_idle_timeout: Duration,
    persisted_cursors: Mutex<HashMap<SessionKey, PersistenceCursor>>,
    persist_locks: Mutex<HashMap<SessionKey, Arc<Mutex<()>>>>,
    persist_tx: mpsc::UnboundedSender<PersistCommand>,
    persist_rx: Mutex<Option<mpsc::UnboundedReceiver<PersistCommand>>>,
    self_weak: std::sync::OnceLock<std::sync::Weak<Self>>,
    poll_started: AtomicBool,
    quiet_sessions: Mutex<HashMap<SessionKey, QuietState>>,
    base_env: BTreeMap<String, String>,
    /// Whether `base_env` names another home than this process's.
    moved_home: bool,
}

impl TerminalManager {
    /// Live PTY roots, optionally restricted to one thread.
    pub fn process_roots(&self, thread_id: Option<&str>) -> Vec<u32> {
        self.sessions
            .lock_unpoisoned()
            .values()
            .filter(|session| thread_id.is_none_or(|id| session.thread_id == id))
            .filter_map(|session| session.pid)
            .collect()
    }

    /// Terminals and scripts that start in this process's environment.
    pub fn new(
        logs_dir: impl Into<PathBuf>,
        settings: Option<Arc<Settings>>,
        ports: Arc<PortDiscovery>,
    ) -> anyhow::Result<Arc<Self>> {
        Self::with_environment(logs_dir, settings, ports, [])
    }

    /// [`new`](Self::new), with `overrides` set (`Some`) or removed (`None`) over this process's
    /// environment for every terminal and script, as if this process had them, such as a
    /// scratch `HOME` in tests. A shell in another home than this process's leaves the user's
    /// startup files and history alone.
    pub fn with_environment(
        logs_dir: impl Into<PathBuf>,
        settings: Option<Arc<Settings>>,
        ports: Arc<PortDiscovery>,
        overrides: impl IntoIterator<Item = (String, Option<String>)>,
    ) -> anyhow::Result<Arc<Self>> {
        Self::with_paste_timeout(
            logs_dir,
            settings,
            ports,
            overrides,
            paste::PASTE_IDLE_TIMEOUT,
        )
    }

    fn with_paste_timeout(
        logs_dir: impl Into<PathBuf>,
        settings: Option<Arc<Settings>>,
        ports: Arc<PortDiscovery>,
        overrides: impl IntoIterator<Item = (String, Option<String>)>,
        paste_idle_timeout: Duration,
    ) -> anyhow::Result<Arc<Self>> {
        let mut base_env = current_base_env();
        let own_home = home_directory(&base_env);
        for (key, value) in overrides {
            match value {
                Some(value) => base_env.insert(key, value),
                None => base_env.remove(&key),
            };
        }
        let moved_home = home_directory(&base_env) != own_home;
        let history_store = Arc::new(HistoryStore::new(logs_dir, DEFAULT_HISTORY_BYTE_LIMIT)?);
        let (persist_tx, persist_rx) = mpsc::unbounded_channel();
        let manager = Arc::new(Self {
            history_store,
            settings,
            ports,
            manager_id: Uuid::new_v4().to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            sessions: Mutex::default(),
            closed_keys: Mutex::default(),
            endings: Mutex::default(),
            viewers: Mutex::default(),
            thread_locks: Mutex::default(),
            subscribers: Mutex::default(),
            next_sub_id: AtomicU64::new(1),
            next_process_instance_id: AtomicU64::new(1),
            active_pastes: Mutex::default(),
            paste_idle_timeout,
            persisted_cursors: Mutex::default(),
            persist_locks: Mutex::default(),
            persist_tx,
            persist_rx: Mutex::new(Some(persist_rx)),
            self_weak: std::sync::OnceLock::new(),
            poll_started: AtomicBool::new(false),
            quiet_sessions: Mutex::default(),
            base_env,
            moved_home,
        });
        let _ = manager.self_weak.set(Arc::downgrade(&manager));
        manager.ensure_workers_started();
        Ok(manager)
    }

    /// How many lines a terminal opened now keeps, as the user set it. Long lines reach
    /// [`DEFAULT_HISTORY_BYTE_LIMIT`] first.
    fn line_limit(&self) -> usize {
        let settings = self.settings.as_ref().map(|settings| settings.current());
        limits::TERMINAL_SCROLLBACK.always(&settings.unwrap_or_default()) as usize
    }

    fn ensure_workers_started(&self) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        if let Some(rx) = self.persist_rx.lock_unpoisoned().take()
            && let Some(weak) = self.self_weak.get()
        {
            spawn_persist_worker(weak.clone(), rx);
        }
        if let Some(weak) = self.self_weak.get()
            && let Some(manager) = weak.upgrade()
        {
            manager.ensure_subprocess_poll_loop();
        }
    }

    pub fn ports(&self) -> &Arc<PortDiscovery> {
        &self.ports
    }

    fn thread_lock(&self, thread_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.thread_locks
            .lock_unpoisoned()
            .entry(thread_id.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }
}
