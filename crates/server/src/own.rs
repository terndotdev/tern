//! Own mode: `tern-server --own <base dir>` serves a base folder itself, with
//! the provider adapters in Rust and Node only for the Claude agent SDK
//! (`docs/server-orchestration.md`, "Phase 2: own mode"). A folder with no
//! database starts with an empty one.
//!
//! It takes the folder's owner lock as upstream does (`lock`), so two
//! servers never serve one folder at once, and opens the database read-write
//! on upstream's schema (`db`).
//!
//! What it serves so far: `server.probe`, the settings file with
//! `server.updateSettings` and `subscribeServerConfig`, `projects.mutate` (`projects`), the thread commands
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
//! itself at `/.well-known/tern/environment` (`environment`) and says where it listens in the
//! runtime file (`runtime`).

pub use tern_server_assets as assets;
pub use tern_server_auth::access;
pub use tern_server_command_output as command_output;
mod config;
pub use tern_server_store::db;
pub mod devices;
pub mod editors;
pub mod environment;
pub use tern_server_projects::folders;
mod http;
pub use tern_server_projection::legacy;
use tern_server_provider::instance_environment::HostEnvironment;
pub mod lock;
use tern_server_store::maintenance;
pub mod mcp;
pub use tern_server_projects as projects;
pub mod providers;
pub use tern_server_projection::reads;
pub mod login_shell;
mod resources;
pub mod runtime;
mod rust_adapters;
pub use tern_server_scheduled as scheduled_tasks;
#[cfg(test)]
mod scheduled_tasks_tests;
use tern_protocol::backup::BackupLastImport;
use tern_server_auth::remote::Reach;
use tern_server_auth::scopes;
use tern_server_backup::{Backup, pending};
pub use tern_server_projection::shell_reads as shell;
use tern_server_scheduled::workflows::engine::{Engine, Templates};
use tern_server_store::secrets;
pub use tern_server_store::settings;
use tern_server_store::settings::{workflow_agent_limit, workflow_autonomy};
pub use tern_server_store::settings_secrets;
use tern_server_store::work::awaited;
mod socket;
pub use tern_server_terminals as terminals;
pub use tern_server_text_generation as text_generation;
pub use tern_server_threads::threads;
pub use tern_server_threads::turns;
mod usage;
pub use tern_server_vcs as vcs;
pub use tern_server_vcs::source_control;

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::future::BoxFuture;
use http_body_util::{BodyExt, Empty, Full};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::bridge;
use crate::orchestration::enrich::{self, Enrichment};
use crate::orchestration::identity;
pub use settings::Settings;
use tern_server_projection::coordination::issues::IssueStates;
pub use threads::thread::iso;

mod compression;
pub mod remote;
mod web_client;
pub use tern_server_wire::Body;

/// What own mode serves from one base folder.
pub struct Own {
    mcp_exposure: tern_server_agent_tools::Exposure,
    base_dir: PathBuf,
    /// Where the server started, as upstream's `cwd`.
    cwd: PathBuf,
    /// The home new worktrees go under and `~` in the settings names ([`worktrees_home`]).
    home: Option<PathBuf>,
    pub access: Arc<access::Access>,
    /// The listener for clients on other computers, on or off.
    pub remote: remote::Remote,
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
    /// Where the issues linked to the threads agents started stand, while a client follows them.
    issue_states: IssueStates,
    pub providers: Arc<providers::Providers>,
    resources: Arc<resources::Subscriptions>,
    pub terminals: Arc<terminals::manager::TerminalManager>,
    pub ports: Arc<terminals::ports::PortDiscovery>,
    pub devices: Arc<tern_server_devices::DeviceService>,
    /// The Mac app tab's window, which the tern app on this Mac shares with agents.
    pub mac_app: Arc<tern_server_devices::mac_app::MacAppBridge>,
    /// The browser tabs of the tern apps connected here, which agents drive.
    pub previews: Arc<tern_server_agent_tools::preview::bridge::PreviewBridge>,
    device_hub: tern_server_devices::hub::HubProxy,
    pub scheduled_tasks: Arc<scheduled_tasks::ScheduledTasks>,
    /// The workflow runs, carried out while `workflowsEnabled` is on.
    pub workflows: Arc<scheduled_tasks::workflows::engine::Engine>,
    /// The worktrees workflow runs made, which stay until a person removes them.
    pub workflow_worktrees: Arc<scheduled_tasks::workflows::workspace::Workspaces>,
    /// Token usage read from the providers' transcripts (`server.getUsageSummary`).
    pub usage: Arc<tern_server_usage::Usage>,
    /// Exports to a backup file and imports from one, for tern's app.
    pub backup: Arc<Backup>,
    /// The stateless reads: host resources, browsing, file reads and search.
    pub file_reads: Arc<crate::reads::Reads>,
    /// The web client's files, read when a listener first needs them.
    web: tokio::sync::OnceCell<web_client::WebClient>,
    /// The `tern-server` program agents run for its subcommands, when it is not this process's.
    server_program: OnceLock<PathBuf>,
    _lock: lock::OwnerLock,
}

