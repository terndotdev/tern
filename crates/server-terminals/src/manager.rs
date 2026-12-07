//! Terminal session manager: PTY lifecycle, per-viewer grid/reply ownership, history
//! persistence, subprocess polling, and event/metadata streams.
//!
//! Ported from `upstream/apps/server/src/terminal/Manager.ts` and `OutputProtocol.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_server_store::settings::Settings;
use tokio::sync::{Notify, mpsc, oneshot};
use uuid::Uuid;

use crate::buffer::{History, PersistenceCursor};
use crate::ports::PortDiscovery;
use crate::process::{
    create_spawn_env, current_base_env, escalate_kill, home_directory, inspect_terminal_subprocess,
    probe_shell_executable, resolve_provider_instance_env, resolve_shell_candidates,
    snapshot_process_table,
};
use crate::pty::{PtyEvent, PtyHandle};
use crate::sanitize::{
    neutralize_inherited_history, sanitize_history_chunk, snapshot_history, wire_label,
};
use crate::store::HistoryStore;
use crate::viewers::{Grid, Viewers};

pub const DEFAULT_HISTORY_LINE_LIMIT: usize = 5_000;
pub const DEFAULT_HISTORY_BYTE_LIMIT: usize = 8 * 1024 * 1024;
pub const DEFAULT_SNAPSHOT_HISTORY_BYTES: usize = 512 * 1024;
const DEFAULT_OPEN_COLS: u16 = 120;
const DEFAULT_OPEN_ROWS: u16 = 30;
const MAX_COLS: u16 = 1000;
const MAX_ROWS: u16 = 500;
const MAX_TERMINAL_ID_UNITS: usize = 128;
const WRITE_MAX_UNITS: usize = 65_536;
const MAX_ENV_PROPS: usize = 128;
const MAX_ENV_VALUE_UNITS: usize = 8_192;
const MAX_RETAINED_INACTIVE_SESSIONS: usize = 128;
const PERSIST_DEBOUNCE: Duration = Duration::from_millis(250);
const SUBPROCESS_POLL_INTERVAL: Duration = Duration::from_millis(1_000);
const MAX_SUBPROCESS_POLL_INTERVAL: Duration = Duration::from_millis(60_000);
const QUIET_SUBPROCESS_TICKS: u32 = 30;
const STEADY_SUBPROCESS_TICKS: u32 = 5;
const PASTE_IDLE_TIMEOUT: Duration = Duration::from_millis(15_000);
const BRACKETED_PASTE_START: &str = "\x1b[200~";
const BRACKETED_PASTE_END: &str = "\x1b[201~";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionStatus {
    Starting,
    Running,
    Exited,
    Error,
}

#[derive(Clone, Debug)]
pub struct OpenInput {
    pub thread_id: String,
    pub terminal_id: String,
    pub cwd: String,
    pub worktree_path: Option<String>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub env: Option<BTreeMap<String, String>>,
    pub provider_instance_id: Option<String>,
    pub stop_on_settle: bool,
}

#[derive(Clone, Debug)]
pub struct AttachInput {
    pub thread_id: String,
    pub terminal_id: String,
    pub cwd: Option<String>,
    pub worktree_path: Option<String>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub env: Option<BTreeMap<String, String>>,
    pub provider_instance_id: Option<String>,
    pub stop_on_settle: Option<bool>,
    pub restart_if_not_running: bool,
    pub resume: bool,
    pub max_history_bytes: Option<usize>,
    pub supports_snapshot_sequence_state: bool,
}

#[derive(Clone, Debug)]
pub struct ObserveInput {
    pub thread_id: String,
    pub terminal_id: String,
    pub supports_snapshot_sequence_state: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WritePhase {
    Start,
    Continue,
    End,
    Abort,
}

#[derive(Clone, Debug)]
pub struct WriteInput {
    pub thread_id: String,
    pub terminal_id: String,
    pub data: String,
    pub bracketed_paste: Option<WritePhase>,
    pub plain_write: Option<WritePhase>,
    pub binary: bool,
    pub reply: bool,
    pub expected_pid: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct ResizeInput {
    pub thread_id: String,
    pub terminal_id: String,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, Debug)]
pub struct ClearInput {
    pub thread_id: String,
    pub terminal_id: String,
}

#[derive(Clone, Debug)]
pub struct CloseInput {
    pub thread_id: String,
    pub terminal_id: Option<String>,
    pub delete_history: bool,
}

#[derive(Clone, Debug)]
pub enum TerminalError {
    CwdNotFound {
        cwd: String,
    },
    CwdNotDirectory {
        cwd: String,
    },
    CwdStat {
        cwd: String,
        cause: String,
    },
    History {
        operation: &'static str,
        thread_id: String,
        terminal_id: String,
        cause: String,
    },
    SessionLookup {
        thread_id: String,
        terminal_id: String,
    },
    ProviderInstanceNotFound {
        provider_instance_id: String,
    },
    ProviderEnvironment {
        provider_instance_id: String,
        cause: String,
    },
    NotRunning {
        thread_id: String,
        terminal_id: String,
    },
    ProcessChanged,
    Write {
        thread_id: String,
        terminal_id: String,
        terminal_pid: u32,
        cause: String,
    },
    Resize {
        thread_id: String,
        terminal_id: String,
        terminal_pid: u32,
        cols: u16,
        rows: u16,
        cause: String,
    },
    Defect(String),
}

impl TerminalError {
    pub fn to_wire_json(&self) -> Value {
        match self {
            Self::CwdNotFound { cwd } => json!({
                "_tag": "TerminalCwdNotFoundError",
                "cwd": cwd,
                "message": format!("Terminal folder does not exist: {cwd}. Restore the folder at this path before retrying."),
            }),
            Self::CwdNotDirectory { cwd } => json!({
                "_tag": "TerminalCwdNotDirectoryError",
                "cwd": cwd,
                "message": format!("Terminal cwd is not a directory: {cwd}"),
            }),
            Self::CwdStat { cwd, cause } => json!({
                "_tag": "TerminalCwdStatError",
                "cwd": cwd,
                "cause": cause,
                "message": format!("Failed to access terminal cwd: {cwd}"),
            }),
            Self::History {
                operation,
                thread_id,
                terminal_id,
                cause,
            } => json!({
                "_tag": "TerminalHistoryError",
                "operation": operation,
                "threadId": thread_id,
                "terminalId": terminal_id,
                "cause": cause,
                "message": format!("Failed to {operation} terminal history for thread: {thread_id}, terminal: {terminal_id}"),
            }),
            Self::SessionLookup {
                thread_id,
                terminal_id,
            } => json!({
                "_tag": "TerminalSessionLookupError",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "message": format!("Unknown terminal thread: {thread_id}, terminal: {terminal_id}"),
            }),
            Self::ProviderInstanceNotFound {
                provider_instance_id,
            } => json!({
                "_tag": "TerminalProviderInstanceNotFoundError",
                "providerInstanceId": provider_instance_id,
                "message": format!("Provider instance is not available: {provider_instance_id}"),
            }),
            Self::ProviderEnvironment {
                provider_instance_id,
                cause,
            } => json!({
                "_tag": "TerminalProviderEnvironmentError",
                "providerInstanceId": provider_instance_id,
                "cause": cause,
                "message": format!("Could not prepare the terminal environment for provider instance: {provider_instance_id}"),
            }),
            Self::NotRunning {
                thread_id,
                terminal_id,
            } => json!({
                "_tag": "TerminalNotRunningError",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "message": format!("Terminal is not running for thread: {thread_id}, terminal: {terminal_id}"),
            }),
            Self::ProcessChanged => json!({
                "_tag": "TerminalProcessChangedError",
                "message": "",
            }),
            Self::Write {
                thread_id,
                terminal_id,
                terminal_pid,
                cause,
            } => json!({
                "_tag": "TerminalWriteError",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "terminalPid": terminal_pid,
                "cause": cause,
                "message": format!("Failed to write to terminal for thread: {thread_id}, terminal: {terminal_id}, PID: {terminal_pid}"),
            }),
            Self::Resize {
                thread_id,
                terminal_id,
                terminal_pid,
                cols,
                rows,
                cause,
            } => json!({
                "_tag": "TerminalResizeError",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "terminalPid": terminal_pid,
                "cols": cols,
                "rows": rows,
                "cause": cause,
                "message": format!("Failed to resize terminal for thread: {thread_id}, terminal: {terminal_id}, PID: {terminal_pid} to {cols}x{rows}"),
            }),
            Self::Defect(msg) => json!({
                "_tag": "Defect",
                "message": msg,
            }),
        }
    }
}

#[derive(Clone, Debug)]
pub enum TerminalEvent {
    Started {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        snapshot: Value,
    },
    Output {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        data: String,
    },
    Exited {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        exit_code: Option<i64>,
        exit_signal: Option<i64>,
    },
    Closed {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
    },
    Error {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        message: String,
    },
    Cleared {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        pending_control_sequence: String,
    },
    Restarted {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        snapshot: Value,
    },
    Activity {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        has_running_subprocess: bool,
        label: String,
        cols: Option<u16>,
        rows: Option<u16>,
    },
}

impl TerminalEvent {
    pub fn thread_id(&self) -> &str {
        match self {
            Self::Started { thread_id, .. }
            | Self::Output { thread_id, .. }
            | Self::Exited { thread_id, .. }
            | Self::Closed { thread_id, .. }
            | Self::Error { thread_id, .. }
            | Self::Cleared { thread_id, .. }
            | Self::Restarted { thread_id, .. }
            | Self::Activity { thread_id, .. } => thread_id,
        }
    }

    pub fn terminal_id(&self) -> &str {
        match self {
            Self::Started { terminal_id, .. }
            | Self::Output { terminal_id, .. }
            | Self::Exited { terminal_id, .. }
            | Self::Closed { terminal_id, .. }
            | Self::Error { terminal_id, .. }
            | Self::Cleared { terminal_id, .. }
            | Self::Restarted { terminal_id, .. }
            | Self::Activity { terminal_id, .. } => terminal_id,
        }
    }

    pub fn sequence(&self) -> u64 {
        match self {
            Self::Started { sequence, .. }
            | Self::Output { sequence, .. }
            | Self::Exited { sequence, .. }
            | Self::Closed { sequence, .. }
            | Self::Error { sequence, .. }
            | Self::Cleared { sequence, .. }
            | Self::Restarted { sequence, .. }
            | Self::Activity { sequence, .. } => *sequence,
        }
    }

    pub fn is_state_reset(&self) -> bool {
        matches!(
            self,
            Self::Started { .. }
                | Self::Restarted { .. }
                | Self::Error { .. }
                | Self::Closed { .. }
        )
    }

