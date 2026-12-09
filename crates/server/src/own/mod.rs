//! Own mode: `tern-server --own <base dir>` serves a base folder itself, with
//! the provider bridge running upstream's provider adapters
//! (`docs/server-orchestration.md`, "Phase 2: own mode"). A folder with no
//! database starts with an empty one.
//!
//! It takes the folder's owner lock as upstream does (`lock`), so two
//! servers never serve one folder at once, and opens the database read-write
//! on upstream's schema (`db`).
//!
//! What it serves so far: `server.probe`, the settings file with
//! `server.updateSettings` and `subscribeServerConfig`, the provider
//! bridge's settings, `projects.mutate` (`projects`), the thread commands
//! of `orchestration.dispatchCommand` (`threads`), and
//! `orchestration.subscribeThread` with the thread history route (`reads`,
//! `http`), each importing a pending V1 transcript first (`legacy`), and
//! `orchestration.getTurnItem`, `orchestration.getArchivedShellSnapshot`,
//! `orchestration.searchThreads` and `orchestration.subscribeShell` with project enrichment
//! (`shell`), attachment uploads and asset URLs with their routes (`assets`), and a folder's
//! branches and status with `vcs.listRefs`, `vcs.refreshStatus`, `vcs.switchRef` and
//! `vcs.createRef` (`vcs`). Every other
//! method is answered as upstream answers a method it does not have.
//!
//! Sockets and routes authenticate with the sessions own mode issues (`access`): pairing codes
//! traded at `/oauth/token`, renewals, WebSocket tickets and DPoP proofs. Own mode describes
//! itself at `/.well-known/t3/environment` (`environment`) and says where it listens in the
//! runtime file (`runtime`).

pub use tern_server_assets as assets;
pub use tern_server_auth::access;
pub use tern_server_command_output as command_output;
mod antigravity;
mod config;
pub use tern_server_store::db;
pub mod devices;
pub mod environment;
pub use tern_server_projects::folders;
mod http;
pub use tern_server_projection::legacy;
pub use tern_server_store::lock;
use tern_server_store::maintenance;
pub mod mcp;
pub use tern_server_projects as projects;
pub mod providers;
pub use tern_server_projection::reads;
pub mod login_shell;
pub mod runtime;
mod rust_adapters;
pub use tern_server_scheduled as scheduled_tasks;
#[cfg(test)]
mod scheduled_tasks_tests;
use tern_server_auth::scopes;
pub use tern_server_projection::shell_reads as shell;
use tern_server_store::secrets;
pub use tern_server_store::settings;
pub use tern_server_store::settings_secrets;
mod socket;
pub use tern_server_terminals as terminals;
pub use tern_server_text_generation as text_generation;
pub use tern_server_threads::threads;
pub use tern_server_threads::turns;
pub use tern_server_vcs as vcs;
pub use tern_server_vcs::source_control;

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Full};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::bridge;
use crate::orchestration::enrich::{self, Enrichment};
use crate::orchestration::identity;
pub use settings::Settings;
pub use threads::thread::iso;

pub use tern_server_wire::Body;

/// What own mode serves from one base folder.
pub struct Own {
    base_dir: PathBuf,
    /// Where the server started, as upstream's `cwd`.
    cwd: PathBuf,
    pub access: Arc<access::Access>,
    /// What own mode says about itself, once it listens.
    environment: OnceLock<environment::Environment>,
    pub settings: Arc<Settings>,
    pub db: Arc<db::Database>,
    pub projects: Arc<projects::Projects>,
    pub threads: Arc<threads::Threads>,
    pub turns: Arc<turns::Turns>,
    pub reads: Arc<reads::Reads>,
    pub shell: Arc<shell::Shell>,
    pub legacy: Arc<legacy::Legacy>,
    pub assets: Arc<assets::Assets>,
    pub vcs: Arc<vcs::Vcs>,
    pub source_control: Arc<source_control::SourceControl>,
    pub providers: Arc<providers::Providers>,
    /// The leases of the managed Antigravity agents tern runs (`antigravity`).
    antigravity_leases: Arc<antigravity::Leases>,
    pub terminals: Arc<terminals::manager::TerminalManager>,
    pub ports: Arc<terminals::ports::PortDiscovery>,
    pub devices: Arc<devices::DeviceHub>,
    pub scheduled_tasks: Arc<scheduled_tasks::ScheduledTasks>,
    /// The stateless reads: host resources, browsing, file reads and search.
    pub file_reads: Arc<crate::reads::Reads>,
    /// The `tern-server` program agents run for its subcommands, when it is not this process's.
    server_program: OnceLock<PathBuf>,
    _lock: lock::OwnerLock,
}

/// Why own mode cannot serve a folder.
#[derive(Debug)]
pub enum OpenError {
    Lock(lock::LockError),
    Database(db::OpenError),
    Terminals(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lock(error) => error.fmt(f),
            Self::Database(error) => error.fmt(f),
            Self::Terminals(error) => f.write_str(error),
        }
    }
}

impl std::error::Error for OpenError {}