/// Reads where issues stand from GitHub, as each project reads its own.
fn issue_states(
    db: Arc<db::Database>,
    source_control: Arc<source_control::SourceControl>,
) -> IssueStates {
    IssueStates::new(Box::new(move |project, urls| {
        let (db, source_control) = (db.clone(), source_control.clone());
        Box::pin(async move {
            let read = source_control.issue_states(&db, project.as_str(), urls);
            let states = read.await.into_iter();
            states
                .filter_map(|(url, state)| Some((url, serde_json::from_value(state).ok()?)))
                .collect()
        })
    }))
}

/// How long [`Own::take_in_import`] waits for another server to let go of the folder. The app
/// gives its server two seconds to end.
const HANDOVER: Duration = Duration::from_secs(10);

/// Why own mode cannot serve a folder.
#[derive(Debug)]
pub enum OpenError {
    Lock(lock::LockError),
    Database(db::OpenError),
    Terminals(String),
    Enrichment(std::io::Error),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lock(error) => error.fmt(f),
            Self::Database(error) => error.fmt(f),
            Self::Terminals(error) => f.write_str(error),
            Self::Enrichment(error) => write!(
                f,
                "Could not start repository workers. Restart tern-server and retry. {error}"
            ),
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

    /// Opens the server started by the desktop app, with its local provider defaults.
    pub fn open_for_app(
        base_dir: impl Into<PathBuf>,
        cwd: impl Into<PathBuf>,
    ) -> Result<Arc<Self>, OpenError> {
        Self::open_with_local_devices(
            base_dir,
            cwd,
            identity::Tools::system(),
            true,
            Templates::builtin(),
        )
    }

    /// [`open`](Self::open), with the Git and ssh that look up repository identities, so tests
    /// can give them a scratch home.
    pub fn open_with(
        base_dir: impl Into<PathBuf>,
        cwd: impl Into<PathBuf>,
        tools: identity::Tools,
    ) -> Result<Arc<Self>, OpenError> {
        Self::open_with_workflows(base_dir, cwd, tools, Templates::builtin())
    }

    /// [`open_with`](Self::open_with), with the workflows a run can be started from, so tests can
    /// give it theirs.
    pub fn open_with_workflows(
        base_dir: impl Into<PathBuf>,
        cwd: impl Into<PathBuf>,
        tools: identity::Tools,
        templates: Templates,
    ) -> Result<Arc<Self>, OpenError> {
        Self::open_with_local_devices(base_dir, cwd, tools, false, templates)
    }

    fn open_with_local_devices(
        base_dir: impl Into<PathBuf>,
        cwd: impl Into<PathBuf>,
        tools: identity::Tools,
        local_provider_defaults: bool,
        templates: Templates,
    ) -> Result<Arc<Self>, OpenError> {
        Self::open_with_device_service(
            base_dir,
            cwd,
            tools,
            local_provider_defaults,
            templates,
            |settings, base, cwd| {
                // Devices find node, adb and the Android SDK where the user's shell does.
                tern_server_devices::DeviceService::local_with_environment(
                    settings,
                    base,
                    cwd,
                    login_shell::hydrated(),
                )
            },
        )
    }