    pub fn to_attach_wire_json(&self) -> Value {
        match self {
            Self::Started { snapshot, .. } => json!({
                "type": "snapshot",
                "snapshot": snapshot,
            }),
            Self::Output {
                thread_id,
                terminal_id,
                sequence,
                data,
            } => json!({
                "type": "output",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "sequence": sequence,
                "data": data,
            }),
            Self::Exited {
                thread_id,
                terminal_id,
                sequence,
                exit_code,
                exit_signal,
            } => json!({
                "type": "exited",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "sequence": sequence,
                "exitCode": exit_code,
                "exitSignal": exit_signal,
            }),
            Self::Closed {
                thread_id,
                terminal_id,
                sequence,
            } => json!({
                "type": "closed",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "sequence": sequence,
            }),
            Self::Error {
                thread_id,
                terminal_id,
                sequence,
                message,
            } => json!({
                "type": "error",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "sequence": sequence,
                "message": message,
            }),
            Self::Cleared {
                thread_id,
                terminal_id,
                sequence,
                pending_control_sequence,
            } => {
                let mut value = json!({
                    "type": "cleared",
                    "threadId": thread_id,
                    "terminalId": terminal_id,
                    "sequence": sequence,
                });
                if !pending_control_sequence.is_empty() {
                    value["pendingControlSequence"] = json!(pending_control_sequence);
                }
                value
            }
            Self::Restarted {
                thread_id,
                terminal_id,
                sequence,
                snapshot,
            } => json!({
                "type": "restarted",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "sequence": sequence,
                "snapshot": snapshot,
            }),
            Self::Activity {
                thread_id,
                terminal_id,
                sequence,
                has_running_subprocess,
                label,
                cols,
                rows,
            } => {
                let mut value = json!({
                    "type": "activity",
                    "threadId": thread_id,
                    "terminalId": terminal_id,
                    "sequence": sequence,
                    "hasRunningSubprocess": has_running_subprocess,
                    "label": label,
                });
                if let Some(cols) = cols {
                    value["cols"] = json!(cols);
                }
                if let Some(rows) = rows {
                    value["rows"] = json!(rows);
                }
                value
            }
        }
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct SessionKey {
    thread_id: String,
    terminal_id: String,
}

impl SessionKey {
    fn new(thread_id: &str, terminal_id: &str) -> Self {
        Self {
            thread_id: thread_id.to_owned(),
            terminal_id: terminal_id.to_owned(),
        }
    }

    fn viewer_key(&self) -> String {
        format!("{}\0{}", self.thread_id, self.terminal_id)
    }
}

struct ActivePaste {
    owner: String,
    bracketed: bool,
    last_write: Instant,
    trailing_data: String,
    finished: Arc<Notify>,
}

struct SessionState {
    thread_id: String,
    terminal_id: String,
    cwd: String,
    worktree_path: Option<String>,
    status: SessionStatus,
    pid: Option<u32>,
    process_instance_id: u64,
    pty: Option<Arc<PtyHandle>>,
    shell: Option<String>,
    history: History,
    pending_history_control_sequence: String,
    exit_code: Option<i64>,
    exit_signal: Option<i64>,
    updated_at: String,
    event_sequence: u64,
    input_count: u64,
    cols: u16,
    rows: u16,
    has_running_subprocess: bool,
    child_command_label: Option<String>,
    runtime_env: Option<BTreeMap<String, String>>,
    stop_on_settle: bool,
    startup_error: Option<String>,
}

impl SessionState {
    fn label(&self) -> String {
        wire_label(
            &self.terminal_id,
            self.has_running_subprocess,
            self.child_command_label.as_deref(),
        )
    }

    fn activity_mark(&self) -> u64 {
        self.event_sequence + self.input_count
    }

    fn advance_sequence(&mut self) -> u64 {
        self.event_sequence += 1;
        self.updated_at = now_iso();
        self.event_sequence
    }

    fn snapshot(&self, supports_snapshot_sequence_state: bool) -> Value {
        let history_out = snapshot_history(
            &self.history.value(),
            &self.pending_history_control_sequence,
            supports_snapshot_sequence_state,
        );
        let mut snap = json!({
            "threadId": self.thread_id,
            "terminalId": self.terminal_id,
            "cwd": self.cwd,
            "worktreePath": self.worktree_path,
            "status": self.status,
            "pid": self.pid,
            "supportsConditionalWrites": true,
            "history": history_out.history,
            "exitCode": self.exit_code,
            "exitSignal": self.exit_signal,
            "label": self.label(),
            "updatedAt": self.updated_at,
            "sequence": self.event_sequence,
            "cols": self.cols,
            "rows": self.rows,
        });
        if let Some(state) = history_out.sequence_state {
            snap["historySequenceState"] = json!(state);
        }
        if let Some(error) = &self.startup_error {
            snap["error"] = json!(error);
        }
        snap
    }

    fn summary(&self) -> Value {
        json!({
            "threadId": self.thread_id,
            "terminalId": self.terminal_id,
            "cwd": self.cwd,
            "worktreePath": self.worktree_path,
            "status": self.status,
            "pid": self.pid,
            "exitCode": self.exit_code,
            "exitSignal": self.exit_signal,
            "hasRunningSubprocess": self.has_running_subprocess,
            "label": self.label(),
            "updatedAt": self.updated_at,
        })
    }
}

#[derive(Clone)]
struct QuietState {
    process_instance_id: u64,
    mark: u64,
    process_key: Option<String>,
    idle_snapshots: u32,
}

enum PersistCommand {
    Schedule(SessionKey),
    Flush(SessionKey, oneshot::Sender<()>),
}

pub struct EventSubscription {
    pub receiver: mpsc::UnboundedReceiver<TerminalEvent>,
    id: u64,
    manager: Arc<TerminalManager>,
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        self.manager.remove_subscriber(self.id);
    }
}

pub struct AttachStream {
    pub initial: Value,
    pub receiver: mpsc::UnboundedReceiver<Value>,
    sub_id: u64,
    viewer_key: Option<String>,
    viewer_id: Option<String>,
    thread_id: String,
    terminal_id: String,
    manager: Arc<TerminalManager>,
}

impl Drop for AttachStream {
    fn drop(&mut self) {
        self.manager.remove_subscriber(self.sub_id);
        if let (Some(viewer_key), Some(viewer_id)) = (&self.viewer_key, &self.viewer_id) {
            let released = self.manager.release_viewer(viewer_key, viewer_id);
            if released {
                let manager = self.manager.clone();
                let thread_id = self.thread_id.clone();
                let terminal_id = self.terminal_id.clone();
                tokio::spawn(async move {
                    let lock = manager.thread_lock(&thread_id);
                    let _guard = lock.lock().await;
                    manager.apply_shared_grid(&thread_id, &terminal_id);
                });
            }
        }
    }
}

pub struct MetadataSubscription {
    pub initial: Value,
    pub receiver: mpsc::UnboundedReceiver<Value>,
    sub_id: u64,
    manager: Arc<TerminalManager>,
}

impl Drop for MetadataSubscription {
    fn drop(&mut self) {
        self.manager.remove_subscriber(self.sub_id);
    }
}

pub struct TerminalManager {
    history_store: Arc<HistoryStore>,
    settings: Option<Arc<Settings>>,
    ports: Arc<PortDiscovery>,
    manager_id: String,
    app_version: String,
    sessions: Mutex<HashMap<SessionKey, SessionState>>,
    closed_keys: Mutex<HashSet<SessionKey>>,
    viewers: Mutex<HashMap<String, Viewers>>,
    thread_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    subscribers: Mutex<HashMap<u64, mpsc::UnboundedSender<TerminalEvent>>>,
    next_sub_id: AtomicU64,
    next_process_instance_id: AtomicU64,
    active_pastes: Mutex<HashMap<u64, Arc<tokio::sync::Mutex<Option<ActivePaste>>>>>,
    persisted_cursors: Mutex<HashMap<SessionKey, PersistenceCursor>>,
    persist_locks: Mutex<HashMap<SessionKey, Arc<Mutex<()>>>>,
    persist_tx: mpsc::UnboundedSender<PersistCommand>,
    persist_rx: Mutex<Option<mpsc::UnboundedReceiver<PersistCommand>>>,
    self_weak: std::sync::OnceLock<std::sync::Weak<Self>>,
    poll_started: AtomicBool,
    quiet_sessions: Mutex<HashMap<SessionKey, QuietState>>,
    base_env: BTreeMap<String, String>,
}

impl TerminalManager {
    pub fn new(
        logs_dir: impl Into<PathBuf>,
        settings: Option<Arc<Settings>>,
        ports: Arc<PortDiscovery>,
    ) -> anyhow::Result<Arc<Self>> {
        let history_store = Arc::new(HistoryStore::new(
            logs_dir,
            DEFAULT_HISTORY_LINE_LIMIT,
            DEFAULT_HISTORY_BYTE_LIMIT,
        )?);
        let (persist_tx, persist_rx) = mpsc::unbounded_channel();
        let manager = Arc::new(Self {
            history_store,
            settings,
            ports,
            manager_id: Uuid::new_v4().to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            sessions: Mutex::default(),
            closed_keys: Mutex::default(),
            viewers: Mutex::default(),
            thread_locks: Mutex::default(),
            subscribers: Mutex::default(),
            next_sub_id: AtomicU64::new(1),
            next_process_instance_id: AtomicU64::new(1),
            active_pastes: Mutex::default(),
            persisted_cursors: Mutex::default(),
            persist_locks: Mutex::default(),
            persist_tx,
            persist_rx: Mutex::new(Some(persist_rx)),
            self_weak: std::sync::OnceLock::new(),
            poll_started: AtomicBool::new(false),
            quiet_sessions: Mutex::default(),
            base_env: current_base_env(),
        });
        let _ = manager.self_weak.set(Arc::downgrade(&manager));
        manager.ensure_workers_started();
        Ok(manager)
    }

    fn ensure_workers_started(&self) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        if let Some(rx) = self
            .persist_rx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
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
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(thread_id.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    fn remove_subscriber(&self, id: u64) {
        self.subscribers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id);
    }

    fn publish_event(&self, event: TerminalEvent) {
        let mut subscribers = self
            .subscribers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        subscribers.retain(|_, tx| tx.send(event.clone()).is_ok());
    }

    pub fn subscribe(self: &Arc<Self>) -> EventSubscription {
        let (tx, rx) = mpsc::unbounded_channel();
        let id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
        self.subscribers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, tx);
        EventSubscription {
            receiver: rx,
            id,
            manager: self.clone(),
        }
    }