impl Own {
    /// Own mode on `base_dir`, which it lays out as upstream does
    /// (`userdata/settings.json`, `userdata/statev2.sqlite`, and so on). It
    /// holds the folder's owner lock until dropped.
    pub fn open(
        base_dir: impl Into<PathBuf>,
        cwd: impl Into<PathBuf>,
    ) -> Result<Arc<Self>, OpenError> {
        Self::open_with(base_dir, cwd, identity::Tools::system())
    }

    /// [`open`](Self::open), with the Git and ssh that look up repository identities, so tests
    /// can give them a scratch home.
    pub fn open_with(
        base_dir: impl Into<PathBuf>,
        cwd: impl Into<PathBuf>,
        tools: identity::Tools,
    ) -> Result<Arc<Self>, OpenError> {
        let base_dir = base_dir.into();
        let cwd = cwd.into();
        let state = state_dir(&base_dir);
        let lock = lock::acquire(&state).map_err(OpenError::Lock)?;
        let db = Arc::new(db::Database::open(&state).map_err(OpenError::Database)?);
        turns::write::forget_prompt_hints(&db);
        let settings = Settings::open(state.join("settings.json"));
        let access = access::Access::new(db.clone(), &state);
        let legacy = legacy::Legacy::new(db.clone());
        let reads = reads::Reads::new(db.clone(), legacy.clone());
        let turns = turns::Turns::new(db.clone(), settings.clone(), reads.viewers.clone());
        if std::env::var_os("TERN_RUST_DEVICES").as_deref() == Some(std::ffi::OsStr::new("1")) {
            turns.attach_device_service(Arc::new(tern_server_devices::DeviceService::local(
                settings.clone(),
                &base_dir,
                &cwd,
            )));
        }
        let ports = terminals::ports::PortDiscovery::new();
        let terminals = terminals::manager::TerminalManager::new(
            state.join("logs/terminals"),
            Some(settings.clone()),
            ports.clone(),
        )
        .map_err(|error| OpenError::Terminals(error.to_string()))?;
        turns.attach_terminals(terminals.clone());
        let assets = assets::Assets::new(&base_dir, &state);
        let worktrees = tern_server_vcs::worktrees::Worktrees::new(
            crate::reads::ServerPaths::own(&base_dir, &state).worktrees_dir(),
            std::env::home_dir()
                .map(|home| home.display().to_string())
                .unwrap_or_default(),
        );
        let threads = threads::Threads::new(
            db.clone(),
            legacy.clone(),
            state.clone(),
            turns.clone(),
            assets.clone(),
            Arc::new(worktrees),
        );
        let source_control = source_control::SourceControl::new();
        let refine: identity::Refine = {
            let source_control = source_control.clone();
            Arc::new(move |identity: &Value| source_control.refine_identity(identity))
        };
        let enrichment = Enrichment::new(enrich::Settled(tools, Some(refine)));
        let projects = projects::Projects::new(
            db.clone(),
            settings.clone(),
            threads.clone(),
            enrichment.clone(),
        );
        // A No project copied from another base dir moves into this one's scratch before
        // anything runs in it.
        projects.repair_scratch(&base_dir);
        let shell = shell::Shell::new(db.clone(), legacy.clone(), enrichment);
        let vcs = vcs::Vcs::new(db.clone(), settings.clone(), source_control.clone());
        let scheduled_tasks =
            scheduled_tasks::ScheduledTasks::new(db.clone(), threads.clone(), state.clone());
        let file_reads =
            crate::reads::Reads::new(crate::reads::ServerPaths::own(&base_dir, &state));
        Ok(Arc::new(Self {
            base_dir,
            cwd,
            access,
            environment: OnceLock::new(),
            settings,
            db,
            projects,
            threads,
            turns,
            reads,
            shell,
            legacy,
            assets,
            vcs,
            source_control,
            providers: providers::Providers::new(),
            antigravity_leases: Arc::default(),
            terminals,
            ports,
            devices: devices::DeviceHub::new(),
            scheduled_tasks,
            file_reads,
            server_program: OnceLock::new(),
            _lock: lock,
        }))
    }

    /// Reconciles the provider work a restart left, as upstream does before it takes commands
    /// (`ProviderRuntimeRecoveryService.recover`), or that a shutdown leaves.
    pub async fn recover(&self, trigger: turns::recovery::Trigger) {
        self.turns.recover(trigger).await;
    }

    /// Imports the V1 transcripts still pending in the background, as upstream does once it
    /// starts (`importPendingTranscripts`).
    pub fn import_legacy_transcripts_later(&self) {
        let legacy = self.legacy.clone();
        tokio::task::spawn_blocking(move || legacy.import_pending());
    }

    /// Starts the database maintenance upstream runs in the background: compaction every six
    /// hours and reclaiming free pages every minute (`maintenance`).
    pub fn maintain_database(&self) {
        maintenance::start(self.db.clone());
    }

    /// Starts the sweep that settles threads the settings settle, every minute
    /// (`ThreadSettlementService`).
    pub fn settle_threads_automatically(&self) {
        self.threads.settle_automatically();
    }