    /// Puts an import that is staged in `base_dir` in place and gives how that went, without
    /// serving. tern's app has this done before it reads its own files, which the import replaces
    /// too. The server of the app that staged it may still be ending, so it waits a little.
    pub fn take_in_import(base_dir: &Path) -> Result<BackupLastImport, OpenError> {
        let state = state_dir(base_dir);
        let deadline = Instant::now() + HANDOVER;
        let _lock = loop {
            match lock::acquire(&state) {
                Err(lock::LockError::Owned(_)) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                lock => break lock.map_err(OpenError::Lock)?,
            }
        };
        drop(pending::open(base_dir, &state).map_err(OpenError::Database)?);
        Ok(pending::last(base_dir))
    }

    /// Build own mode with a supplied device service, including its settings store.
    pub fn open_with_device_service(
        base_dir: impl Into<PathBuf>,
        cwd: impl Into<PathBuf>,
        tools: identity::Tools,
        local_provider_defaults: bool,
        templates: Templates,
        make_devices: impl FnOnce(Arc<Settings>, &Path, &Path) -> tern_server_devices::DeviceService,
    ) -> Result<Arc<Self>, OpenError> {
        let base_dir = base_dir.into();
        let cwd = cwd.into();
        let home = worktrees_home(&tools);
        let state = state_dir(&base_dir);
        let lock = lock::acquire(&state).map_err(OpenError::Lock)?;
        // An import the app staged replaces what is here before anything reads it.
        let db = pending::open(&base_dir, &state);
        let db = Arc::new(db.map_err(OpenError::Database)?);
        turns::write::forget_prompt_hints(&db);
        let settings = Settings::open_with_local_provider_defaults(
            state.join("settings.json"),
            local_provider_defaults,
        );
        let access = access::Access::new(db.clone(), &state);
        let legacy = legacy::Legacy::new(db.clone());
        let reads = reads::Reads::new(db.clone(), legacy.clone());
        let turns = turns::Turns::new(db.clone(), settings.clone(), reads.viewers.clone());
        turns.mcp.login_variables(login_shell::variables);
        let devices = Arc::new(make_devices(settings.clone(), &base_dir, &cwd));
        turns.attach_device_service(devices.clone());
        let ports = terminals::ports::PortDiscovery::new();
        // Terminals and scripts start with what `tools` sets, as Git and ssh do.
        let terminal_environment = tools.env.iter().map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value
                    .as_ref()
                    .map(|value| value.to_string_lossy().into_owned()),
            )
        });
        let terminals = terminals::manager::TerminalManager::with_environment(
            state.join("logs/terminals"),
            Some(settings.clone()),
            ports.clone(),
            terminal_environment,
        )
        .map_err(|error| OpenError::Terminals(error.to_string()))?;
        turns.attach_terminals(terminals.clone());
        let assets = assets::Assets::new(&base_dir, &state);
        let worktrees = tern_server_vcs::worktrees::Worktrees::new(
            crate::reads::ServerPaths::own(&base_dir, &state, home.as_deref()).worktrees_dir(),
            home.as_deref()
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
        // A title's links are read with the GitHub client.
        threads
            .text_generation()
            .read_links_with(source_control.clone());
        let refine: identity::Refine = {
            let source_control = source_control.clone();
            Arc::new(move |identity: &Value| source_control.refine_identity(identity))
        };
        let enrichment =
            Enrichment::new(enrich::Settled(tools, Some(refine))).map_err(OpenError::Enrichment)?;
        let projects = projects::Projects::new(
            db.clone(),
            settings.clone(),
            threads.clone(),
            enrichment.clone(),
        );
        // A No project copied from another base dir moves into this one's scratch before
        // anything runs in it.
        projects.repair_scratch(&base_dir);
        // Threads copied from T3 Code that work in its worktrees get copies in this server's
        // worktrees folder; T3 Code's are only read.
        if let Some(home) = std::env::home_dir() {
            let current = settings.current();
            let setting = current["worktreesDirectory"].as_str().unwrap_or_default();
            threads.copy_legacy_worktrees(&home.join(".t3").join("worktrees"), setting);
        }
        let shell = shell::Shell::new(db.clone(), legacy.clone(), enrichment);
        let vcs = vcs::Vcs::new(db.clone(), settings.clone(), source_control.clone());
        let issue_states = issue_states(db.clone(), source_control.clone());
        let scheduled_tasks = scheduled_tasks::ScheduledTasks::new(db.clone(), threads.clone());
        let (workflows, workflow_worktrees) = {
            use scheduled_tasks::workflows::{
                agent, builtin, engine, store::WorkflowStore, workspace,
            };
            let store = WorkflowStore::new(db.clone());
            let worktrees = workspace::Workspaces::new(threads.clone(), store.clone());
            let workflow_definitions = state.join("workflows");
            let state = state.clone();
            let steps = agent::AgentSteps::new(
                threads.clone(),
                store.clone(),
                worktrees.clone(),
                Arc::new(move || {
                    environment::environment_id(&state).map_err(|error| error.to_string())
                }),
                Arc::new(builtin::BuiltinSteps::new(worktrees.clone(), vcs.clone())),
            );
            // What people and agents define stays beside the settings.
            let templates = templates.with_definitions(workflow_definitions);
            let engine = engine::Engine::new(store, templates, Arc::new(steps));
            let items = source_control::Items::new(source_control.clone(), db.clone());
            engine.follow_github(Arc::new(items));
            (engine, worktrees)
        };
        let file_reads = crate::reads::Reads::new(crate::reads::ServerPaths::own(
            &base_dir,
            &state,
            home.as_deref(),
        ));
        let hostname = sysinfo::System::host_name().unwrap_or_default();
        let usage = Arc::new(tern_server_usage::Usage::new(tern_server_usage::host_id(
            &base_dir, &hostname,
        )));
        let backup = {
            let state = state.clone();
            let environment_id = move || environment::environment_id(&state);
            Backup::new(base_dir.clone(), home.clone(), Box::new(environment_id))
        };
        Ok(Arc::new(Self {
            backup: Arc::new(backup),
            mcp_exposure: tern_server_agent_tools::Exposure::default(),
            base_dir,
            cwd,
            home,
            access,
            remote: remote::Remote::default(),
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
            issue_states,
            source_control,
            providers: providers::Providers::new(),
            resources: Arc::default(),
            terminals,
            ports,
            devices,
            mac_app: Default::default(),
            previews: Default::default(),
            device_hub: Default::default(),
            scheduled_tasks,
            workflows,
            workflow_worktrees,
            usage,
            file_reads,
            web: tokio::sync::OnceCell::new(),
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
    /// `PullRequestWatchReactor`), which read linked pull requests from GitHub.
    pub fn follow_pull_requests(&self) {
        self.threads
            .follow_pull_requests(self.source_control.clone());
    }

    /// Follows delegated tasks (`recoverDelegatedTasks`, then the reactions to their runs): a
    /// task takes its result when its child's work ends, and its parent is woken.
    pub fn follow_delegations(&self) {
        self.threads.follow_delegations();
    }

    /// Starts the scheduled task runner (`ScheduledTaskService`): runs a restart left are
    /// recorded as interrupted, then due tasks start every five seconds. The workflow runner
    /// starts beside it.
    pub fn run_scheduled_tasks(&self) {
        self.scheduled_tasks.start();
        self.run_workflows();
    }

    /// Starts the workflow runner, on while `workflowsEnabled` is: it goes on with the runs a
    /// restart left unfinished, and turned off it lets each run finish its step and pause. What it
    /// does without a person is as `workflowAutonomy` says, and `workflowAgentLimit` says how many
    /// agents it has at work at once. The threads whose agents started runs are told how those go.
    fn run_workflows(&self) {
        fn follow(workflows: &Arc<Engine>, settings: &Value) {
            // First, since turning workflows on starts what is due.
            workflows.set_autonomy(workflow_autonomy::of(settings));
            workflows.set_agent_limit(workflow_agent_limit::of(settings));
            workflows.set_enabled(settings["workflowsEnabled"].as_bool().unwrap_or(false));
        }
        // Subscribed before the first read, so no change falls between the two.
        let mut changes = self.settings.subscribe();
        follow(&self.workflows, &self.settings.current());
        self.workflows.run();
        self.workflows.tell_coordinators(self.threads.clone());
        let settings = Arc::downgrade(&self.settings);
        let workflows = Arc::downgrade(&self.workflows);
        spawn_boxed(Box::pin(async move {
            loop {
                let current = match changes.recv().await {
                    Ok(current) => current,
                    // Only the latest settings matter.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let Some(settings) = settings.upgrade() else {
                            return;
                        };
                        settings.current()
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                };
                let Some(workflows) = workflows.upgrade() else {
                    return;
                };
                follow(&workflows, &current);
            }
        }));
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// The server's own folders: its worktrees and the files it keeps to
    /// itself.
    pub fn server_paths(&self) -> crate::reads::ServerPaths {
        crate::reads::ServerPaths::own(&self.base_dir, &self.state_dir(), self.home.as_deref())
    }

    /// The home `~` in the settings names, empty when there is none.
    pub fn home(&self) -> String {
        self.home
            .as_deref()
            .map(|home| home.display().to_string())
            .unwrap_or_default()
    }

    fn state_dir(&self) -> PathBuf {
        state_dir(&self.base_dir)
    }

    /// The web client this server ships, if any.
    async fn web_client(&self) -> &web_client::WebClient {
        self.web
            .get_or_init(|| async {
                tokio::task::spawn_blocking(web_client::WebClient::discover)
                    .await
                    .unwrap_or_else(|error| {
                        tracing::warn!(%error, "could not load the web client build");
                        web_client::WebClient::default()
                    })
            })
            .await
    }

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

    /// Starts the provider registry and the adapters without Node: provider CLIs start in the
    /// server's environment with what the login shell sets, and Claude, whose SDK runs in Node,
    /// shows that Node is missing. [`Own::attach_bridge`] starts them with Node.
    pub fn start_providers(self: &Arc<Self>) {
        self.run_providers(
            Arc::new(login_shell::process_environment),
            providers::claude_sdk_without_node(),
        );
    }

    /// Starts the provider registry and the adapters with `command`, the Node program whose
    /// `claude-adapter` subcommand runs the Claude agent SDK. Agents start in the login shell's
    /// environment with what `command` sets over it.
    pub fn attach_bridge(self: &Arc<Self>, command: bridge::Command) {
        // The registry's Claude checks and the adapter's sessions share one SDK process. It
        // loads the SDK the server installed, named here whether or not it is there yet, so an
        // install while it runs is found by its next call.
        let adapter = command
            .clone()
            .env(
                tern_server_claude::sdk::FOLDER_VARIABLE,
                tern_server_claude::sdk::package_folder(&self.base_dir),
            )
            .arg("claude-adapter");
        let claude: Arc<dyn tern_server_claude::pipe::ClaudeSdk> =
            Arc::new(tern_server_claude::pipe::node::NodePipe::spawn(adapter));
        self.run_providers(rust_adapters::agent_environment(command), claude);
    }

    /// Starts the provider registry, then runs turns on the adapters that take each driver's
    /// instances (`rust_adapters`).
    fn run_providers(
        self: &Arc<Self>,
        environment: HostEnvironment,
        claude: Arc<dyn tern_server_claude::pipe::ClaudeSdk>,
    ) {
        self.providers.start(self, environment.clone(), claude);
        let Some(started) = self.providers.started() else {
            return;
        };
        let providers = Arc::downgrade(&self.providers);
        self.projects.attach_claude_homes(move || {
            let providers = providers.upgrade();
            providers.map_or_else(Vec::new, |providers| providers.claude_homes())
        });
        let (sink, events) = tokio::sync::mpsc::channel(256);
        let adapters = rust_adapters::registry(self, &environment, started, sink);
        self.turns.attach(Arc::new(adapters), events);
    }
}

/// The project of a thread that is not deleted (`getThreadShell`'s `projectId`).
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

/// A thread's worktree, as the shell has it (`getThreadShell`), for the terminals it opens;
/// `None` for a thread without one, deleted or missing.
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

/// The Claude adapter's folder in this repository (`bridge/`).
fn source_bridge_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bridge")
}

/// The Claude adapter run from source (`bridge/src/bin.ts` in this repository) with `node`, which
/// runs its TypeScript as is (Node 22.18 or later), on the packages installed in `bridge/`
/// ([`source_bridge_missing`]).
pub fn source_bridge(node: &Path) -> bridge::Command {
    bridge::Command::new(node).arg(source_bridge_dir().join("src/bin.ts"))
}

/// Whether the Claude adapter can run from source: `None` if this build's checkout has it with its
/// packages installed, else what is missing and what to do.
pub fn source_bridge_missing() -> Option<String> {
    let dir = source_bridge_dir();
    if !dir.join("src/bin.ts").is_file() {
        return Some(format!(
            "the Claude adapter's source is not in {}",
            dir.display()
        ));
    }
    let sdk = dir.join("node_modules/@anthropic-ai/claude-agent-sdk/package.json");
    (!sdk.is_file()).then(|| {
        format!(
            "the Claude adapter's packages are not installed; run `npm ci --omit=optional` in {}",
            dir.display()
        )
    })
}

/// The entry of the packed Node program, in the folder `scripts/bundle-bridge.sh` writes.
pub const PACKED_BRIDGE_ENTRY: &str = "bin.mjs";

/// The packed Node program in `folder` (`tern.app/Contents/Resources/bridge`), run with `node`.
pub fn packed_bridge(node: &Path, folder: &Path) -> bridge::Command {
    bridge::Command::new(node).arg(folder.join(PACKED_BRIDGE_ENTRY))
}

/// The packed Node program next to the binaries on Linux and Windows, or in
/// `tern.app/Contents/Resources/bridge`.
pub fn packed_bridge_beside(exe: &Path) -> Option<PathBuf> {
    let bin = exe.parent()?;
    let folder = if cfg!(target_os = "macos") {
        bin.parent()?.join("Resources/bridge")
    } else {
        bin.join("bridge")
    };
    folder.join(PACKED_BRIDGE_ENTRY).is_file().then_some(folder)
}

/// Upstream's state folder for a base folder given on the command line.
fn state_dir(base_dir: &Path) -> PathBuf {
    base_dir.join("userdata")
}

/// The home new worktrees go under (`~/.tern/worktrees`): `HOME` as `tools` sets it for the
/// Git and shells the server runs, so a scratch home keeps a test's worktrees in it, else this
/// process's. `tools` removing `HOME` leaves none, and worktrees then stay in the base folder.
fn worktrees_home(tools: &identity::Tools) -> Option<PathBuf> {
    match tools.env.iter().rev().find(|(key, _)| key == "HOME") {
        Some((_, home)) => home.as_ref().map(PathBuf::from),
        None => std::env::home_dir(),
    }
}

/// The current time, in epoch milliseconds.
fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

impl Own {
    /// The environment descriptor (`/.well-known/tern/environment`), once own mode listens.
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

/// Shares one Tokio task harness across own mode's unit-output I/O tasks.
#[track_caller]
fn spawn_boxed(task: BoxFuture<'static, ()>) -> JoinHandle<()> {
    tokio::spawn(task)
}

/// Accepts connections until the listener fails.
pub async fn serve(listener: TcpListener, own: Arc<Own>) -> std::io::Result<()> {
    if own.environment().is_none() {
        own.describe(listener.local_addr()?.port()).await;
    }
    let mut device_tasks = tokio::task::JoinSet::new();
    device_tasks.spawn(own.devices.clone().watch_device_settings());
    own.turns.mcp.listening(
        listener.local_addr()?,
        own.environment().map(|environment| environment.id.as_str()),
    );
    let access = Arc::downgrade(&own.access);
    spawn_boxed(Box::pin(async move {
        let mut every = tokio::time::interval(access::REPLAY_MARKER_PRUNE_EVERY);
        loop {
            every.tick().await;
            let Some(access) = access.upgrade() else {
                return;
            };
            let _ = tokio::task::spawn_blocking(move || access.prune_replay_markers()).await;
        }
    }));
    own.web_client().await;
    loop {
        let (stream, peer) = listener.accept().await?;
        let own = own.clone();
        spawn_boxed(Box::pin(async move {
            let service = service_fn(move |request: Request<Incoming>| {
                let own = own.clone();
                async move {
                    let path = request.uri().path();
                    if let Some(thread_id) = http::history_thread(path) {
                        return Ok::<_, Infallible>(
                            http::history(request, own, thread_id, Reach::Local).await,
                        );
                    }
                    if assets::http::handles(path) {
                        return Ok::<_, Infallible>(http::asset(request, &own).await);
                    }
                    if access::http::handles(path) || access::admin::handles(path) {
                        return Ok::<_, Infallible>(
                            http::auth_route(request, own, peer.ip(), Reach::Local).await,
                        );
                    }
                    if devices::handles(path) {
                        return Ok::<_, Infallible>(
                            devices::route(request, own, Reach::Local).await,
                        );
                    }
                    if remote::controls(path) {
                        return Ok::<_, Infallible>(remote::control(request, own).await);
                    }
                    if path == mcp::PATH {
                        return Ok::<_, Infallible>(mcp::route(request, own).await);
                    }
                    if http::DESCRIPTOR_ROUTES.contains(&path) {
                        return Ok::<_, Infallible>(http::descriptor(&request, &own, Reach::Local));
                    }
                    if path == "/ws" {
                        return Ok::<_, Infallible>(
                            upgrade_websocket(request, own, Reach::Local).await,
                        );
                    }
                    let web = own.web_client().await;
                    Ok::<_, Infallible>(web.respond(&request).unwrap_or_else(not_found))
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
        }));
    }
}

async fn upgrade_websocket(
    mut request: Request<Incoming>,
    own: Arc<Own>,
    reach: Reach,
) -> Response<Body> {
    let path_and_query = request
        .uri()
        .path_and_query()
        .map_or("/ws", |path| path.as_str())
        .to_owned();
    let upgrade = crate::auth::Upgrade::read(request.headers(), &path_and_query);
    let compress = request.uri().query().is_some_and(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .any(|(key, value)| (&*key, &*value) == compression::SOCKET_QUERY)
    });
    let access = own.access.clone();
    let verdict = tokio::task::spawn_blocking(move || {
        awaited(|| access.authenticate_upgrade(&upgrade, now_ms()))
    })
    .await;
    let admitted = verdict.map(|verdict| {
        verdict.and_then(|verified| reach.admit(verified).map_err(access::Error::Refused))
    });
    let session = match admitted {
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
    spawn_boxed(Box::pin(async move {
        let Ok(upgraded) = upgrade.await else { return };
        let config = WebSocketConfig::default()
            .max_message_size(None)
            .max_frame_size(None);
        let socket =
            WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config))
                .await;
        socket::serve(socket, own, session, reach, compress).await;
    }));
    #[expect(
        clippy::expect_used,
        reason = "the status and header names are constants, the two fixed values are valid, and derive_accept_key returns base64 ASCII"
    )]
    let response = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_ACCEPT, key)
        .body(Empty::new().map_err(|never| match never {}).boxed())
        .expect("an upgrade response builds");
    response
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

/// A path neither a route nor the web client answers.
fn not_found() -> Response<Body> {
    let mut response = plain(StatusCode::NOT_FOUND, "Not found");
    // A later navigation to the same URL may accept HTML.
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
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