    pub fn subscribe_metadata(self: &Arc<Self>) -> MetadataSubscription {
        // Register before snapshotting `sessions` so `subscribers` is never acquired
        // ahead of `sessions` (all publishers call `publish_event` under `sessions`).
        let (id, mut raw_rx) = self.register_raw_subscriber();
        let (terminals, mut initial_sequences) = {
            let sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut initial_sequences = HashMap::with_capacity(sessions.len());
            let mut list: Vec<(String, String, String, Value)> = sessions
                .iter()
                .map(|(key, s)| {
                    initial_sequences.insert(key.clone(), s.event_sequence);
                    (
                        s.updated_at.clone(),
                        s.thread_id.clone(),
                        s.terminal_id.clone(),
                        s.summary(),
                    )
                })
                .collect();
            list.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
            (
                list.into_iter().map(|(_, _, _, v)| v).collect::<Vec<_>>(),
                initial_sequences,
            )
        };
        let initial = json!({
            "type": "snapshot",
            "terminals": terminals,
            "managerId": self.manager_id,
        });
        let (tx, rx) = mpsc::unbounded_channel();
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(event) = raw_rx.recv().await {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                let key = SessionKey::new(event.thread_id(), event.terminal_id());
                if let Some(&floor) = initial_sequences.get(&key) {
                    if event.sequence() <= floor {
                        continue;
                    }
                    initial_sequences.remove(&key);
                }
                if let Some(meta) = manager.metadata_event_from_terminal_event(&event)
                    && tx.send(meta).is_err()
                {
                    return;
                }
            }
        });
        MetadataSubscription {
            initial,
            receiver: rx,
            sub_id: id,
            manager: self.clone(),
        }
    }

    fn metadata_event_from_terminal_event(&self, event: &TerminalEvent) -> Option<Value> {
        match event {
            TerminalEvent::Output { .. } | TerminalEvent::Cleared { .. } => None,
            TerminalEvent::Closed {
                thread_id,
                terminal_id,
                ..
            } => Some(json!({
                "type": "remove",
                "threadId": thread_id,
                "terminalId": terminal_id,
            })),
            TerminalEvent::Started { .. }
            | TerminalEvent::Restarted { .. }
            | TerminalEvent::Exited { .. }
            | TerminalEvent::Error { .. }
            | TerminalEvent::Activity { .. } => {
                let key = SessionKey::new(event.thread_id(), event.terminal_id());
                let sessions = self
                    .sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                sessions.get(&key).map(|s| {
                    json!({
                        "type": "upsert",
                        "terminal": s.summary(),
                    })
                })
            }
        }
    }

    fn retain_viewer(&self, viewer_key: &str, viewer_id: &str, grid: Option<Grid>) {
        let mut viewers = self
            .viewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        viewers
            .entry(viewer_key.to_owned())
            .or_default()
            .retain(viewer_id, grid);
    }

    fn release_viewer(&self, viewer_key: &str, viewer_id: &str) -> bool {
        let mut viewers = self
            .viewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = viewers.get_mut(viewer_key) else {
            return false;
        };
        let left = entry.release(viewer_id);
        if entry.shared_grid().is_none() {
            // Keep map clean only when empty; `Viewers` tracks stream counts internally.
        }
        left
    }

    fn shared_grid(&self, viewer_key: &str) -> Option<Grid> {
        self.viewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(viewer_key)
            .and_then(Viewers::shared_grid)
    }

    fn accepts_query_reply(&self, viewer_key: &str, viewer_id: Option<&str>) -> bool {
        let mut viewers = self
            .viewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match viewers.get_mut(viewer_key) {
            Some(entry) => entry.accepts_reply(viewer_id),
            None => viewer_id.is_none(),
        }
    }

    fn apply_shared_grid(&self, thread_id: &str, terminal_id: &str) {
        let key = SessionKey::new(thread_id, terminal_id);
        let Some(shared) = self.shared_grid(&key.viewer_key()) else {
            return;
        };
        {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(session) = sessions.get_mut(&key) else {
                return;
            };
            let Some(pty) = session.pty.as_ref() else {
                return;
            };
            if session.status != SessionStatus::Running
                || (session.cols == shared.cols && session.rows == shared.rows)
            {
                return;
            }
            if pty.resize(shared).is_err() {
                return;
            }
            session.cols = shared.cols;
            session.rows = shared.rows;
            let seq = session.advance_sequence();
            self.publish_event(TerminalEvent::Activity {
                thread_id: session.thread_id.clone(),
                terminal_id: session.terminal_id.clone(),
                sequence: seq,
                has_running_subprocess: session.has_running_subprocess,
                label: session.label(),
                cols: Some(shared.cols),
                rows: Some(shared.rows),
            });
        }
    }

    fn resolve_launch_env(
        &self,
        provider_instance_id: Option<&str>,
        env: Option<BTreeMap<String, String>>,
    ) -> Result<Option<BTreeMap<String, String>>, TerminalError> {
        let Some(instance_id) = provider_instance_id else {
            return Ok(env);
        };
        let settings_value = match &self.settings {
            Some(s) => s.for_bridge(&s.current()),
            None => json!({}),
        };
        let home = home_directory(&self.base_env);
        resolve_provider_instance_env(&settings_value, instance_id, env.as_ref(), &home)
            .map(Some)
            .map_err(|err| {
                if let Some(id) = err.strip_prefix("not_found:") {
                    TerminalError::ProviderInstanceNotFound {
                        provider_instance_id: id.to_owned(),
                    }
                } else {
                    TerminalError::ProviderEnvironment {
                        provider_instance_id: instance_id.to_owned(),
                        cause: err,
                    }
                }
            })
    }

    fn queue_persist(&self, key: SessionKey) {
        self.ensure_workers_started();
        let _ = self.persist_tx.send(PersistCommand::Schedule(key));
    }

    async fn flush_persist(&self, key: &SessionKey) {
        self.ensure_workers_started();
        let (tx, rx) = oneshot::channel();
        if self
            .persist_tx
            .send(PersistCommand::Flush(key.clone(), tx))
            .is_ok()
        {
            let _ = rx.await;
        }
    }

    fn persist_lock(&self, key: &SessionKey) -> Arc<Mutex<()>> {
        self.persist_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(key.clone())
            .or_default()
            .clone()
    }

    fn persist_now(&self, key: &SessionKey) {
        let lock = self.persist_lock(key);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = self
            .persisted_cursors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key);
        let update = {
            let sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sessions
                .get(key)
                .map(|s| s.history.persistence_update(prev))
        };
        let Some(update) = update else {
            return;
        };
        match self
            .history_store
            .write_update(&key.thread_id, &key.terminal_id, update)
        {
            Ok(cursor) => {
                self.persisted_cursors
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(key.clone(), cursor);
            }
            Err(error) => {
                tracing::warn!(
                    thread_id = key.thread_id,
                    terminal_id = key.terminal_id,
                    %error,
                    "failed to persist terminal history"
                );
            }
        }
    }

    pub async fn open(self: &Arc<Self>, input: OpenInput) -> Result<Value, TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let guard = lock.lock_owned().await;
        let resolved_env =
            self.resolve_launch_env(input.provider_instance_id.as_deref(), input.env.clone())?;
        let resolved = OpenInput {
            env: resolved_env,
            ..input
        };
        let (snap, _guard) = self.open_locked_detached(resolved, false, guard).await?;
        Ok(snap)
    }

    pub fn get_shell(&self, thread_id: &str, terminal_id: &str) -> Result<String, TerminalError> {
        let key = SessionKey::new(thread_id, terminal_id);
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(session) = sessions.get(&key) else {
            return Err(TerminalError::SessionLookup {
                thread_id: thread_id.to_owned(),
                terminal_id: terminal_id.to_owned(),
            });
        };
        if session.status != SessionStatus::Running {
            return Err(TerminalError::NotRunning {
                thread_id: thread_id.to_owned(),
                terminal_id: terminal_id.to_owned(),
            });
        }
        session
            .shell
            .clone()
            .ok_or_else(|| TerminalError::NotRunning {
                thread_id: thread_id.to_owned(),
                terminal_id: terminal_id.to_owned(),
            })
    }

    pub async fn attach_stream(
        self: &Arc<Self>,
        input: AttachInput,
        viewer_id: &str,
    ) -> Result<AttachStream, TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let guard = lock.lock_owned().await;
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        let viewer_key = key.viewer_key();
        let grid = input
            .cols
            .zip(input.rows)
            .map(|(cols, rows)| Grid { cols, rows });
        // Register viewer and subscriber under a cancellation-safe guard so dropping this future
        // mid-flight releases both instead of leaving a phantom viewer grid behind.
        self.retain_viewer(&viewer_key, viewer_id, grid);
        let (sub_id, mut raw_rx) = self.register_raw_subscriber();
        let mut attach_guard = AttachGuard {
            manager: self.clone(),
            sub_id,
            viewer_key: viewer_key.clone(),
            viewer_id: viewer_id.to_owned(),
            thread_id: input.thread_id.clone(),
            terminal_id: input.terminal_id.clone(),
            armed: true,
        };
        let (initial_snapshot, _thread_guard) = self.attach_locked_inner(&input, guard).await?;

        let initial_seq = initial_snapshot
            .as_ref()
            .and_then(|s| s.get("sequence"))
            .and_then(Value::as_u64);
        let mut pre_queued = Vec::new();
        while let Ok(ev) = raw_rx.try_recv() {
            if ev.thread_id() == input.thread_id
                && ev.terminal_id() == input.terminal_id
                && initial_seq.is_none_or(|seq| ev.sequence() > seq)
            {
                pre_queued.push(ev);
            }
        }

        let stream = self.open_stream_subscription(
            sub_id,
            pre_queued,
            raw_rx,
            input.thread_id,
            input.terminal_id,
            initial_snapshot,
            Some(viewer_key),
            Some(viewer_id.to_owned()),
        );
        attach_guard.armed = false;
        Ok(stream)
    }

    pub async fn observe_stream(
        self: &Arc<Self>,
        input: ObserveInput,
    ) -> Result<AttachStream, TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let _guard = lock.lock().await;
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        let (sub_id, mut raw_rx) = self.register_raw_subscriber();
        let snapshot = {
            let sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(session) = sessions.get(&key) else {
                drop(sessions);
                self.remove_subscriber(sub_id);
                return Err(TerminalError::SessionLookup {
                    thread_id: input.thread_id,
                    terminal_id: input.terminal_id,
                });
            };
            session.snapshot(input.supports_snapshot_sequence_state)
        };
        let initial_seq = snapshot.get("sequence").and_then(Value::as_u64);
        let mut pre_queued = Vec::new();
        while let Ok(ev) = raw_rx.try_recv() {
            if ev.thread_id() == input.thread_id
                && ev.terminal_id() == input.terminal_id
                && initial_seq.is_none_or(|seq| ev.sequence() > seq)
            {
                pre_queued.push(ev);
            }
        }
        Ok(self.open_stream_subscription(
            sub_id,
            pre_queued,
            raw_rx,
            input.thread_id,
            input.terminal_id,
            Some(snapshot),
            None,
            None,
        ))
    }

    pub fn resync_snapshot(&self, thread_id: &str, terminal_id: &str, supports_seq: bool) -> Value {
        let key = SessionKey::new(thread_id, terminal_id);
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match sessions.get(&key) {
            Some(session) => json!({
                "type": "snapshot",
                "snapshot": session.snapshot(supports_seq),
            }),
            None => json!({
                "type": "closed",
                "threadId": thread_id,
                "terminalId": terminal_id,
            }),
        }
    }

    fn register_raw_subscriber(&self) -> (u64, mpsc::UnboundedReceiver<TerminalEvent>) {
        let (raw_tx, raw_rx) = mpsc::unbounded_channel();
        let sub_id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
        self.subscribers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(sub_id, raw_tx);
        (sub_id, raw_rx)
    }

    #[allow(clippy::too_many_arguments)]
    fn open_stream_subscription(
        self: &Arc<Self>,
        sub_id: u64,
        pre_queued: Vec<TerminalEvent>,
        mut raw_rx: mpsc::UnboundedReceiver<TerminalEvent>,
        thread_id: String,
        terminal_id: String,
        initial_snapshot: Option<Value>,
        viewer_key: Option<String>,
        viewer_id: Option<String>,
    ) -> AttachStream {
        let initial_seq = initial_snapshot
            .as_ref()
            .and_then(|s| s.get("sequence"))
            .and_then(Value::as_u64);
        let initial = match initial_snapshot {
            Some(snapshot) => json!({ "type": "snapshot", "snapshot": snapshot }),
            None => json!({ "type": "closed", "threadId": thread_id, "terminalId": terminal_id }),
        };

        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let filter_thread = thread_id.clone();
        let filter_terminal = terminal_id.clone();
        tokio::spawn(async move {
            let mut floor = initial_seq;
            for event in pre_queued {
                if should_forward_stream_event(&event, &filter_thread, &filter_terminal, &mut floor)
                    && out_tx.send(event.to_attach_wire_json()).is_err()
                {
                    return;
                }
            }
            while let Some(event) = raw_rx.recv().await {
                if should_forward_stream_event(&event, &filter_thread, &filter_terminal, &mut floor)
                    && out_tx.send(event.to_attach_wire_json()).is_err()
                {
                    return;
                }
            }
        });

        AttachStream {
            initial,
            receiver: out_rx,
            sub_id,
            viewer_key,
            viewer_id,
            thread_id,
            terminal_id,
            manager: self.clone(),
        }
    }

    async fn attach_locked_inner(
        self: &Arc<Self>,
        input: &AttachInput,
        guard: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<(Option<Value>, tokio::sync::OwnedMutexGuard<()>), TerminalError> {
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        let existing_info = {
            let sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sessions.get(&key).map(|s| {
                (
                    s.pty.is_some(),
                    s.status,
                    s.cols,
                    s.rows,
                    s.snapshot(input.supports_snapshot_sequence_state),
                )
            })
        };

        if existing_info.is_none() {
            let closed = self
                .closed_keys
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&key);
            if input.resume && closed {
                return Ok((None, guard));
            }
            let Some(cwd) = input.cwd.clone() else {
                return Err(TerminalError::SessionLookup {
                    thread_id: input.thread_id.clone(),
                    terminal_id: input.terminal_id.clone(),
                });
            };
            let env =
                self.resolve_launch_env(input.provider_instance_id.as_deref(), input.env.clone())?;
            let (snap, guard) = self
                .open_locked_detached(
                    OpenInput {
                        thread_id: input.thread_id.clone(),
                        terminal_id: input.terminal_id.clone(),
                        cwd,
                        worktree_path: input.worktree_path.clone(),
                        cols: input.cols,
                        rows: input.rows,
                        env,
                        provider_instance_id: input.provider_instance_id.clone(),
                        stop_on_settle: input.stop_on_settle.unwrap_or(false),
                    },
                    input.supports_snapshot_sequence_state,
                    guard,
                )
                .await?;
            return Ok((
                Some(apply_attach_snapshot_retention(
                    snap,
                    input.max_history_bytes,
                    input.supports_snapshot_sequence_state,
                )),
                guard,
            ));
        }

        let (has_pty, status, _, _, snap) = existing_info.unwrap();
        if !input.resume
            && !has_pty
            && let Some(cwd) = input.cwd.clone()
            && input.restart_if_not_running
        {
            let env =
                self.resolve_launch_env(input.provider_instance_id.as_deref(), input.env.clone())?;
            let (snap, guard) = self
                .open_locked_detached(
                    OpenInput {
                        thread_id: input.thread_id.clone(),
                        terminal_id: input.terminal_id.clone(),
                        cwd,
                        worktree_path: input.worktree_path.clone(),
                        cols: input.cols,
                        rows: input.rows,
                        env,
                        provider_instance_id: input.provider_instance_id.clone(),
                        stop_on_settle: input.stop_on_settle.unwrap_or(false),
                    },
                    input.supports_snapshot_sequence_state,
                    guard,
                )
                .await?;
            return Ok((
                Some(apply_attach_snapshot_retention(
                    snap,
                    input.max_history_bytes,
                    input.supports_snapshot_sequence_state,
                )),
                guard,
            ));
        }

        let snap = if has_pty && status == SessionStatus::Running {
            self.apply_shared_grid(&input.thread_id, &input.terminal_id);
            self.sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&key)
                .map(|s| s.snapshot(input.supports_snapshot_sequence_state))
                .unwrap_or(snap)
        } else {
            snap
        };

        Ok((
            Some(apply_attach_snapshot_retention(
                snap,
                input.max_history_bytes,
                input.supports_snapshot_sequence_state,
            )),
            guard,
        ))
    }

    async fn open_locked_detached(
        self: &Arc<Self>,
        input: OpenInput,
        supports_snapshot_sequence_state: bool,
        guard: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<(Value, tokio::sync::OwnedMutexGuard<()>), TerminalError> {
        let manager = self.clone();
        let thread_id = input.thread_id.clone();
        let terminal_id = input.terminal_id.clone();
        // Run open/startup in an independent task holding the thread lock so cancelling the
        // attaching request neither aborts shell spawning nor strands a `Starting` session.
        match tokio::spawn(async move {
            let result = manager
                .open_locked(input, supports_snapshot_sequence_state)
                .await;
            (result, guard)
        })
        .await
        {
            Ok((Ok(snap), guard)) => Ok((snap, guard)),
            Ok((Err(err), _guard)) => Err(err),
            Err(join_err) => Err(TerminalError::History {
                operation: "open",
                thread_id,
                terminal_id,
                cause: join_err.to_string(),
            }),
        }
    }

    async fn open_locked(
        self: &Arc<Self>,
        input: OpenInput,
        supports_snapshot_sequence_state: bool,
    ) -> Result<Value, TerminalError> {
        assert_valid_cwd(&input.cwd).await?;
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        let viewer_key = key.viewer_key();
        let shared_grid = self.shared_grid(&viewer_key);
        let cols = shared_grid.map(|g| g.cols).or(input.cols);
        let rows = shared_grid.map(|g| g.rows).or(input.rows);
        let normalized_env = normalize_runtime_env(input.env);

        let exists = {
            self.sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&key)
        };

        if !exists {
            self.flush_persist(&key).await;
            let inherited = self
                .history_store
                .load(&input.thread_id, &input.terminal_id)
                .map_err(|err| TerminalError::History {
                    operation: "read",
                    thread_id: input.thread_id.clone(),
                    terminal_id: input.terminal_id.clone(),
                    cause: err.to_string(),
                })?;
            let neutralized = neutralize_inherited_history(
                &inherited.value(),
                DEFAULT_HISTORY_LINE_LIMIT,
                DEFAULT_HISTORY_BYTE_LIMIT.min(DEFAULT_SNAPSHOT_HISTORY_BYTES),
            );
            let mut history = History::new(DEFAULT_HISTORY_LINE_LIMIT, DEFAULT_HISTORY_BYTE_LIMIT);
            history.append(&neutralized);

            let cols = cols.unwrap_or(DEFAULT_OPEN_COLS);
            let rows = rows.unwrap_or(DEFAULT_OPEN_ROWS);
            let session = SessionState {
                thread_id: input.thread_id.clone(),
                terminal_id: input.terminal_id.clone(),
                cwd: input.cwd.clone(),
                worktree_path: input.worktree_path.clone(),
                status: SessionStatus::Starting,
                pid: None,
                process_instance_id: 0,
                pty: None,
                shell: None,
                history,
                pending_history_control_sequence: String::new(),
                exit_code: None,
                exit_signal: None,
                updated_at: now_iso(),
                event_sequence: 0,
                input_count: 0,
                cols,
                rows,
                has_running_subprocess: false,
                child_command_label: None,
                runtime_env: normalized_env,
                stop_on_settle: input.stop_on_settle,
                startup_error: None,
            };

            {
                let mut sessions = self
                    .sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                sessions.insert(key.clone(), session);
                self.closed_keys
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&key);
            }
            self.evict_inactive_sessions_if_needed();
            self.start_session(&key, &input.cwd, input.worktree_path, cols, rows, true)
                .await;

            let sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            return Ok(sessions
                .get(&key)
                .expect("inserted session exists")
                .snapshot(supports_snapshot_sequence_state));
        }

        let (need_stop, need_start, target_cols, target_rows, next_worktree) = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let session = sessions.get_mut(&key).expect("session exists");
            session.stop_on_settle = input.stop_on_settle;
            let target_cols = cols.unwrap_or(session.cols);
            let target_rows = rows.unwrap_or(session.rows);
            let next_worktree = input
                .worktree_path
                .clone()
                .or_else(|| session.worktree_path.clone());
            let launch_changed = session.cwd != input.cwd
                || session.runtime_env != normalized_env
                || session.worktree_path != next_worktree;
            let inactive = matches!(session.status, SessionStatus::Exited | SessionStatus::Error);
            if launch_changed {
                session.cwd = input.cwd.clone();
                session.worktree_path = next_worktree.clone();
                session.runtime_env = normalized_env;
                session.history.clear();
                session.pending_history_control_sequence.clear();
            } else if inactive {
                session.runtime_env = normalized_env;
                session.worktree_path = next_worktree.clone();
                session.history.clear();
                session.pending_history_control_sequence.clear();
            }
            let need_start = launch_changed || session.pty.is_none();
            (
                launch_changed,
                need_start,
                target_cols,
                target_rows,
                next_worktree,
            )
        };

        if need_stop {
            self.stop_process(&key).await;
            self.flush_persist(&key).await;
        } else if need_start {
            self.flush_persist(&key).await;
        }

        if need_start {
            self.start_session(
                &key,
                &input.cwd,
                next_worktree,
                target_cols,
                target_rows,
                false,
            )
            .await;
        } else {
            let need_resize = {
                let sessions = self
                    .sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                sessions
                    .get(&key)
                    .is_some_and(|s| s.cols != target_cols || s.rows != target_rows)
            };
            if need_resize {
                self.resize_locked(
                    ResizeInput {
                        thread_id: input.thread_id.clone(),
                        terminal_id: input.terminal_id.clone(),
                        cols: target_cols,
                        rows: target_rows,
                    },
                    None,
                )?;
            }
        }

        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(sessions
            .get(&key)
            .expect("session exists")
            .snapshot(supports_snapshot_sequence_state))
    }

    async fn start_session(
        self: &Arc<Self>,
        key: &SessionKey,
        cwd: &str,
        worktree_path: Option<String>,
        cols: u16,
        rows: u16,
        initial_start: bool,
    ) {
        self.stop_process(key).await;
        let runtime_env = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(session) = sessions.get_mut(key) else {
                return;
            };
            session.status = SessionStatus::Starting;
            session.startup_error = None;
            session.shell = None;
            session.cwd = cwd.to_owned();
            session.worktree_path = worktree_path;
            session.cols = cols;
            session.rows = rows;
            session.exit_code = None;
            session.exit_signal = None;
            session.has_running_subprocess = false;
            session.child_command_label = None;
            session.updated_at = now_iso();
            session.runtime_env.clone()
        };

        let shell_override = runtime_env
            .as_ref()
            .and_then(|e| e.get("T3CODE_TERMINAL_SHELL"))
            .map(String::as_str)
            .or_else(|| {
                self.base_env
                    .get("T3CODE_TERMINAL_SHELL")
                    .map(String::as_str)
            });
        let candidates = resolve_shell_candidates(shell_override, &self.base_env);
        let home = home_directory(&self.base_env);
        let spawn_env = create_spawn_env(
            &self.base_env,
            runtime_env.as_ref(),
            &home,
            &key.thread_id,
            &self.app_version,
        );
        let path_env = spawn_env
            .iter()
            .find(|(k, _)| k == "PATH")
            .and_then(|(_, v)| v.to_str())
            .map(str::to_owned);

        let cwd_path = Path::new(cwd);
        let mut spawned: Option<(Arc<PtyHandle>, mpsc::UnboundedReceiver<PtyEvent>, String)> = None;
        let mut last_error: Option<String> = None;
        for candidate in &candidates {
            let Some(executable) =
                probe_shell_executable(candidate, cwd_path, path_env.as_deref()).await
            else {
                last_error = Some(format!("Shell executable not found: {}", candidate.shell));
                continue;
            };
            let args: Vec<OsString> = candidate.args.iter().map(OsString::from).collect();
            match PtyHandle::spawn(
                &executable,
                &args,
                cwd_path,
                &spawn_env,
                Grid { cols, rows },
            ) {
                Ok((handle, rx)) => {
                    spawned = Some((handle, rx, candidate.shell.clone()));
                    break;
                }
                Err(error) => {
                    last_error = Some(error.to_string());
                }
            }
        }

        let Some((pty, mut rx, shell)) = spawned else {
            let message = last_error.unwrap_or_else(|| "Failed to spawn terminal shell".to_owned());
            {
                let mut sessions = self
                    .sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(session) = sessions.get_mut(key) else {
                    return;
                };
                session.status = SessionStatus::Error;
                session.startup_error = Some(message.clone());
                session.pid = None;
                session.pty = None;
                session.has_running_subprocess = false;
                session.child_command_label = None;
                let seq = session.advance_sequence();
                self.publish_event(TerminalEvent::Error {
                    thread_id: session.thread_id.clone(),
                    terminal_id: session.terminal_id.clone(),
                    sequence: seq,
                    message,
                });
            }
            self.ports
                .unregister_terminal(&key.thread_id, &key.terminal_id);
            self.evict_inactive_sessions_if_needed();
            return;
        };

        let instance_id = self
            .next_process_instance_id
            .fetch_add(1, Ordering::Relaxed);
        let pid = pty.pid;
        self.active_pastes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(instance_id, Arc::new(tokio::sync::Mutex::new(None)));

        {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(session) = sessions.get_mut(key) else {
                drop(sessions);
                let exited = pty.exited_receiver();
                let thread_id = key.thread_id.clone();
                let terminal_id = key.terminal_id.clone();
                tokio::spawn(async move {
                    escalate_kill(pid, exited, &thread_id, &terminal_id).await;
                });
                return;
            };
            session.pty = Some(pty.clone());
            session.process_instance_id = instance_id;
            session.shell = Some(shell);
            session.pid = Some(pid);
            session.status = SessionStatus::Running;
            let seq = session.advance_sequence();
            let snap = session.snapshot(false);
            let startup_event = if initial_start {
                TerminalEvent::Started {
                    thread_id: session.thread_id.clone(),
                    terminal_id: session.terminal_id.clone(),
                    sequence: seq,
                    snapshot: snap,
                }
            } else {
                TerminalEvent::Restarted {
                    thread_id: session.thread_id.clone(),
                    terminal_id: session.terminal_id.clone(),
                    sequence: seq,
                    snapshot: snap,
                }
            };
            self.publish_event(startup_event);
        }

        let manager = Arc::downgrade(self);
        let key = key.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                match ev {
                    PtyEvent::Output(data) => {
                        let should_persist = {
                            let mut sessions = manager
                                .sessions
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let Some(session) = sessions.get_mut(&key) else {
                                return;
                            };
                            if session.process_instance_id != instance_id
                                || session.status != SessionStatus::Running
                            {
                                return;
                            }
                            let sanitized = sanitize_history_chunk(
                                &session.pending_history_control_sequence,
                                &data,
                            );
                            session.pending_history_control_sequence =
                                sanitized.pending_control_sequence;
                            let persisted = !sanitized.visible_text.is_empty();
                            if persisted {
                                session.history.append(&sanitized.visible_text);
                            }
                            let seq = session.advance_sequence();
                            // Publish while still holding `sessions` so delivery order strictly
                            // matches sequence order relative to concurrent `clear` / `exit`.
                            manager.publish_event(TerminalEvent::Output {
                                thread_id: session.thread_id.clone(),
                                terminal_id: session.terminal_id.clone(),
                                sequence: seq,
                                data,
                            });
                            persisted
                        };
                        if should_persist {
                            manager.queue_persist(key.clone());
                        }
                    }
                    PtyEvent::Exit {
                        exit_code,
                        exit_signal,
                    } => {
                        {
                            let mut sessions = manager
                                .sessions
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let Some(session) = sessions.get_mut(&key) else {
                                return;
                            };
                            if session.process_instance_id != instance_id
                                || session.status != SessionStatus::Running
                            {
                                return;
                            }
                            session.pty = None;
                            session.pid = None;
                            session.has_running_subprocess = false;
                            session.child_command_label = None;
                            session.status = SessionStatus::Exited;
                            session.pending_history_control_sequence.clear();
                            session.exit_code = exit_code;
                            session.exit_signal = exit_signal;
                            let seq = session.advance_sequence();
                            manager.publish_event(TerminalEvent::Exited {
                                thread_id: session.thread_id.clone(),
                                terminal_id: session.terminal_id.clone(),
                                sequence: seq,
                                exit_code,
                                exit_signal,
                            });
                        }
                        manager.release_paste(instance_id).await;
                        manager
                            .ports
                            .unregister_terminal(&key.thread_id, &key.terminal_id);
                        manager.evict_inactive_sessions_if_needed();
                        return;
                    }
                }
            }
        });
    }

    async fn stop_process(&self, key: &SessionKey) {
        let taken = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(session) = sessions.get_mut(key) else {
                return;
            };
            let Some(pty) = session.pty.take() else {
                return;
            };
            let instance_id = session.process_instance_id;
            session.pid = None;
            session.has_running_subprocess = false;
            session.child_command_label = None;
            session.status = SessionStatus::Exited;
            session.pending_history_control_sequence.clear();
            session.updated_at = now_iso();
            (pty, instance_id)
        };
        let (pty, instance_id) = taken;
        // Interrupt blocked PTY writes and signal the child before awaiting `paste_lock`,
        // otherwise a blocked split write on a full PTY deadlocks `release_paste`.
        pty.cancel_writes();
        self.ports
            .unregister_terminal(&key.thread_id, &key.terminal_id);
        let exited = pty.exited_receiver();
        let pid = pty.pid;
        let thread_id = key.thread_id.clone();
        let terminal_id = key.terminal_id.clone();
        tokio::spawn(async move {
            escalate_kill(pid, exited, &thread_id, &terminal_id).await;
        });
        self.release_paste(instance_id).await;
    }

    async fn release_paste(&self, instance_id: u64) {
        let lock = self
            .active_pastes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&instance_id);
        if let Some(lock) = lock {
            let mut guard = lock.lock().await;
            if let Some(paste) = guard.take() {
                paste.finished.notify_waiters();
            }
        }
    }

    fn evict_inactive_sessions_if_needed(&self) {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut inactive: Vec<(String, SessionKey)> = sessions
            .iter()
            .filter(|(_, s)| s.status != SessionStatus::Running)
            .map(|(k, s)| (s.updated_at.clone(), k.clone()))
            .collect();
        if inactive.len() <= MAX_RETAINED_INACTIVE_SESSIONS {
            return;
        }
        inactive.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then(a.1.thread_id.cmp(&b.1.thread_id))
                .then(a.1.terminal_id.cmp(&b.1.terminal_id))
        });
        let to_evict = inactive.len() - MAX_RETAINED_INACTIVE_SESSIONS;
        let mut closed = self
            .closed_keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (_, key) in inactive.into_iter().take(to_evict) {
            sessions.remove(&key);
            closed.insert(key);
        }
    }

    pub async fn write(
        self: &Arc<Self>,
        input: WriteInput,
        viewer_id: Option<&str>,
    ) -> Result<(), TerminalError> {
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        let phase = input.bracketed_paste.or(input.plain_write);
        let bracketed = input.bracketed_paste.is_some();

        let (pty, pid, instance_id) = {
            let sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(session) = sessions.get(&key) else {
                return Err(if input.expected_pid.is_some() {
                    TerminalError::ProcessChanged
                } else {
                    TerminalError::SessionLookup {
                        thread_id: input.thread_id,
                        terminal_id: input.terminal_id,
                    }
                });
            };
            if let Some(expected) = input.expected_pid
                && (session.pid != Some(expected) || session.status != SessionStatus::Running)
            {
                return Err(TerminalError::ProcessChanged);
            }
            let Some(pty) = session.pty.as_ref() else {
                if session.status == SessionStatus::Exited {
                    return Ok(());
                }
                return Err(TerminalError::NotRunning {
                    thread_id: input.thread_id,
                    terminal_id: input.terminal_id,
                });
            };
            if session.status != SessionStatus::Running {
                if session.status == SessionStatus::Exited {
                    return Ok(());
                }
                return Err(TerminalError::NotRunning {
                    thread_id: input.thread_id,
                    terminal_id: input.terminal_id,
                });
            }
            (pty.clone(), pty.pid, session.process_instance_id)
        };

        if input.reply && !self.accepts_query_reply(&key.viewer_key(), viewer_id) {
            return Ok(());
        }

        let write_err = |cause: String| TerminalError::Write {
            thread_id: input.thread_id.clone(),
            terminal_id: input.terminal_id.clone(),
            terminal_pid: pid,
            cause,
        };

        if phase.is_some()
            && (viewer_id.is_none()
                || input.binary
                || input.reply
                || (input.bracketed_paste.is_some() && input.plain_write.is_some()))
        {
            return Err(write_err("Invalid split terminal write".to_owned()));
        }

        let write_data = |data: &str, binary: bool| {
            {
                let mut sessions = self
                    .sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(s) = sessions.get_mut(&key) {
                    s.input_count += 1;
                }
            }
            let bytes: Vec<u8> = if binary {
                data.encode_utf16().map(|u| (u & 0xff) as u8).collect()
            } else {
                data.as_bytes().to_vec()
            };
            let pty = pty.clone();
            let thread_id = input.thread_id.clone();
            let terminal_id = input.terminal_id.clone();
            async move {
                pty.write_bytes(bytes)
                    .await
                    .map_err(|e| TerminalError::Write {
                        thread_id,
                        terminal_id,
                        terminal_pid: pid,
                        cause: e.to_string(),
                    })
            }
        };

        let Some(phase) = phase else {
            // Wait for any active paste on this process to finish before normal writes.
            self.wait_active_paste(instance_id, &key, pid).await?;
            return write_data(&input.data, input.binary).await;
        };

        let viewer = viewer_id.expect("checked above");
        let paste_lock = self
            .active_pastes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&instance_id)
            .cloned();
        let Some(paste_lock) = paste_lock else {
            return Err(TerminalError::NotRunning {
                thread_id: input.thread_id,
                terminal_id: input.terminal_id,
            });
        };

        match phase {
            WritePhase::Continue | WritePhase::End | WritePhase::Abort => {
                let mut guard = paste_lock.lock().await;
                let Some(paste) = guard.as_mut() else {
                    if phase == WritePhase::Abort {
                        return Ok(());
                    }
                    return Err(write_err(
                        "Split terminal write is no longer active".to_owned(),
                    ));
                };
                if paste.owner != viewer || paste.bracketed != bracketed {
                    if phase == WritePhase::Abort {
                        return Ok(());
                    }
                    return Err(write_err(
                        "Split terminal write is no longer active".to_owned(),
                    ));
                }
                if bracketed
                    && phase == WritePhase::End
                    && !format!("{}{}", paste.trailing_data, input.data)
                        .ends_with(BRACKETED_PASTE_END)
                {
                    return Err(write_err("Missing end of bracketed paste".to_owned()));
                }
                paste.last_write = Instant::now();
                if phase == WritePhase::Continue {
                    write_data(&input.data, false).await?;
                    let combined = format!("{}{}", paste.trailing_data, input.data);
                    let overlap = BRACKETED_PASTE_END.len() - 1;
                    let start = combined.len().saturating_sub(overlap);
                    let mut boundary = start;
                    while !combined.is_char_boundary(boundary) {
                        boundary += 1;
                    }
                    paste.trailing_data = combined[boundary..].to_owned();
                    return Ok(());
                }
                if phase != WritePhase::Abort || bracketed {
                    let payload = if phase == WritePhase::Abort {
                        BRACKETED_PASTE_END
                    } else {
                        &input.data
                    };
                    write_data(payload, false).await?;
                }
                if let Some(finished_paste) = guard.take() {
                    finished_paste.finished.notify_waiters();
                }
                Ok(())
            }
            WritePhase::Start => {
                let mut guard = loop {
                    let guard = paste_lock.clone().lock_owned().await;
                    match guard.as_ref() {
                        Some(active) if active.owner == viewer => {
                            return Err(write_err(
                                "Split terminal write already active".to_owned(),
                            ));
                        }
                        Some(active) => {
                            let notify = active.finished.clone();
                            let notified = notify.notified();
                            tokio::pin!(notified);
                            // Register while `paste_lock` is held so `notify_waiters()` cannot fire
                            // between dropping the lock and starting to await.
                            notified.as_mut().enable();
                            drop(guard);
                            notified.await;
                        }
                        None => break guard,
                    }
                    let alive = self
                        .sessions
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(&key)
                        .is_some_and(|s| {
                            s.process_instance_id == instance_id
                                && s.status == SessionStatus::Running
                        });
                    if !alive {
                        return Err(TerminalError::NotRunning {
                            thread_id: input.thread_id,
                            terminal_id: input.terminal_id,
                        });
                    }
                };
                if bracketed && !input.data.starts_with(BRACKETED_PASTE_START) {
                    return Err(write_err("Missing start of bracketed paste".to_owned()));
                }
                // A cancelled request must not leave the opening marker written without an owner
                // or a timeout to close it, so the write and the paste setup run as one task.
                let initial_write = write_data(&input.data, false);
                let overlap = BRACKETED_PASTE_END.len() - 1;
                let start = input.data.len().saturating_sub(overlap);
                let mut boundary = start;
                while !input.data.is_char_boundary(boundary) {
                    boundary += 1;
                }
                let trailing_data = input.data[boundary..].to_owned();
                let owner = viewer.to_owned();
                let manager = Arc::downgrade(self);
                let paste_lock_clone = paste_lock.clone();
                let key_clone = key.clone();
                let pty_clone = pty.clone();
                let setup = tokio::spawn(async move {
                    initial_write.await?;
                    let finished = Arc::new(Notify::new());
                    *guard = Some(ActivePaste {
                        owner,
                        bracketed,
                        last_write: Instant::now(),
                        trailing_data,
                        finished: finished.clone(),
                    });
                    drop(guard);
                    tokio::spawn(async move {
                        loop {
                            let sleep_for = {
                                let guard = paste_lock_clone.lock().await;
                                let Some(paste) = guard.as_ref() else {
                                    return;
                                };
                                let elapsed = paste.last_write.elapsed();
                                if elapsed >= PASTE_IDLE_TIMEOUT {
                                    if paste.bracketed {
                                        let _ = pty_clone
                                            .write_bytes(BRACKETED_PASTE_END.as_bytes().to_vec())
                                            .await;
                                    }
                                    break;
                                }
                                PASTE_IDLE_TIMEOUT - elapsed
                            };
                            tokio::select! {
                                () = tokio::time::sleep(sleep_for) => {}
                                () = finished.notified() => return,
                            }
                            let Some(manager) = manager.upgrade() else {
                                return;
                            };
                            let still_same = manager
                                .sessions
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .get(&key_clone)
                                .is_some_and(|s| s.process_instance_id == instance_id);
                            if !still_same {
                                return;
                            }
                        }
                        let mut guard = paste_lock_clone.lock().await;
                        if let Some(paste) = guard.take() {
                            paste.finished.notify_waiters();
                        }
                    });
                    Ok(())
                });
                match setup.await {
                    Ok(result) => result,
                    Err(error) => Err(write_err(error.to_string())),
                }
            }
        }
    }

    async fn wait_active_paste(
        &self,
        instance_id: u64,
        key: &SessionKey,
        _pid: u32,
    ) -> Result<(), TerminalError> {
        let Some(paste_lock) = self
            .active_pastes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&instance_id)
            .cloned()
        else {
            return Ok(());
        };
        loop {
            let guard = paste_lock.lock().await;
            let Some(active) = guard.as_ref() else {
                return Ok(());
            };
            let notify = active.finished.clone();
            let notified = notify.notified();
            tokio::pin!(notified);
            // Register while `paste_lock` is held so `notify_waiters()` cannot fire
            // between dropping the lock and starting to await.
            notified.as_mut().enable();
            drop(guard);
            notified.await;
            let alive = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(key)
                .is_some_and(|s| {
                    s.process_instance_id == instance_id && s.status == SessionStatus::Running
                });
            if !alive {
                return Err(TerminalError::NotRunning {
                    thread_id: key.thread_id.clone(),
                    terminal_id: key.terminal_id.clone(),
                });
            }
        }
    }

    pub async fn resize(
        self: &Arc<Self>,
        input: ResizeInput,
        viewer_id: Option<&str>,
    ) -> Result<(), TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let _guard = lock.lock().await;
        self.resize_locked(input, viewer_id)
    }

    fn resize_locked(
        &self,
        input: ResizeInput,
        viewer_id: Option<&str>,
    ) -> Result<(), TerminalError> {
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        let viewer_key = key.viewer_key();
        let grid = Grid {
            cols: input.cols,
            rows: input.rows,
        };
        let target_grid = {
            let mut viewers = self
                .viewers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match viewers.get_mut(&viewer_key) {
                Some(entry) => match entry.resize(viewer_id, grid) {
                    Some(g) => g,
                    None => return Ok(()),
                },
                None => grid,
            }
        };

        {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(session) = sessions.get_mut(&key) else {
                return Ok(());
            };
            let Some(pty) = session.pty.as_ref() else {
                return Ok(());
            };
            if session.status != SessionStatus::Running
                || (session.cols == target_grid.cols && session.rows == target_grid.rows)
            {
                return Ok(());
            }
            if let Err(err) = pty.resize(target_grid) {
                return Err(TerminalError::Resize {
                    thread_id: session.thread_id.clone(),
                    terminal_id: session.terminal_id.clone(),
                    terminal_pid: pty.pid,
                    cols: target_grid.cols,
                    rows: target_grid.rows,
                    cause: err.to_string(),
                });
            }
            session.cols = target_grid.cols;
            session.rows = target_grid.rows;
            let seq = session.advance_sequence();
            self.publish_event(TerminalEvent::Activity {
                thread_id: session.thread_id.clone(),
                terminal_id: session.terminal_id.clone(),
                sequence: seq,
                has_running_subprocess: session.has_running_subprocess,
                label: session.label(),
                cols: Some(target_grid.cols),
                rows: Some(target_grid.rows),
            });
        }
        Ok(())
    }

    pub async fn clear(self: &Arc<Self>, input: ClearInput) -> Result<(), TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let _guard = lock.lock().await;
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(session) = sessions.get_mut(&key) else {
                return Err(TerminalError::SessionLookup {
                    thread_id: input.thread_id,
                    terminal_id: input.terminal_id,
                });
            };
            session.history.clear();
            let seq = session.advance_sequence();
            // Publish `Cleared` while still holding `sessions` (and before awaiting persistence)
            // so concurrent PTY output can never be published ahead of this clear event.
            self.publish_event(TerminalEvent::Cleared {
                thread_id: session.thread_id.clone(),
                terminal_id: session.terminal_id.clone(),
                sequence: seq,
                pending_control_sequence: session.pending_history_control_sequence.clone(),
            });
        }
        self.flush_persist(&key).await;
        Ok(())
    }

    pub async fn close(self: &Arc<Self>, input: CloseInput) -> Result<(), TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let _guard = lock.lock().await;
        if let Some(terminal_id) = input.terminal_id {
            self.close_session(&input.thread_id, &terminal_id, input.delete_history)
                .await;
            return Ok(());
        }
        let terminal_ids: Vec<String> = {
            self.sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .keys()
                .filter(|k| k.thread_id == input.thread_id)
                .map(|k| k.terminal_id.clone())
                .collect()
        };
        for terminal_id in terminal_ids {
            self.close_session(&input.thread_id, &terminal_id, false)
                .await;
        }
        if input.delete_history
            && let Err(error) = self.history_store.delete_all_for_thread(&input.thread_id)
        {
            tracing::warn!(
                thread_id = input.thread_id,
                %error,
                "failed to delete terminal histories for thread"
            );
        }
        Ok(())
    }

    async fn close_session(&self, thread_id: &str, terminal_id: &str, delete_history: bool) {
        let key = SessionKey::new(thread_id, terminal_id);
        let closed_seq = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .map_or(0, |s| s.event_sequence + 1);
        self.stop_process(&key).await;
        self.ports.unregister_terminal(thread_id, terminal_id);
        self.flush_persist(&key).await;

        {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.closed_keys
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(key.clone());
            if sessions.remove(&key).is_some() {
                self.publish_event(TerminalEvent::Closed {
                    thread_id: thread_id.to_owned(),
                    terminal_id: terminal_id.to_owned(),
                    sequence: closed_seq,
                });
            }
        }
        self.persist_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
        if delete_history && let Err(error) = self.history_store.delete(thread_id, terminal_id) {
            tracing::warn!(
                thread_id,
                terminal_id,
                %error,
                "failed to delete terminal history"
            );
        }
    }

    pub async fn close_idle(self: &Arc<Self>, thread_id: &str, terminal_id: Option<&str>) {
        let lock = self.thread_lock(thread_id);
        let _guard = lock.lock().await;
        let running: Vec<(String, u32, Option<String>, u64)> = {
            self.sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .values()
                .filter_map(|s| {
                    if s.thread_id == thread_id
                        && s.status == SessionStatus::Running
                        && let Some(pid) = s.pid
                        && terminal_id.is_none_or(|id| id == s.terminal_id)
                    {
                        Some((
                            s.terminal_id.clone(),
                            pid,
                            s.shell.clone(),
                            s.activity_mark(),
                        ))
                    } else {
                        None
                    }
                })
                .collect()
        };
        if running.is_empty() {
            return;
        }
        let Ok(table) = tokio::task::spawn_blocking(snapshot_process_table)
            .await
            .unwrap_or_else(|e| Err(anyhow::anyhow!(e)))
        else {
            return;
        };
        for (term_id, pid, shell, mark) in running {
            let res = inspect_terminal_subprocess(&table, pid, shell.as_deref());
            let same_mark = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&SessionKey::new(thread_id, &term_id))
                .is_some_and(|s| s.activity_mark() == mark);
            if !res.has_running_subprocess && same_mark {
                self.close_session(thread_id, &term_id, false).await;
            }
        }
    }

    pub async fn close_on_settle(self: &Arc<Self>, thread_id: &str) {
        {
            let lock = self.thread_lock(thread_id);
            let _guard = lock.lock().await;
            let stop_ids: Vec<String> = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .values()
                .filter(|s| s.thread_id == thread_id && s.stop_on_settle)
                .map(|s| s.terminal_id.clone())
                .collect();
            for term_id in stop_ids {
                self.close_session(thread_id, &term_id, false).await;
            }
        }
        self.close_idle(thread_id, None).await;
    }

    pub async fn has_active_subprocess(&self, thread_id: &str) -> bool {
        let running: Vec<(u32, Option<String>, bool)> = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter_map(|s| {
                if s.thread_id == thread_id
                    && s.status == SessionStatus::Running
                    && !s.stop_on_settle
                    && let Some(pid) = s.pid
                {
                    Some((pid, s.shell.clone(), s.has_running_subprocess))
                } else {
                    None
                }
            })
            .collect();
        if running.is_empty() {
            return false;
        }
        let table = tokio::task::spawn_blocking(snapshot_process_table)
            .await
            .ok()
            .and_then(Result::ok);
        running.into_iter().any(|(pid, shell, last)| match &table {
            Some(t) => inspect_terminal_subprocess(t, pid, shell.as_deref()).has_running_subprocess,
            None => last,
        })
    }

    pub async fn shutdown(&self) {
        let taken: Vec<(SessionKey, Arc<PtyHandle>)> = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sessions
                .iter_mut()
                .filter_map(|(k, s)| s.pty.take().map(|p| (k.clone(), p)))
                .collect()
        };
        for (key, pty) in taken {
            let exited = pty.exited_receiver();
            escalate_kill(pty.pid, exited, &key.thread_id, &key.terminal_id).await;
        }
        // Flush every session (including exited ones still within the 250ms debounce window)
        // before draining state.
        let keys: Vec<SessionKey> = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        for key in keys {
            self.flush_persist(&key).await;
        }
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.persist_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    fn ensure_subprocess_poll_loop(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err()
            || self.poll_started.swap(true, Ordering::SeqCst)
        {
            return;
        }
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut skipped_ticks: u32 = 0;
            let mut failure_count: u32 = 0;
            loop {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                let running: Vec<(SessionKey, u32, u64, Option<String>, u64)> = {
                    manager
                        .sessions
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .iter()
                        .filter_map(|(k, s)| {
                            if s.status == SessionStatus::Running
                                && let Some(pid) = s.pid
                            {
                                Some((
                                    k.clone(),
                                    pid,
                                    s.process_instance_id,
                                    s.shell.clone(),
                                    s.activity_mark(),
                                ))
                            } else {
                                None
                            }
                        })
                        .collect()
                };
                if running.is_empty() {
                    failure_count = 0;
                    skipped_ticks = 0;
                    tokio::time::sleep(SUBPROCESS_POLL_INTERVAL).await;
                    continue;
                }
                let every_ticks = {
                    let quiet = manager
                        .quiet_sessions
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    running
                        .iter()
                        .map(|(k, _, inst, _, mark)| match quiet.get(k) {
                            Some(q)
                                if q.idle_snapshots >= 2
                                    && q.process_instance_id == *inst
                                    && q.mark == *mark =>
                            {
                                if q.process_key.is_none() {
                                    QUIET_SUBPROCESS_TICKS
                                } else {
                                    STEADY_SUBPROCESS_TICKS
                                }
                            }
                            _ => 1,
                        })
                        .min()
                        .unwrap_or(1)
                };
                if skipped_ticks < every_ticks.saturating_sub(1) {
                    skipped_ticks += 1;
                    tokio::time::sleep(SUBPROCESS_POLL_INTERVAL).await;
                    continue;
                }
                skipped_ticks = 0;

                let started = Instant::now();
                let table = tokio::task::spawn_blocking(snapshot_process_table)
                    .await
                    .ok()
                    .and_then(Result::ok);
                let elapsed = started.elapsed();

                let Some(table) = table else {
                    manager
                        .quiet_sessions
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clear();
                    failure_count = (failure_count + 1).min(30);
                    let delay = poll_delay(SUBPROCESS_POLL_INTERVAL, failure_count, elapsed);
                    tokio::time::sleep(delay).await;
                    continue;
                };
                failure_count = 0;

                for (key, pid, inst, shell, mut mark) in running {
                    let prev = manager
                        .quiet_sessions
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&key);
                    let inspect = inspect_terminal_subprocess(&table, pid, shell.as_deref());
                    let still_same = manager
                        .sessions
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(&key)
                        .is_some_and(|s| {
                            s.status == SessionStatus::Running
                                && s.pid == Some(pid)
                                && s.process_instance_id == inst
                        });
                    if !still_same {
                        continue;
                    }
                    manager.ports.register_terminal_processes(
                        &key.thread_id,
                        &key.terminal_id,
                        &inspect.process_ids,
                    );
                    let next_child_label = if inspect.has_running_subprocess {
                        inspect.child_command.clone()
                    } else {
                        None
                    };
                    {
                        let mut sessions = manager
                            .sessions
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let Some(session) = sessions.get_mut(&key) else {
                            continue;
                        };
                        if session.status == SessionStatus::Running
                            && session.pid == Some(pid)
                            && session.process_instance_id == inst
                            && (session.has_running_subprocess != inspect.has_running_subprocess
                                || session.child_command_label != next_child_label)
                        {
                            session.has_running_subprocess = inspect.has_running_subprocess;
                            session.child_command_label = next_child_label.clone();
                            let seq = session.advance_sequence();
                            mark += 1;
                            manager.publish_event(TerminalEvent::Activity {
                                thread_id: session.thread_id.clone(),
                                terminal_id: session.terminal_id.clone(),
                                sequence: seq,
                                has_running_subprocess: inspect.has_running_subprocess,
                                label: session.label(),
                                cols: None,
                                rows: None,
                            });
                        }
                    }
                    let mut sorted_pids = inspect.process_ids;
                    sorted_pids.sort_unstable();
                    let process_key = if inspect.has_running_subprocess {
                        Some(format!(
                            "{}:{}",
                            next_child_label.as_deref().unwrap_or(""),
                            sorted_pids
                                .iter()
                                .map(u32::to_string)
                                .collect::<Vec<_>>()
                                .join(",")
                        ))
                    } else {
                        None
                    };
                    let mark_unchanged = manager
                        .sessions
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(&key)
                        .is_some_and(|s| {
                            s.status == SessionStatus::Running
                                && s.pid == Some(pid)
                                && s.process_instance_id == inst
                                && s.activity_mark() == mark
                        });
                    if mark_unchanged {
                        let idle_snapshots = match prev {
                            Some(p)
                                if p.process_instance_id == inst
                                    && p.mark == mark
                                    && p.process_key == process_key =>
                            {
                                2
                            }
                            _ => 1,
                        };
                        manager
                            .quiet_sessions
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .insert(
                                key,
                                QuietState {
                                    process_instance_id: inst,
                                    mark,
                                    process_key,
                                    idle_snapshots,
                                },
                            );
                    }
                }

                let delay = poll_delay(SUBPROCESS_POLL_INTERVAL, 0, elapsed);
                tokio::time::sleep(delay).await;
            }
        });
    }
}