    /// Starts the usage-limit recovery worker (`UsageLimitRecoveryWorker`), auto-arming eligible
    /// usage-limit failures and resuming them once their reset/snooze window expires.
    pub fn recover_limited_threads(&self) {
        self.threads.recover_limited_threads();
    }

    /// Starts the pull request sync and watches (`PullRequestSyncReactor`,
    /// `PullRequestWatchReactor`), which read linked pull requests through the bridge.
    pub fn follow_pull_requests(&self) {
        self.threads
            .follow_pull_requests(self.source_control.clone());
    }

    /// Starts the scheduled task runner (`ScheduledTaskService`): runs a restart left are
    /// recorded as interrupted, then due tasks start every five seconds.
    pub fn run_scheduled_tasks(&self) {
        self.scheduled_tasks.start();
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    fn state_dir(&self) -> PathBuf {
        state_dir(&self.base_dir)
    }

    /// What the provider bridge starts with: the folders and the settings as
    /// they are at that moment, so a restarted bridge gets the current ones.
    pub fn bridge_options(
        self: &Arc<Self>,
        command: bridge::Command,
        handler: Arc<dyn bridge::Handler>,
    ) -> bridge::Options {
        let mut options = bridge::Options::new(command, handler);
        let own = self.clone();
        options.initialize = Box::new(move || {
            json!({
                "paths": { "cwd": own.cwd, "baseDir": own.base_dir },
                "settings": own.settings.for_bridge(&own.settings.current()),
            })
        });
        options
    }

    /// Runs turns through a provider bridge started with `command`, which gets each settings
    /// change and is every provider instance's adapter (`tern-server-provider`'s registry). It starts now, as upstream loads its adapters when it starts, so the first turn
    /// does not wait for it.
    /// Names the `tern-server` program agents run for its subcommands (`acp-mcp-bridge`), for a
    /// server that runs inside another program, such as a test.
    pub fn set_server_program(&self, program: PathBuf) {
        let _ = self.server_program.set(program);
    }

    /// The `tern-server` program: the one set, else this process's.
    pub(crate) fn server_program(&self) -> PathBuf {
        self.server_program
            .get()
            .cloned()
            .or_else(|| std::env::current_exe().ok())
            .unwrap_or_else(|| PathBuf::from("tern-server"))
    }

    pub fn attach_bridge(self: &Arc<Self>, command: bridge::Command) {
        let options = self.bridge_options(
            command.clone(),
            Arc::new(Requests {
                own: Arc::downgrade(self),
            }),
        );
        let (bridge, mut events) = bridge::Bridge::new(options);
        // Provider notifications go to `providers`, the rest to the turns.
        let (forward, turn_events) = tokio::sync::mpsc::channel(256);
        let providers = self.providers.clone();
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                match &event {
                    bridge::Event::Notification { method, params, .. }
                        if providers.route(method, params) =>
                    {
                        continue;
                    }
                    bridge::Event::Exited { .. } => providers.exited(),
                    bridge::Event::Notification { .. } => {}
                }
                if forward.send(event).await.is_err() {
                    return;
                }
            }
        });
        // Every instance's adapter is the bridge's, but for the drivers that run on a Rust
        // adapter (`rust_adapters`).
        let (sink, adapter_events) = tokio::sync::mpsc::channel(256);
        let adapter: Arc<dyn tern_server_provider::ProviderAdapter> =
            tern_server_provider::BridgeAdapter::new(bridge.clone(), turn_events, sink.clone());
        let adapters = rust_adapters::registry(self, &command, &bridge, adapter, sink);
        self.turns
            .attach(bridge.clone(), Arc::new(adapters), adapter_events);
        self.providers.attach(bridge.clone());
        self.source_control.attach(bridge.clone());
        self.turns.mcp.attach(bridge.clone());
        self.devices.attach(bridge.clone());
        self.follow_settings(bridge.clone());
        tokio::spawn(async move {
            if let Err(error) = bridge.client().await {
                tracing::warn!(%error, "the provider bridge did not start");
            }
        });
    }

    /// Sends each settings change to the bridge while it runs. A bridge that
    /// is not running gets the settings when it starts.
    pub fn follow_settings(self: &Arc<Self>, bridge: Arc<bridge::Bridge>) {
        let mut changes = self.settings.subscribe();
        let own = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
                let Some(own) = own.upgrade() else { return };
                // The settings as they are now: a change queued from before
                // the bridge started must not send it older ones.
                let settings = own.settings.for_bridge(&own.settings.current());
                if let Some(client) = bridge.running().await {
                    let _ = client.notify("settings.changed", json!({ "settings": settings }));
                }
            }
        });
    }
}

/// What the bridge asks own mode: the turns' questions, and the project shells upstream's
/// `PullRequestService` reads through `ProjectService`.
struct Requests {
    own: std::sync::Weak<Own>,
}

impl bridge::Handler for Requests {
    fn request(
        &self,
        method: String,
        params: Value,
    ) -> futures_util::future::BoxFuture<'static, Result<Value, bridge::RpcError>> {
        let own = self.own.clone();
        Box::pin(async move {
            let own = own.upgrade().ok_or_else(|| {
                bridge::RpcError::new(bridge::RpcError::INTERNAL, "own mode stopped")
            })?;
            let failed = |error: String| bridge::RpcError::new(bridge::RpcError::FAILED, error);
            let joined = |error: tokio::task::JoinError| {
                bridge::RpcError::new(bridge::RpcError::INTERNAL, error.to_string())
            };
            match method.as_str() {
                "projects.shells" => {
                    let ids: Option<Vec<String>> = params
                        .get("projectIds")
                        .and_then(|ids| serde_json::from_value(ids.clone()).ok());
                    tokio::task::spawn_blocking(move || own.shell.project_shells(ids.as_deref()))
                        .await
                        .map_err(joined)?
                        .map_err(failed)
                }
                method if method.starts_with("credentials.") || method.starts_with("secrets.") => {
                    let method = method.to_owned();
                    let secrets_dir = secrets::dir(&own.state_dir());
                    tokio::task::spawn_blocking(move || {
                        secret_request(&secrets_dir, &method, &params)
                    })
                    .await
                    .map_err(joined)?
                }
                // What the Git actions read and dispatch (`bridge/src/sourceControl.ts`).
                "threads.project" => {
                    let thread_id = params["threadId"].as_str().unwrap_or_default().to_owned();
                    let db = own.db.clone();
                    let project =
                        tokio::task::spawn_blocking(move || thread_project(&db, &thread_id))
                            .await
                            .map_err(joined)?
                            .map_err(|error| failed(error.to_string()))?;
                    Ok(project.map_or(Value::Null, |id| json!({ "projectId": id })))
                }
                // A thread's shell for the agent tools (`bridge/src/mcp.ts`): `null` when missing,
                // a deleted one with its `deletedAt`.
                "threads.shell" => {
                    let thread_id = params["threadId"].as_str().unwrap_or_default().to_owned();
                    let shell = own.shell.clone();
                    tokio::task::spawn_blocking(move || shell.thread_shell(&thread_id))
                        .await
                        .map_err(joined)?
                        .map_err(failed)
                }
                "threads.projection" => {
                    let thread_id = params["threadId"].as_str().unwrap_or_default().to_owned();
                    let db = own.db.clone();
                    tokio::task::spawn_blocking(move || reads::full_projection(&db, &thread_id))
                        .await
                        .map_err(joined)?
                        .map_err(failed)
                }
                // A fork ancestor's runs, which the Git actions credit models from
                // (`getThreadRecords(thread, ["runs"])`); missing for a thread that is not there.
                "threads.runs" => {
                    let thread_id = params["threadId"].as_str().unwrap_or_default().to_owned();
                    let db = own.db.clone();
                    tokio::task::spawn_blocking(move || reads::thread_runs(&db, &thread_id))
                        .await
                        .map_err(joined)?
                        .map_err(failed)
                }
                // What the thread tools read (`bridge/src/mcp.ts`): records with upstream's
                // filters, run counts, timeline pages, and the active listings. A failed read
                // carries upstream's tagged store error as the RPC error's data.
                "threads.records" => {
                    let thread_id = params["threadId"].as_str().unwrap_or_default().to_owned();
                    let fields: Vec<String> =
                        serde_json::from_value(params["fields"].clone()).unwrap_or_default();
                    let filter = params["filter"].as_object().cloned().unwrap_or_default();
                    let db = own.db.clone();
                    let read = tokio::task::spawn_blocking(move || {
                        reads::thread_records(&db, &thread_id, &fields, &filter)
                    })
                    .await
                    .map_err(joined)?;
                    store_answer(read)
                }
                "threads.runCount" => {
                    let thread_id = params["threadId"].as_str().unwrap_or_default().to_owned();
                    let db = own.db.clone();
                    let read =
                        tokio::task::spawn_blocking(move || reads::run_count(&db, &thread_id))
                            .await
                            .map_err(joined)?;
                    store_answer(read)
                }
                "threads.timelinePage" => {
                    let thread_id = params["threadId"].as_str().unwrap_or_default().to_owned();
                    let options = params["options"].as_object().cloned().unwrap_or_default();
                    let db = own.db.clone();
                    let read = tokio::task::spawn_blocking(move || {
                        reads::timeline_page(&db, &thread_id, &options)
                    })
                    .await
                    .map_err(joined)?;
                    store_answer(read)
                }
                "threads.listActive" => {
                    let project_id = params["projectId"].as_str().map(str::to_owned);
                    let db = own.db.clone();
                    tokio::task::spawn_blocking(move || {
                        reads::active_threads(&db, project_id.as_deref())
                    })
                    .await
                    .map_err(joined)?
                    .map_err(failed)
                }
                "threads.activeShellIndex" => {
                    let db = own.db.clone();
                    tokio::task::spawn_blocking(move || reads::active_shell_index(&db))
                        .await
                        .map_err(joined)?
                        .map_err(failed)
                }
                "threads.activeShells" => {
                    let thread_ids: Vec<String> =
                        serde_json::from_value(params["threadIds"].clone()).unwrap_or_default();
                    let shell = own.shell.clone();
                    tokio::task::spawn_blocking(move || shell.active_shells(&thread_ids))
                        .await
                        .map_err(joined)?
                        .map_err(failed)
                }
                "projects.byWorkspaceRoot" => {
                    let root = params["workspaceRoot"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let db = own.db.clone();
                    let project = tokio::task::spawn_blocking(move || project_at(&db, &root))
                        .await
                        .map_err(joined)?
                        .map_err(|error| failed(error.to_string()))?;
                    Ok(project.map_or(Value::Null, |id| json!({ "projectId": id })))
                }
                // The thread tools' launches, sends, waits and settles (`threads::agents`). An
                // answer that is an error carries upstream's tagged error as the RPC error's
                // data.
                "threads.launch"
                | "threads.checkWorktreeBase"
                | "threads.send"
                | "threads.wait"
                | "threads.settle" => {
                    let answer = match method.as_str() {
                        "threads.launch" => own.threads.launch_agent(&params["input"]).await,
                        "threads.checkWorktreeBase" => {
                            own.threads.check_launch_base(&params["input"]).await
                        }
                        "threads.send" => own.threads.send(&params).await,
                        "threads.wait" => own.threads.wait(&params).await,
                        _ => own.threads.settle_thread(&params).await,
                    };
                    agent_answer(answer)
                }
                // A guarded continuation's dispatch, which its adapter found still current
                // (`threads::continuations`).
                "continuation.run" => {
                    let offer_id = params["offerId"].as_str().unwrap_or_default();
                    agent_answer(own.threads.run_guarded_continuation(offer_id).await)
                }
                "threads.dispatch" => {
                    let Some(link) = threads::pull_requests::Link::read(&params["command"]) else {
                        // Another command an agent's tool sends, with the agent's modes.
                        return agent_answer(
                            own.threads
                                .dispatch_with(&params["command"], threads::agents::limit(&params))
                                .await,
                        );
                    };
                    let (db, source_control) = (own.db.clone(), own.source_control.clone());
                    let method = if link.kind == "thread.pull-request.link" {
                        "threadPullRequests.link"
                    } else {
                        "threadPullRequests.unlink"
                    };
                    let committed = tokio::task::spawn_blocking(move || {
                        let ask = |request: Value| match source_control
                            .request_blocking(method, request)
                        {
                            Some(Ok(answer)) => Ok(answer),
                            Some(Err(error)) => Err(error.to_string()),
                            None => Err("the provider bridge is not running".to_owned()),
                        };
                        db.write(|transaction| {
                            threads::pull_requests::commit(transaction, &link, &ask)
                        })
                    })
                    .await
                    .map_err(joined)?
                    .map_err(|error| failed(error.to_string()))?
                    .map_err(failed)?;
                    Ok(json!({ "sequence": committed }))
                }
                "threads.worktree" => {
                    let thread_id = params["threadId"].as_str().unwrap_or_default().to_owned();
                    let db = own.db.clone();
                    let path =
                        tokio::task::spawn_blocking(move || thread_worktree(&db, &thread_id))
                            .await
                            .map_err(joined)?
                            .map_err(|error| failed(error.to_string()))?;
                    Ok(json!({ "worktreePath": path }))
                }
                "threads.worktreeProjectRoot" => {
                    let path = params["worktreePath"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let db = own.db.clone();
                    let root =
                        tokio::task::spawn_blocking(move || worktree_project_root(&db, &path))
                            .await
                            .map_err(joined)?
                            .map_err(|error| failed(error.to_string()))?;
                    Ok(json!({ "workspaceRoot": root }))
                }
                "environment.id" => {
                    let state = own.state_dir();
                    let id =
                        tokio::task::spawn_blocking(move || environment::environment_id(&state))
                            .await
                            .map_err(joined)?
                            .map_err(|error| failed(error.to_string()))?;
                    Ok(json!({ "id": id }))
                }
                // What `device.configure` writes (`bridge/src/devices.ts`): the settings after,
                // as the bridge reads them.
                "settings.update" => {
                    let input = json!({ "patch": params["patch"] });
                    let settings = own
                        .settings
                        .update(&input)
                        .await
                        .map_err(|error| failed(error.to_string()))?;
                    Ok(json!({ "settings": own.settings.for_bridge(&settings) }))
                }
                "providerSessions.threads" => Ok(json!(own.turns.threads_with_sessions().await)),
                "providerSessions.ofThread" => {
                    let thread_id = params["threadId"].as_str().unwrap_or_default().to_owned();
                    let turns = own.turns.clone();
                    tokio::task::spawn_blocking(move || turns.thread_sessions(&thread_id))
                        .await
                        .map_err(joined)?
                        .map(Value::from)
                        .map_err(|error| failed(error.to_string()))
                }
                // The provider registry's sign-in stops an Antigravity agent tern runs.
                "antigravity.stopProcess" => {
                    let lease = params["leaseId"].as_str().unwrap_or_default();
                    own.antigravity_leases.stop(lease).await;
                    Ok(Value::Null)
                }
                "providerSessions.release" => {
                    if let Some(id) = params["providerSessionId"].as_str() {
                        own.turns.release_session(id).await;
                    }
                    Ok(Value::Null)
                }
                "workspace.runScript" => run_workspace_script(&own, params).await,
                // A Git action or branch rename the bridge prepared for Claude or Codex.
                "textGeneration.run" => {
                    let operation = params["operation"].as_str().unwrap_or_default();
                    let Some(operation) = text_generation::Operation::from_name(operation) else {
                        return Err(bridge::RpcError::new(
                            bridge::RpcError::INVALID_PARAMS,
                            format!("textGeneration.run: no operation {operation}"),
                        ));
                    };
                    let result = own
                        .threads
                        .text_generation()
                        .run_prepared(operation, &params["input"], &params["prepared"])
                        .await;
                    Ok(text_generation::run_answer(result))
                }
                _ => turns::Questions.request(method, params).await,
            }
        })
    }
}

/// The project of a thread that is not deleted (`getThreadShell`'s `projectId`).
/// A thread request's answer to the bridge: the value, or an RPC error whose data is the error
/// upstream answers, so the bridge raises it as upstream's own.
/// A store read's answer, its error as the RPC error's data.
fn store_answer(read: Result<Value, Value>) -> Result<Value, bridge::RpcError> {
    read.map_err(|error| {
        let message = error["message"]
            .as_str()
            .unwrap_or("read failed")
            .to_owned();
        let mut failure = bridge::RpcError::new(bridge::RpcError::FAILED, message);
        failure.data = Some(error);
        failure
    })
}

fn agent_answer(answer: threads::Answer) -> Result<Value, bridge::RpcError> {
    match answer {
        threads::Answer::Exit(Ok(value)) => Ok(value),
        threads::Answer::Exit(Err(error)) => {
            let message = error["message"].as_str().unwrap_or("refused").to_owned();
            let mut failure = bridge::RpcError::new(bridge::RpcError::FAILED, message);
            failure.data = Some(error);
            Err(failure)
        }
        threads::Answer::Defect(defect) => Err(bridge::RpcError::new(
            bridge::RpcError::INVALID_PARAMS,
            defect,
        )),
    }
}

fn thread_project(db: &db::Database, thread_id: &str) -> rusqlite::Result<Option<String>> {
    use rusqlite::OptionalExtension;
    db.read(|transaction| {
        transaction
            .query_row(
                "SELECT project_id FROM orchestration_v2_projection_threads \
                 WHERE thread_id = ?1 AND deleted_at IS NULL",
                [thread_id],
                |row| row.get(0),
            )
            .optional()
    })
}

/// `ProjectStoreV2.findActiveByWorkspaceRoot`: the first project not deleted at exactly
/// `workspace_root`.
fn project_at(db: &db::Database, workspace_root: &str) -> rusqlite::Result<Option<String>> {
    use rusqlite::OptionalExtension;
    db.read(|transaction| {
        transaction
            .query_row(
                "SELECT project_id FROM projection_projects \
                 WHERE deleted_at IS NULL AND workspace_root = ?1 \
                 ORDER BY created_at ASC, project_id ASC LIMIT 1",
                [workspace_root],
                |row| row.get(0),
            )
            .optional()
    })
}

/// A thread's worktree, as the shell has it (`getThreadShell`), for the terminals the bridge
/// opens; `None` for a thread without one, deleted or missing.
fn thread_worktree(db: &db::Database, thread_id: &str) -> rusqlite::Result<Option<String>> {
    use rusqlite::OptionalExtension;
    db.read(|transaction| {
        transaction
            .query_row(
                "SELECT json_extract(payload_json, '$.worktreePath') \
                 FROM orchestration_v2_projection_threads \
                 WHERE thread_id = ?1 AND deleted_at IS NULL",
                [thread_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map(Option::flatten)
    })
}

async fn run_workspace_script(own: &Own, params: Value) -> Result<Value, bridge::RpcError> {
    let failed = |error: String| bridge::RpcError::new(bridge::RpcError::FAILED, error);
    let thread_id = params["threadId"].as_str().unwrap_or_default().to_owned();
    let project_id = params["projectId"].as_str().map(str::to_owned);
    let project_cwd = params["projectCwd"].as_str().map(str::to_owned);
    let worktree_path = params["worktreePath"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let trigger = if params["trigger"].as_str() == Some("settle") {
        terminals::scripts::ScriptTrigger::Settle
    } else {
        terminals::scripts::ScriptTrigger::Setup
    };
    let observe_completion = params["observeCompletion"].as_bool().unwrap_or(false);
    let db = own.db.clone();
    let thread = thread_id.clone();
    let project = tokio::task::spawn_blocking(move || {
        let project_id = match project_id {
            Some(id) => Some(id),
            None => match &project_cwd {
                Some(cwd) => project_at(&db, cwd)?,
                None => thread_project(&db, &thread)?,
            },
        };
        let Some(id) = project_id else {
            return Ok::<_, rusqlite::Error>(None);
        };
        db.read(|transaction| threads::workspace::read_project(transaction, &id))
    })
    .await
    .map_err(|error| failed(error.to_string()))?
    .map_err(|error| failed(error.to_string()))?
    .ok_or_else(|| failed("Project not found for setup script.".to_owned()))?;
    terminals::scripts::run_script(
        &own.terminals,
        &own.settings,
        terminals::scripts::RunScriptInput {
            observe_completion,
            ..project.script_input(&thread_id, worktree_path, trigger)
        },
    )
    .await
    .map_err(failed)
}

/// The project folder of a thread that recorded `worktree_path` on a branch, archived threads
/// included (`ProjectService.workspaceScanDirectory`).
fn worktree_project_root(
    db: &db::Database,
    worktree_path: &str,
) -> rusqlite::Result<Option<String>> {
    use rusqlite::OptionalExtension;
    db.read(|transaction| {
        transaction
            .query_row(
                "SELECT p.workspace_root FROM orchestration_v2_projection_threads t \
                 JOIN projection_projects p ON p.project_id = t.project_id \
                 WHERE json_extract(t.payload_json, '$.worktreePath') = ?1 \
                   AND json_extract(t.payload_json, '$.branch') IS NOT NULL \
                   AND t.deleted_at IS NULL \
                 ORDER BY t.created_at, t.thread_id LIMIT 1",
                [worktree_path],
                |row| row.get::<_, String>(0),
            )
            .optional()
    })
}

/// The bridge's `credentials.*` and `secrets.*`, on own mode's secret store. Values cross as
/// unpadded base64url; a missing secret reads as `null`.
fn secret_request(
    secrets_dir: &Path,
    method: &str,
    params: &Value,
) -> Result<Value, bridge::RpcError> {
    let failed =
        |error: std::io::Error| bridge::RpcError::new(bridge::RpcError::FAILED, error.to_string());
    let invalid = || {
        bridge::RpcError::new(
            bridge::RpcError::INVALID_PARAMS,
            format!("{method}: bad params"),
        )
    };
    let text = |key: &str| params.get(key).and_then(Value::as_str);
    let name = match method.split_once('.') {
        Some(("credentials", _)) => secrets::credential_name(
            text("namespace").ok_or_else(invalid)?,
            text("bindingId").ok_or_else(invalid)?,
        ),
        _ => text("name").ok_or_else(invalid)?.to_owned(),
    };
    let value = || {
        text("value")
            .and_then(crate::auth::encoding::base64url)
            .ok_or_else(invalid)
    };
    let encoded =
        |bytes: Vec<u8>| json!({ "value": crate::auth::encoding::base64url_encode(&bytes) });
    match method
        .split_once('.')
        .map_or("", |(_, operation)| operation)
    {
        "get" => Ok(match secrets::get(secrets_dir, &name).map_err(failed)? {
            Some(bytes) => encoded(bytes),
            None => json!({ "value": null }),
        }),
        "set" => secrets::set(secrets_dir, &name, &value()?)
            .map(|()| Value::Null)
            .map_err(failed),
        "create" => secrets::create(secrets_dir, &name, &value()?)
            .map(|()| Value::Null)
            .map_err(failed),
        "remove" => secrets::remove(secrets_dir, &name)
            .map(|()| Value::Null)
            .map_err(failed),
        "getOrCreateRandom" => {
            let bytes = params["bytes"].as_u64().ok_or_else(invalid)? as usize;
            secrets::get_or_create(secrets_dir, &name, bytes)
                .map(encoded)
                .map_err(failed)
        }
        _ => Err(bridge::RpcError::method_not_found(method)),
    }
}

/// The provider bridge run from source (`bridge/` in this repository) with `node`, hosting the
/// adapters of the installed upstream checkout `upstream`.
pub fn source_bridge(node: &Path, upstream: &Path) -> bridge::Command {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bridge/src");
    bridge::Command::new(node)
        .arg("--import")
        .arg(source.join("dev.mjs"))
        .arg(source.join("bin.ts"))
        .env("TERN_UPSTREAM_DIR", upstream)
}

/// The entry of the packed bridge, in the folder `scripts/bundle-bridge.sh` writes.
pub const PACKED_BRIDGE_ENTRY: &str = "bin.mjs";

/// The packed provider bridge in `folder` (`tern.app/Contents/Resources/bridge`), run with
/// `node`.
pub fn packed_bridge(node: &Path, folder: &Path) -> bridge::Command {
    bridge::Command::new(node).arg(folder.join(PACKED_BRIDGE_ENTRY))
}

/// The packed bridge that ships beside the executable `exe`, in `tern.app`:
/// `Contents/MacOS/tern-server` and `Contents/Resources/bridge`.
pub fn packed_bridge_beside(exe: &Path) -> Option<PathBuf> {
    let folder = exe.parent()?.parent()?.join("Resources/bridge");
    folder.join(PACKED_BRIDGE_ENTRY).is_file().then_some(folder)
}

/// Upstream's state folder for a base folder given on the command line.
fn state_dir(base_dir: &Path) -> PathBuf {
    base_dir.join("userdata")
}

/// The current time, in epoch milliseconds.
fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

impl Own {
    /// The environment descriptor (`/.well-known/t3/environment`), once own mode listens.
    pub fn environment(&self) -> Option<&environment::Environment> {
        self.environment.get()
    }

    /// Learns what own mode says about itself once it listens on `port`: the environment id,
    /// the machine's name and kind.
    pub async fn describe(self: &Arc<Self>, port: u16) {
        let own = self.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            environment::Environment::load(&own.state_dir(), &own.cwd, port)
        })
        .await;
        match loaded {
            Ok(Ok(environment)) => {
                let _ = self.environment.set(environment);
            }
            Ok(Err(error)) => tracing::warn!(%error, "could not read the environment id"),
            Err(_) => {}
        }
    }
}

/// Accepts connections until the listener fails.
pub async fn serve(listener: TcpListener, own: Arc<Own>) -> std::io::Result<()> {
    if own.environment().is_none() {
        own.describe(listener.local_addr()?.port()).await;
    }
    let mut device_tasks = tokio::task::JoinSet::new();
    if let Some(devices) = own.turns.device_service() {
        device_tasks.spawn(devices.clone().watch_device_settings());
    }
    own.turns.mcp.listening(
        listener.local_addr()?,
        own.environment().map(|environment| environment.id.as_str()),
    );
    let access = Arc::downgrade(&own.access);
    tokio::spawn(async move {
        let mut every = tokio::time::interval(access::REPLAY_MARKER_PRUNE_EVERY);
        loop {
            every.tick().await;
            let Some(access) = access.upgrade() else {
                return;
            };
            let _ = tokio::task::spawn_blocking(move || access.prune_replay_markers()).await;
        }
    });
    loop {
        let (stream, peer) = listener.accept().await?;
        let own = own.clone();
        tokio::spawn(async move {
            let service = service_fn(move |request: Request<Incoming>| {
                let own = own.clone();
                async move {
                    let path = request.uri().path();
                    if let Some(thread_id) = http::history_thread(path) {
                        return Ok::<_, Infallible>(http::history(request, own, thread_id).await);
                    }
                    if assets::http::handles(path) {
                        let assets = own.assets.clone();
                        return Ok::<_, Infallible>(assets::http::answer(request, assets).await);
                    }
                    if access::http::handles(path) {
                        return Ok::<_, Infallible>(
                            http::auth_route(request, own, peer.ip()).await,
                        );
                    }
                    if devices::handles(path) {
                        return Ok::<_, Infallible>(devices::route(request, own).await);
                    }
                    if path == mcp::PATH {
                        return Ok::<_, Infallible>(mcp::route(request, own).await);
                    }
                    if path == http::DESCRIPTOR_ROUTE {
                        return Ok::<_, Infallible>(http::descriptor(&request, &own));
                    }
                    Ok::<_, Infallible>(answer(request, own).await)
                }
            });
            if let Err(error) = http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades()
                .await
                && !error.is_incomplete_message()
            {
                tracing::debug!(%peer, %error, "connection ended with an error");
            }
        });
    }
}

async fn answer(mut request: Request<Incoming>, own: Arc<Own>) -> Response<Body> {
    if request.uri().path() != "/ws" {
        return plain(StatusCode::NOT_FOUND, "Not found");
    }
    let path_and_query = request
        .uri()
        .path_and_query()
        .map_or("/ws", |path| path.as_str())
        .to_owned();
    let upgrade = crate::auth::Upgrade::read(request.headers(), &path_and_query);
    let access = own.access.clone();
    let verdict =
        tokio::task::spawn_blocking(move || access.authenticate_upgrade(&upgrade, now_ms())).await;
    let session = match verdict {
        Ok(Ok(verified)) => verified,
        Ok(Err(access::Error::Refused(refusal))) => {
            return http::respond(access::http::auth_invalid(&refusal));
        }
        Ok(Err(access::Error::Store(error))) => {
            tracing::warn!(%error, "could not check a socket's session");
            return http::respond(access::http::internal("internal_error"));
        }
        Err(_) => return http::respond(access::http::internal("internal_error")),
    };
    let Some(key) = request
        .headers()
        .get(header::SEC_WEBSOCKET_KEY)
        .filter(|_| is_websocket_upgrade(&request))
        .map(|key| derive_accept_key(key.as_bytes()))
    else {
        return plain(StatusCode::UPGRADE_REQUIRED, "Upgrade required");
    };
    let upgrade = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        let Ok(upgraded) = upgrade.await else { return };
        let config = WebSocketConfig::default()
            .max_message_size(None)
            .max_frame_size(None);
        let socket =
            WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config))
                .await;
        socket::serve(socket, own, session).await;
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_ACCEPT, key)
        .body(Empty::new().map_err(|never| match never {}).boxed())
        .expect("an upgrade response builds")
}

fn is_websocket_upgrade(request: &Request<Incoming>) -> bool {
    let has = |name: header::HeaderName, token: &str| {
        request.headers().get_all(name).iter().any(|value| {
            value.to_str().is_ok_and(|value| {
                value
                    .split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case(token))
            })
        })
    };
    has(header::CONNECTION, "upgrade") && has(header::UPGRADE, "websocket")
}

fn plain(status: StatusCode, text: &'static str) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::from_static(text.as_bytes()))
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

/// The value a request answers with, or the error it fails with.
type Outcome = Result<Value, Value>;