fn poll_delay(base: Duration, failure_count: u32, elapsed: Duration) -> Duration {
    let backed_off = base
        .saturating_mul(1u32.checked_shl(failure_count.min(16)).unwrap_or(u32::MAX))
        .max(elapsed.saturating_mul(4));
    backed_off.min(MAX_SUBPROCESS_POLL_INTERVAL)
}

fn apply_attach_snapshot_retention(
    mut snapshot: Value,
    max_history_bytes: Option<usize>,
    supports_snapshot_sequence_state: bool,
) -> Value {
    let Some(max_bytes) = max_history_bytes else {
        return snapshot;
    };
    let Some(history) = snapshot.get("history").and_then(Value::as_str) else {
        return snapshot;
    };
    let retained = crate::history::retain_snapshot(history, max_bytes);
    snapshot["history"] = json!(retained.history);
    if supports_snapshot_sequence_state && let Some(state) = retained.sequence_state {
        snapshot["historySequenceState"] = json!(state);
    }
    snapshot
}

struct AttachGuard {
    manager: Arc<TerminalManager>,
    sub_id: u64,
    viewer_key: String,
    viewer_id: String,
    thread_id: String,
    terminal_id: String,
    armed: bool,
}

impl Drop for AttachGuard {
    fn drop(&mut self) {
        if self.armed {
            self.manager.remove_subscriber(self.sub_id);
            if self
                .manager
                .release_viewer(&self.viewer_key, &self.viewer_id)
            {
                self.manager
                    .apply_shared_grid(&self.thread_id, &self.terminal_id);
            }
        }
    }
}

fn spawn_persist_worker(
    manager: std::sync::Weak<TerminalManager>,
    mut rx: mpsc::UnboundedReceiver<PersistCommand>,
) {
    tokio::spawn(async move {
        let mut scheduled: HashMap<SessionKey, Instant> = HashMap::new();
        loop {
            let next_deadline = scheduled.values().copied().min();
            tokio::select! {
                cmd = rx.recv() => {
                    let Some(cmd) = cmd else { return };
                    match cmd {
                        PersistCommand::Schedule(key) => {
                            scheduled.entry(key).or_insert_with(|| Instant::now() + PERSIST_DEBOUNCE);
                        }
                        PersistCommand::Flush(key, done) => {
                            scheduled.remove(&key);
                            if let Some(m) = manager.upgrade() {
                                m.persist_now(&key);
                            }
                            let _ = done.send(());
                        }
                    }
                }
                () = async {
                    match next_deadline {
                        Some(deadline) => tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    let now = Instant::now();
                    let due: Vec<SessionKey> = scheduled
                        .iter()
                        .filter(|(_, d)| **d <= now)
                        .map(|(k, _)| k.clone())
                        .collect();
                    let Some(m) = manager.upgrade() else { return };
                    for key in due {
                        scheduled.remove(&key);
                        m.persist_now(&key);
                    }
                }
            }
        }
    });
}

async fn assert_valid_cwd(cwd: &str) -> Result<(), TerminalError> {
    let owned = cwd.to_owned();
    let meta = tokio::task::spawn_blocking(move || std::fs::metadata(&owned))
        .await
        .map_err(|err| TerminalError::CwdStat {
            cwd: cwd.to_owned(),
            cause: err.to_string(),
        })?
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                TerminalError::CwdNotFound {
                    cwd: cwd.to_owned(),
                }
            } else {
                TerminalError::CwdStat {
                    cwd: cwd.to_owned(),
                    cause: err.to_string(),
                }
            }
        })?;
    if !meta.is_dir() {
        return Err(TerminalError::CwdNotDirectory {
            cwd: cwd.to_owned(),
        });
    }
    Ok(())
}

fn normalize_runtime_env(
    env: Option<BTreeMap<String, String>>,
) -> Option<BTreeMap<String, String>> {
    env.filter(|e| !e.is_empty())
}

fn now_iso() -> String {
    jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

pub fn is_valid_env_key(key: &str) -> bool {
    let units = key.encode_utf16().count();
    if units == 0 || units > MAX_TERMINAL_ID_UNITS {
        return false;
    }
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn decode_open_input(value: Option<&Value>) -> Result<OpenInput, TerminalError> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| TerminalError::Defect("terminal.open payload must be an object".into()))?;
    let thread_id = trimmed_non_empty(obj.get("threadId"), "threadId")?;
    let terminal_id = trimmed_id(obj.get("terminalId"), "terminalId")?;
    let cwd = trimmed_non_empty(obj.get("cwd"), "cwd")?;
    let worktree_path = optional_trimmed_nullable(obj.get("worktreePath"), "worktreePath")?;
    let cols = optional_range(obj.get("cols"), 1, MAX_COLS, "cols")?;
    let rows = optional_range(obj.get("rows"), 1, MAX_ROWS, "rows")?;
    let env = optional_env(obj.get("env"))?;
    let provider_instance_id =
        optional_trimmed(obj.get("providerInstanceId"), "providerInstanceId")?;
    let stop_on_settle = obj
        .get("stopOnSettle")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(OpenInput {
        thread_id,
        terminal_id,
        cwd,
        worktree_path,
        cols,
        rows,
        env,
        provider_instance_id,
        stop_on_settle,
    })
}

pub fn decode_attach_input(value: Option<&Value>) -> Result<AttachInput, TerminalError> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| TerminalError::Defect("terminal.attach payload must be an object".into()))?;
    let thread_id = trimmed_non_empty(obj.get("threadId"), "threadId")?;
    let terminal_id = trimmed_id(obj.get("terminalId"), "terminalId")?;
    let cwd = optional_trimmed(obj.get("cwd"), "cwd")?;
    let worktree_path = optional_trimmed_nullable(obj.get("worktreePath"), "worktreePath")?;
    let cols = optional_range(obj.get("cols"), 1, MAX_COLS, "cols")?;
    let rows = optional_range(obj.get("rows"), 1, MAX_ROWS, "rows")?;
    let env = optional_env(obj.get("env"))?;
    let provider_instance_id =
        optional_trimmed(obj.get("providerInstanceId"), "providerInstanceId")?;
    let stop_on_settle = obj.get("stopOnSettle").and_then(Value::as_bool);
    let restart_if_not_running = obj
        .get("restartIfNotRunning")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let resume = obj.get("resume").and_then(Value::as_bool).unwrap_or(false);
    let max_history_bytes = obj
        .get("maxHistoryBytes")
        .and_then(Value::as_u64)
        .map(|v| v as usize);
    let supports_snapshot_sequence_state = obj
        .get("supportsSnapshotSequenceState")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(AttachInput {
        thread_id,
        terminal_id,
        cwd,
        worktree_path,
        cols,
        rows,
        env,
        provider_instance_id,
        stop_on_settle,
        restart_if_not_running,
        resume,
        max_history_bytes,
        supports_snapshot_sequence_state,
    })
}

pub fn decode_observe_input(value: Option<&Value>) -> Result<ObserveInput, TerminalError> {
    let obj = value.and_then(Value::as_object).ok_or_else(|| {
        TerminalError::Defect("terminal.observe payload must be an object".into())
    })?;
    let thread_id = trimmed_non_empty(obj.get("threadId"), "threadId")?;
    let terminal_id = trimmed_id(obj.get("terminalId"), "terminalId")?;
    let supports_snapshot_sequence_state = obj
        .get("supportsSnapshotSequenceState")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(ObserveInput {
        thread_id,
        terminal_id,
        supports_snapshot_sequence_state,
    })
}

pub fn decode_write_input(value: Option<&Value>) -> Result<WriteInput, TerminalError> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| TerminalError::Defect("terminal.write payload must be an object".into()))?;
    let thread_id = trimmed_non_empty(obj.get("threadId"), "threadId")?;
    let terminal_id = trimmed_id(obj.get("terminalId"), "terminalId")?;
    let data = obj
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| TerminalError::Defect("terminal.write data must be a string".into()))?
        .to_owned();
    if data.encode_utf16().count() > WRITE_MAX_UNITS {
        return Err(TerminalError::Defect(
            "terminal.write data exceeds maximum length".into(),
        ));
    }
    let bracketed_paste = decode_phase(obj.get("bracketedPaste"), "bracketedPaste")?;
    let plain_write = decode_phase(obj.get("plainWrite"), "plainWrite")?;
    if (plain_write == Some(WritePhase::Abort)) != data.is_empty() {
        return Err(TerminalError::Defect(
            "terminal.write plainWrite abort must match empty data".into(),
        ));
    }
    let binary = obj.get("binary").and_then(Value::as_bool).unwrap_or(false);
    let reply = obj.get("reply").and_then(Value::as_bool).unwrap_or(false);
    let expected_pid = match obj.get("expectedPid") {
        None => None,
        Some(v) => {
            let n = v
                .as_u64()
                .filter(|&n| n > 0 && n <= u64::from(u32::MAX))
                .ok_or_else(|| TerminalError::Defect("expectedPid must be positive".into()))?;
            Some(n as u32)
        }
    };
    Ok(WriteInput {
        thread_id,
        terminal_id,
        data,
        bracketed_paste,
        plain_write,
        binary,
        reply,
        expected_pid,
    })
}

pub fn decode_resize_input(value: Option<&Value>) -> Result<ResizeInput, TerminalError> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| TerminalError::Defect("terminal.resize payload must be an object".into()))?;
    let thread_id = trimmed_non_empty(obj.get("threadId"), "threadId")?;
    let terminal_id = trimmed_id(obj.get("terminalId"), "terminalId")?;
    let cols = optional_range(obj.get("cols"), 1, MAX_COLS, "cols")?
        .ok_or_else(|| TerminalError::Defect("terminal.resize cols is required".into()))?;
    let rows = optional_range(obj.get("rows"), 1, MAX_ROWS, "rows")?
        .ok_or_else(|| TerminalError::Defect("terminal.resize rows is required".into()))?;
    Ok(ResizeInput {
        thread_id,
        terminal_id,
        cols,
        rows,
    })
}

pub fn decode_clear_input(value: Option<&Value>) -> Result<ClearInput, TerminalError> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| TerminalError::Defect("terminal.clear payload must be an object".into()))?;
    Ok(ClearInput {
        thread_id: trimmed_non_empty(obj.get("threadId"), "threadId")?,
        terminal_id: trimmed_id(obj.get("terminalId"), "terminalId")?,
    })
}

pub fn decode_close_input(value: Option<&Value>) -> Result<CloseInput, TerminalError> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| TerminalError::Defect("terminal.close payload must be an object".into()))?;
    let thread_id = trimmed_non_empty(obj.get("threadId"), "threadId")?;
    let terminal_id = match obj.get("terminalId") {
        None | Some(Value::Null) => None,
        Some(v) => Some(trimmed_id(Some(v), "terminalId")?),
    };
    let delete_history = obj
        .get("deleteHistory")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(CloseInput {
        thread_id,
        terminal_id,
        delete_history,
    })
}

fn decode_phase(value: Option<&Value>, field: &str) -> Result<Option<WritePhase>, TerminalError> {
    let Some(val) = value else {
        return Ok(None);
    };
    match val.as_str() {
        Some("start") => Ok(Some(WritePhase::Start)),
        Some("continue") => Ok(Some(WritePhase::Continue)),
        Some("end") => Ok(Some(WritePhase::End)),
        Some("abort") => Ok(Some(WritePhase::Abort)),
        _ => Err(TerminalError::Defect(format!("invalid {field}"))),
    }
}

fn trimmed_non_empty(value: Option<&Value>, field: &str) -> Result<String, TerminalError> {
    let raw = value
        .and_then(Value::as_str)
        .ok_or_else(|| TerminalError::Defect(format!("{field} must be a string")))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TerminalError::Defect(format!("{field} must not be empty")));
    }
    Ok(trimmed.to_owned())
}

fn trimmed_id(value: Option<&Value>, field: &str) -> Result<String, TerminalError> {
    let id = trimmed_non_empty(value, field)?;
    if id.encode_utf16().count() > MAX_TERMINAL_ID_UNITS {
        return Err(TerminalError::Defect(format!(
            "{field} exceeds maximum length"
        )));
    }
    Ok(id)
}

fn optional_trimmed(value: Option<&Value>, field: &str) -> Result<Option<String>, TerminalError> {
    match value {
        None => Ok(None),
        Some(v) => trimmed_non_empty(Some(v), field).map(Some),
    }
}

fn optional_trimmed_nullable(
    value: Option<&Value>,
    field: &str,
) -> Result<Option<String>, TerminalError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => trimmed_non_empty(Some(v), field).map(Some),
    }
}

fn optional_range(
    value: Option<&Value>,
    min: u16,
    max: u16,
    field: &str,
) -> Result<Option<u16>, TerminalError> {
    let Some(val) = value else {
        return Ok(None);
    };
    let n = val
        .as_u64()
        .filter(|&n| n >= u64::from(min) && n <= u64::from(max))
        .ok_or_else(|| TerminalError::Defect(format!("{field} out of range")))?;
    Ok(Some(n as u16))
}

fn optional_env(value: Option<&Value>) -> Result<Option<BTreeMap<String, String>>, TerminalError> {
    let Some(val) = value else {
        return Ok(None);
    };
    let obj = val
        .as_object()
        .ok_or_else(|| TerminalError::Defect("env must be an object".into()))?;
    if obj.len() > MAX_ENV_PROPS {
        return Err(TerminalError::Defect("env has too many properties".into()));
    }
    let mut map = BTreeMap::new();
    for (k, v) in obj {
        if !is_valid_env_key(k) {
            return Err(TerminalError::Defect(format!("invalid env key {k}")));
        }
        let s = v
            .as_str()
            .ok_or_else(|| TerminalError::Defect("env value must be string".into()))?;
        if s.encode_utf16().count() > MAX_ENV_VALUE_UNITS {
            return Err(TerminalError::Defect(
                "env value exceeds maximum length".into(),
            ));
        }
        map.insert(k.clone(), s.to_owned());
    }
    Ok(Some(map))
}

fn should_forward_stream_event(
    event: &TerminalEvent,
    thread_id: &str,
    terminal_id: &str,
    floor: &mut Option<u64>,
) -> bool {
    if event.thread_id() != thread_id || event.terminal_id() != terminal_id {
        return false;
    }
    if let Some(f) = *floor {
        if event.is_state_reset() {
            *floor = None;
        } else if event.sequence() <= f {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn opens_writes_clears_reattaches_with_history_and_closes() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        let cwd = dir.path().join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let ports = PortDiscovery::new();
        let manager = TerminalManager::new(&logs, None, ports).unwrap();

        let mut stream = manager
            .attach_stream(
                AttachInput {
                    thread_id: "t-1".into(),
                    terminal_id: "term-1".into(),
                    cwd: Some(cwd.to_string_lossy().into_owned()),
                    worktree_path: None,
                    cols: Some(80),
                    rows: Some(24),
                    env: None,
                    provider_instance_id: None,
                    stop_on_settle: None,
                    restart_if_not_running: false,
                    resume: false,
                    max_history_bytes: None,
                    supports_snapshot_sequence_state: true,
                },
                "viewer-1",
            )
            .await
            .unwrap();
        assert_eq!(stream.initial["type"], "snapshot");
        assert_eq!(stream.initial["snapshot"]["status"], "running");

        manager
            .write(
                WriteInput {
                    thread_id: "t-1".into(),
                    terminal_id: "term-1".into(),
                    data: "echo hello-18d\r".into(),
                    bracketed_paste: None,
                    plain_write: None,
                    binary: false,
                    reply: false,
                    expected_pid: None,
                },
                Some("viewer-1"),
            )
            .await
            .unwrap();

        let mut output = String::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !output.contains("hello-18d") && Instant::now() < deadline {
            if let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(500), stream.receiver.recv()).await
                && ev["type"] == "output"
                && let Some(data) = ev["data"].as_str()
            {
                output.push_str(data);
            }
        }
        assert!(output.contains("hello-18d"), "output was: {output:?}");
        drop(stream);

        // Reattach sees history.
        let stream2 = manager
            .attach_stream(
                AttachInput {
                    thread_id: "t-1".into(),
                    terminal_id: "term-1".into(),
                    cwd: Some(cwd.to_string_lossy().into_owned()),
                    worktree_path: None,
                    cols: Some(80),
                    rows: Some(24),
                    env: None,
                    provider_instance_id: None,
                    stop_on_settle: None,
                    restart_if_not_running: false,
                    resume: false,
                    max_history_bytes: None,
                    supports_snapshot_sequence_state: true,
                },
                "viewer-2",
            )
            .await
            .unwrap();
        assert!(
            stream2.initial["snapshot"]["history"]
                .as_str()
                .unwrap()
                .contains("hello-18d")
        );
        drop(stream2);

        manager
            .clear(ClearInput {
                thread_id: "t-1".into(),
                terminal_id: "term-1".into(),
            })
            .await
            .unwrap();

        manager
            .close(CloseInput {
                thread_id: "t-1".into(),
                terminal_id: Some("term-1".into()),
                delete_history: true,
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn attach_applies_smaller_shared_grid_from_second_viewer() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_path_buf();
        let ports = PortDiscovery::new();
        let manager = TerminalManager::new(dir.path().join("logs"), None, ports).unwrap();

        let _v1 = manager
            .attach_stream(
                AttachInput {
                    thread_id: "t-grid".into(),
                    terminal_id: "term-grid".into(),
                    cwd: Some(cwd.to_string_lossy().into_owned()),
                    worktree_path: None,
                    cols: Some(120),
                    rows: Some(40),
                    env: None,
                    provider_instance_id: None,
                    stop_on_settle: None,
                    restart_if_not_running: false,
                    resume: false,
                    max_history_bytes: None,
                    supports_snapshot_sequence_state: false,
                },
                "viewer-1",
            )
            .await
            .unwrap();
        assert_eq!(_v1.initial["snapshot"]["cols"], 120);
        assert_eq!(_v1.initial["snapshot"]["rows"], 40);

        let v2 = manager
            .attach_stream(
                AttachInput {
                    thread_id: "t-grid".into(),
                    terminal_id: "term-grid".into(),
                    cwd: Some(cwd.to_string_lossy().into_owned()),
                    worktree_path: None,
                    cols: Some(72),
                    rows: Some(22),
                    env: None,
                    provider_instance_id: None,
                    stop_on_settle: None,
                    restart_if_not_running: false,
                    resume: false,
                    max_history_bytes: None,
                    supports_snapshot_sequence_state: false,
                },
                "viewer-2",
            )
            .await
            .unwrap();
        assert_eq!(v2.initial["snapshot"]["cols"], 72);
        assert_eq!(v2.initial["snapshot"]["rows"], 22);

        drop(v2);
        drop(_v1);
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn shutdown_flushes_unpersisted_exited_and_running_history() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        let cwd = dir.path().to_path_buf();

        {
            let manager = TerminalManager::new(logs.clone(), None, PortDiscovery::new()).unwrap();
            let mut stream = manager
                .attach_stream(
                    AttachInput {
                        thread_id: "t-shut".into(),
                        terminal_id: "term-shut".into(),
                        cwd: Some(cwd.to_string_lossy().into_owned()),
                        worktree_path: None,
                        cols: Some(80),
                        rows: Some(24),
                        env: None,
                        provider_instance_id: None,
                        stop_on_settle: None,
                        restart_if_not_running: false,
                        resume: false,
                        max_history_bytes: None,
                        supports_snapshot_sequence_state: false,
                    },
                    "viewer-1",
                )
                .await
                .unwrap();

            manager
                .write(
                    WriteInput {
                        thread_id: "t-shut".into(),
                        terminal_id: "term-shut".into(),
                        data: "printf 'SHUTDOWN_FLUSH_OK\\n'; exit 0\n".into(),
                        binary: false,
                        reply: false,
                        expected_pid: None,
                        bracketed_paste: None,
                        plain_write: None,
                    },
                    None,
                )
                .await
                .unwrap();

            let deadline = Instant::now() + Duration::from_secs(5);
            let mut exited = false;
            while !exited && Instant::now() < deadline {
                if let Ok(Some(ev)) =
                    tokio::time::timeout(Duration::from_millis(500), stream.receiver.recv()).await
                    && ev["type"] == "exited"
                {
                    exited = true;
                }
            }
            assert!(exited, "expected exited event before shutdown");
            drop(stream);
            // Shutdown immediately inside the 250ms persist debounce window.
            manager.shutdown().await;
        }

        let manager2 = TerminalManager::new(logs, None, PortDiscovery::new()).unwrap();
        let snap = manager2
            .open(OpenInput {
                thread_id: "t-shut".into(),
                terminal_id: "term-shut".into(),
                cwd: cwd.to_string_lossy().into_owned(),
                worktree_path: None,
                cols: Some(80),
                rows: Some(24),
                env: None,
                provider_instance_id: None,
                stop_on_settle: false,
            })
            .await
            .unwrap();
        assert!(
            snap["history"]
                .as_str()
                .unwrap_or_default()
                .contains("SHUTDOWN_FLUSH_OK"),
            "persisted history after shutdown was: {:?}",
            snap["history"]
        );
        manager2.shutdown().await;
    }

    #[test]
    fn stream_filter_discards_pre_snapshot_resets_and_keeps_post_floor_events() {
        let mut floor = Some(5);
        let dup_output = TerminalEvent::Output {
            thread_id: "t-1".into(),
            terminal_id: "term-1".into(),
            sequence: 5,
            data: "old".into(),
        };
        assert!(!should_forward_stream_event(
            &dup_output,
            "t-1",
            "term-1",
            &mut floor
        ));

        let next_output = TerminalEvent::Output {
            thread_id: "t-1".into(),
            terminal_id: "term-1".into(),
            sequence: 6,
            data: "new".into(),
        };
        assert!(should_forward_stream_event(
            &next_output,
            "t-1",
            "term-1",
            &mut floor
        ));

        // After the session closes and restarts cleanly, a lower-sequence Started clears floor.
        let restarted = TerminalEvent::Started {
            thread_id: "t-1".into(),
            terminal_id: "term-1".into(),
            sequence: 1,
            snapshot: json!({}),
        };
        assert!(should_forward_stream_event(
            &restarted, "t-1", "term-1", &mut floor
        ));
        assert_eq!(floor, None);
    }

    #[tokio::test]
    async fn wait_active_paste_wakes_even_if_paste_finishes_right_after_unlock() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_path_buf();
        let manager =
            TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();

        let snap = manager
            .open(OpenInput {
                thread_id: "t-paste".into(),
                terminal_id: "term-paste".into(),
                cwd: cwd.to_string_lossy().into_owned(),
                worktree_path: None,
                cols: Some(80),
                rows: Some(24),
                env: None,
                provider_instance_id: None,
                stop_on_settle: false,
            })
            .await
            .unwrap();
        assert_eq!(snap["status"], "running");

        // Start a split write from viewer-1.
        manager
            .write(
                WriteInput {
                    thread_id: "t-paste".into(),
                    terminal_id: "term-paste".into(),
                    data: "one ".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: Some(WritePhase::Start),
                },
                Some("viewer-1"),
            )
            .await
            .unwrap();

        // Launch a concurrent normal write that blocks in `wait_active_paste`, then end the paste.
        let waiter_mgr = manager.clone();
        let waiter = tokio::spawn(async move {
            waiter_mgr
                .write(
                    WriteInput {
                        thread_id: "t-paste".into(),
                        terminal_id: "term-paste".into(),
                        data: "queued".into(),
                        binary: false,
                        reply: false,
                        expected_pid: None,
                        bracketed_paste: None,
                        plain_write: None,
                    },
                    None,
                )
                .await
        });
        tokio::task::yield_now().await;

        manager
            .write(
                WriteInput {
                    thread_id: "t-paste".into(),
                    terminal_id: "term-paste".into(),
                    data: "two".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: Some(WritePhase::End),
                },
                Some("viewer-1"),
            )
            .await
            .unwrap();

        let res = tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("queued write must not strand after split write completes")
            .unwrap();
        assert!(res.is_ok(), "queued write failed: {res:?}");

        manager.shutdown().await;
    }

    #[test]
    fn retain_preserves_existing_snapshot_sequence_state_for_long_unfinished_control() {
        let pending = format!("\x1b]0;{}", "x".repeat(5_000));
        let snap = crate::sanitize::snapshot_history("prefix", &pending, true);
        assert!(snap.sequence_state.is_some());
        let wire = json!({
            "history": snap.history,
            "historySequenceState": snap.sequence_state,
        });
        let retained = apply_attach_snapshot_retention(wire, Some(3), true);
        assert_eq!(retained["history"], "fix");
        assert_eq!(retained["historySequenceState"], json!(snap.sequence_state));
    }

    #[tokio::test]
    async fn attach_guard_releases_viewer_and_restores_grid_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let manager =
            TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
        let v1 = manager
            .attach_stream(
                AttachInput {
                    thread_id: "t-cancel".into(),
                    terminal_id: "term-cancel".into(),
                    cwd: Some(dir.path().to_string_lossy().into_owned()),
                    worktree_path: None,
                    cols: Some(120),
                    rows: Some(40),
                    env: None,
                    provider_instance_id: None,
                    stop_on_settle: None,
                    restart_if_not_running: false,
                    resume: false,
                    max_history_bytes: None,
                    supports_snapshot_sequence_state: false,
                },
                "viewer-1",
            )
            .await
            .unwrap();

        let key = SessionKey::new("t-cancel", "term-cancel");
        let viewer_key = key.viewer_key();
        manager.retain_viewer(&viewer_key, "viewer-2", Some(Grid { cols: 40, rows: 12 }));
        let (sub_id, _rx) = manager.register_raw_subscriber();
        let guard = AttachGuard {
            manager: manager.clone(),
            sub_id,
            viewer_key: viewer_key.clone(),
            viewer_id: "viewer-2".into(),
            thread_id: "t-cancel".into(),
            terminal_id: "term-cancel".into(),
            armed: true,
        };
        assert_eq!(
            manager.shared_grid(&viewer_key),
            Some(Grid { cols: 40, rows: 12 })
        );
        drop(guard);
        assert_eq!(
            manager.shared_grid(&viewer_key),
            Some(Grid {
                cols: 120,
                rows: 40
            })
        );
        assert!(
            !manager
                .subscribers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&sub_id)
        );
        drop(v1);
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn concurrent_split_paste_starts_serialize_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let manager =
            TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
        let _snap = manager
            .open(OpenInput {
                thread_id: "t-race".into(),
                terminal_id: "term-race".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                worktree_path: None,
                cols: Some(80),
                rows: Some(24),
                env: None,
                provider_instance_id: None,
                stop_on_settle: false,
            })
            .await
            .unwrap();

        manager
            .write(
                WriteInput {
                    thread_id: "t-race".into(),
                    terminal_id: "term-race".into(),
                    data: "a".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: Some(WritePhase::Start),
                },
                Some("viewer-1"),
            )
            .await
            .unwrap();

        let mgr2 = manager.clone();
        let start2 = tokio::spawn(async move {
            mgr2.write(
                WriteInput {
                    thread_id: "t-race".into(),
                    terminal_id: "term-race".into(),
                    data: "b".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: Some(WritePhase::Start),
                },
                Some("viewer-2"),
            )
            .await
        });
        let mgr3 = manager.clone();
        let start3 = tokio::spawn(async move {
            mgr3.write(
                WriteInput {
                    thread_id: "t-race".into(),
                    terminal_id: "term-race".into(),
                    data: "c".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: Some(WritePhase::Start),
                },
                Some("viewer-3"),
            )
            .await
        });
        tokio::task::yield_now().await;

        manager
            .write(
                WriteInput {
                    thread_id: "t-race".into(),
                    terminal_id: "term-race".into(),
                    data: "a-end".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: Some(WritePhase::End),
                },
                Some("viewer-1"),
            )
            .await
            .unwrap();

        // Both waiting starts proceed sequentially once viewer-1 ends; each holds the active slot
        // and only completes its own End after acquiring it. Let's observe the winner cleanly.
        tokio::time::sleep(Duration::from_millis(25)).await;
        let owner = {
            let pastes = manager
                .active_pastes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .values()
                .next()
                .cloned()
                .unwrap();
            pastes.lock().await.as_ref().map(|p| p.owner.clone())
        }
        .expect("one waiting Start must now own the active paste slot");
        manager
            .write(
                WriteInput {
                    thread_id: "t-race".into(),
                    terminal_id: "term-race".into(),
                    data: "winner-end".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: Some(WritePhase::End),
                },
                Some(&owner),
            )
            .await
            .unwrap();

        let r2 = tokio::time::timeout(Duration::from_secs(2), start2)
            .await
            .unwrap()
            .unwrap();
        let r3 = tokio::time::timeout(Duration::from_secs(2), start3)
            .await
            .unwrap()
            .unwrap();
        assert!(r2.is_ok(), "start2 failed: {r2:?}");
        assert!(r3.is_ok(), "start3 failed: {r3:?}");
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn cancelled_paste_start_still_owns_and_closes_its_paste() {
        let dir = tempfile::tempdir().unwrap();
        let manager =
            TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
        manager
            .open(OpenInput {
                thread_id: "t-cancel".into(),
                terminal_id: "term-cancel".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                worktree_path: None,
                cols: Some(80),
                rows: Some(24),
                env: None,
                provider_instance_id: None,
                stop_on_settle: false,
            })
            .await
            .unwrap();
        let paste = |data: &str, phase| WriteInput {
            thread_id: "t-cancel".into(),
            terminal_id: "term-cancel".into(),
            data: data.into(),
            binary: false,
            reply: false,
            expected_pid: None,
            bracketed_paste: Some(phase),
            plain_write: None,
        };

        // The request is dropped while the opening marker is queued on the PTY writer.
        let mut start =
            Box::pin(manager.write(paste("\x1b[200~head", WritePhase::Start), Some("viewer")));
        tokio::select! {
            biased;
            result = &mut start => result.unwrap(),
            () = std::future::ready(()) => {}
        }
        drop(start);

        let mut owned = false;
        for _ in 0..200 {
            let lock = manager
                .active_pastes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .values()
                .next()
                .cloned()
                .unwrap();
            if lock.lock().await.is_some() {
                owned = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            owned,
            "the written start must still own a paste with a timeout"
        );
        manager
            .write(paste("tail\x1b[201~", WritePhase::End), Some("viewer"))
            .await
            .unwrap();
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn persist_now_and_flush_persist_do_not_duplicate_history() {
        let dir = tempfile::tempdir().unwrap();
        let manager =
            TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
        let _snap = manager
            .open(OpenInput {
                thread_id: "t-dup".into(),
                terminal_id: "term-dup".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                worktree_path: None,
                cols: Some(80),
                rows: Some(24),
                env: None,
                provider_instance_id: None,
                stop_on_settle: false,
            })
            .await
            .unwrap();

        let key = SessionKey::new("t-dup", "term-dup");
        {
            let mut sessions = manager
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let session = sessions.get_mut(&key).unwrap();
            session.history.clear();
            session.history.append("unique-line-1\nunique-line-2\n");
        }

        let m1 = manager.clone();
        let k1 = key.clone();
        let m2 = manager.clone();
        let k2 = key.clone();
        let (r1, ()) = tokio::join!(
            tokio::task::spawn_blocking(move || m1.persist_now(&k1)),
            async move { m2.flush_persist(&k2).await }
        );
        r1.unwrap();
        let loaded = manager.history_store.load("t-dup", "term-dup").unwrap();
        let text = loaded.value();
        assert_eq!(text.matches("unique-line-1").count(), 1);
        assert_eq!(text.matches("unique-line-2").count(), 1);
        manager.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clear_publishes_cleared_event_before_flush_persist_and_subsequent_output() {
        let dir = tempfile::tempdir().unwrap();
        let manager =
            TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
        let mut sub = manager.subscribe();
        let _snap = manager
            .open(OpenInput {
                thread_id: "t-clear-order".into(),
                terminal_id: "term-clear-order".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                worktree_path: None,
                cols: Some(80),
                rows: Some(24),
                env: None,
                provider_instance_id: None,
                stop_on_settle: false,
            })
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(ev) = sub.receiver.recv().await {
                if matches!(ev, TerminalEvent::Started { .. }) {
                    break;
                }
            }
        })
        .await
        .unwrap();

        manager
            .write(
                WriteInput {
                    thread_id: "t-clear-order".into(),
                    terminal_id: "term-clear-order".into(),
                    data: "echo before-clear\r".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: None,
                },
                None,
            )
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            let mut seen = String::new();
            while let Some(ev) = sub.receiver.recv().await {
                if let TerminalEvent::Output { data, .. } = ev {
                    seen.push_str(&data);
                    if seen.contains("before-clear") {
                        break;
                    }
                }
            }
        })
        .await
        .unwrap();

        let key = SessionKey::new("t-clear-order", "term-clear-order");
        let persist_lock = manager.persist_lock(&key);
        let (locked_tx, locked_rx) = oneshot::channel::<()>();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _guard = persist_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _ = locked_tx.send(());
            let _ = release_rx.blocking_recv();
        });
        locked_rx.await.unwrap();

        let clear_handle = tokio::spawn({
            let manager = manager.clone();
            async move {
                manager
                    .clear(ClearInput {
                        thread_id: "t-clear-order".into(),
                        terminal_id: "term-clear-order".into(),
                    })
                    .await
            }
        });

        // Wait for `Cleared` BEFORE releasing `persist_lock`: it must be published before persistence completes.
        let cleared_seq = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match sub.receiver.recv().await.unwrap() {
                    TerminalEvent::Cleared { sequence, .. } => return sequence,
                    TerminalEvent::Output { data, .. } => {
                        assert!(
                            !data.contains("after-clear"),
                            "new output arrived before Cleared: {data:?}"
                        );
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(
            !clear_handle.is_finished(),
            "clear should still be awaiting flush_persist while persist_lock is held"
        );

        // Concurrent metadata subscription + PTY output while `clear` is blocked in `flush_persist`.
        let _meta = manager.subscribe_metadata();
        manager
            .write(
                WriteInput {
                    thread_id: "t-clear-order".into(),
                    terminal_id: "term-clear-order".into(),
                    data: "echo after-clear\r".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: None,
                },
                None,
            )
            .await
            .unwrap();

        let output_seq = tokio::time::timeout(Duration::from_secs(5), async {
            let mut seen = String::new();
            while let Some(ev) = sub.receiver.recv().await {
                if let TerminalEvent::Output { sequence, data, .. } = ev {
                    assert!(
                        sequence > cleared_seq,
                        "expected Output sequence > cleared_seq ({cleared_seq}), got {sequence}"
                    );
                    seen.push_str(&data);
                    if seen.contains("after-clear") {
                        return sequence;
                    }
                }
            }
            panic!("subscription ended before after-clear output");
        })
        .await
        .unwrap();
        assert!(output_seq > cleared_seq);

        let _ = release_tx.send(());
        holder.join().unwrap();
        tokio::time::timeout(Duration::from_secs(5), clear_handle)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn stop_process_signals_pty_before_awaiting_paste_lock() {
        let dir = tempfile::tempdir().unwrap();
        let manager =
            TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
        let mut sub = manager.subscribe();
        manager
            .open(OpenInput {
                thread_id: "t-blocked-paste".into(),
                terminal_id: "term-blocked-paste".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                worktree_path: None,
                cols: Some(80),
                rows: Some(24),
                env: None,
                provider_instance_id: None,
                stop_on_settle: false,
            })
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(ev) = sub.receiver.recv().await {
                if matches!(ev, TerminalEvent::Started { .. }) {
                    break;
                }
            }
        })
        .await
        .unwrap();

        manager
            .write(
                WriteInput {
                    thread_id: "t-blocked-paste".into(),
                    terminal_id: "term-blocked-paste".into(),
                    data: "stty -icanon -echo; printf 'paste-ready\\n'; exec sleep 600\r".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: None,
                },
                None,
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut output = String::new();
            while let Some(event) = sub.receiver.recv().await {
                if let TerminalEvent::Output { data, .. } = event {
                    output.push_str(&data);
                    if output.contains("paste-ready\r\n") {
                        return;
                    }
                }
            }
            panic!("terminal exited before the command was ready");
        })
        .await
        .unwrap();

        let blocked_write = tokio::spawn({
            let manager = manager.clone();
            async move {
                manager
                    .write(
                        WriteInput {
                            thread_id: "t-blocked-paste".into(),
                            terminal_id: "term-blocked-paste".into(),
                            data: "X".repeat(65_536),
                            binary: false,
                            reply: false,
                            expected_pid: None,
                            bracketed_paste: None,
                            plain_write: Some(WritePhase::Start),
                        },
                        Some("viewer-1"),
                    )
                    .await
            }
        });
        let key = SessionKey::new("t-blocked-paste", "term-blocked-paste");
        let instance_id = manager
            .sessions
            .lock()
            .unwrap()
            .get(&key)
            .unwrap()
            .process_instance_id;
        let paste = manager
            .active_pastes
            .lock()
            .unwrap()
            .get(&instance_id)
            .unwrap()
            .clone();
        tokio::time::timeout(Duration::from_secs(5), async {
            while paste.try_lock().is_ok() {
                assert!(
                    !blocked_write.is_finished(),
                    "the PTY write must stay blocked"
                );
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the blocked write must hold the paste lock");
        assert!(!blocked_write.is_finished());

        tokio::time::timeout(
            Duration::from_secs(3),
            manager.close(CloseInput {
                thread_id: "t-blocked-paste".into(),
                terminal_id: Some("term-blocked-paste".into()),
                delete_history: true,
            }),
        )
        .await
        .expect("close must not deadlock while split write holds paste_lock")
        .unwrap();

        let _ = tokio::time::timeout(Duration::from_secs(2), blocked_write)
            .await
            .expect("blocked write task should unwind after close cancels writes");
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn attach_cancellation_mid_startup_completes_for_reconnect() {
        let dir = tempfile::tempdir().unwrap();
        let manager =
            TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let key = SessionKey::new("t-cancel-start", "term-cancel-start");

        let attach_fut = manager.attach_stream(
            AttachInput {
                thread_id: "t-cancel-start".into(),
                terminal_id: "term-cancel-start".into(),
                cwd: Some(cwd.clone()),
                worktree_path: None,
                cols: Some(80),
                rows: Some(24),
                env: None,
                provider_instance_id: None,
                stop_on_settle: None,
                restart_if_not_running: true,
                resume: false,
                max_history_bytes: None,
                supports_snapshot_sequence_state: true,
            },
            "viewer-1",
        );

        let manager_poll = manager.clone();
        let key_poll = key.clone();
        let wait_starting = tokio::time::timeout(Duration::from_secs(5), async move {
            loop {
                let is_starting = {
                    let sessions = manager_poll
                        .sessions
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    sessions
                        .get(&key_poll)
                        .is_some_and(|s| s.status == SessionStatus::Starting)
                };
                if is_starting {
                    break;
                }
                tokio::task::yield_now().await;
            }
        });

        tokio::select! {
            _ = attach_fut => panic!("attach finished before we simulated client cancellation"),
            res = wait_starting => res.unwrap(),
        }

        // Reconnect with `resume: true`: background startup must have completed with a live PTY.
        let mut resumed = tokio::time::timeout(
            Duration::from_secs(5),
            manager.attach_stream(
                AttachInput {
                    thread_id: "t-cancel-start".into(),
                    terminal_id: "term-cancel-start".into(),
                    cwd: Some(cwd),
                    worktree_path: None,
                    cols: Some(80),
                    rows: Some(24),
                    env: None,
                    provider_instance_id: None,
                    stop_on_settle: None,
                    restart_if_not_running: true,
                    resume: true,
                    max_history_bytes: None,
                    supports_snapshot_sequence_state: true,
                },
                "viewer-2",
            ),
        )
        .await
        .expect("startup must release the thread lock")
        .unwrap();
        assert_eq!(resumed.initial["snapshot"]["status"], "running");
        assert!(resumed.initial["snapshot"]["pid"].as_u64().is_some());

        manager
            .write(
                WriteInput {
                    thread_id: "t-cancel-start".into(),
                    terminal_id: "term-cancel-start".into(),
                    data: "echo recovered-after-cancel\r".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: None,
                },
                None,
            )
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            let mut seen = String::new();
            while let Some(ev) = resumed.receiver.recv().await {
                if ev["type"] == "output"
                    && let Some(data) = ev["data"].as_str()
                {
                    seen.push_str(data);
                    if seen.contains("recovered-after-cancel") {
                        break;
                    }
                }
            }
            assert!(seen.contains("recovered-after-cancel"));
        })
        .await
        .unwrap();
        manager.shutdown().await;
    }
}
