//! Reading the models (`refreshModels` and `publishCatalog`): a throwaway agy session in a
//! temporary folder proves the sign-in and lists the models, and selecting each model once tells
//! its thinking levels. It runs under the sign-in gate, and the existing mode's first load once per
//! sign-in (`makeInitialCatalogLatch`).

use std::sync::Arc;

use futures_util::FutureExt;
use futures_util::future::{Abortable, BoxFuture, Shared};
use std::time::Duration;

use serde_json::Value;
use tern_server_acp_antigravity::auth::{
    AuthorizationUrlSink, is_antigravity_sign_in_required_error,
};
use tern_server_acp_antigravity::local::local_agy_environment;
use tern_server_acp_antigravity::native::session_files::remove_session_files;
use tern_server_acp_antigravity::setup::{NoClient, SetupLaunch, setup_runtime_options};
use tern_server_acp_antigravity::{antigravity_model_options, antigravity_thinking_config};
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::{AcpRuntime, ClientHandler, RuntimeEvent, StartResult};
use tokio::sync::mpsc::UnboundedReceiver;

use super::sessions::{Failure, GATE_REFUSED, Gate, Prepared};
use super::{Core, Refusal, lock};

const REFRESH_TIMEOUT: Duration = Duration::from_secs(90);
const TIMED_OUT: &str = "Antigravity model refresh timed out. Try again or check Google sign-in.";
const REFRESH_FAILED: &str =
    "Could not refresh Antigravity models. The previous model list is unchanged.";
const SIGN_IN_FIRST: &str = "Sign in to Antigravity in provider settings before refreshing models.";
const PYTHON_SOCKS_REQUIRED: &str = "python-socks is required to use a SOCKS proxy";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    InFlight,
    Loaded,
}

/// The existing mode's first load: once per sign-in, again after a failure or a sign-out.
#[derive(Debug, Default)]
pub(crate) struct Latch {
    phase: Phase,
    epoch: u64,
    attempt: u64,
}

impl Latch {
    pub(crate) fn reset(&mut self) {
        self.phase = Phase::Idle;
        self.epoch += 1;
    }
}

/// A runtime the registry starts for itself, and what goes with it when it closes. One dropped
/// without [`Disposable::close`] (work that timed out or was stopped) is closed in the
/// background, so its agent never outlives it.
pub(crate) struct Disposable {
    pub runtime: AcpRuntime,
    pub events: Option<UnboundedReceiver<RuntimeEvent>>,
    pub(super) google_account: Option<super::identity::Account>,
    refused: Arc<std::sync::Mutex<Option<String>>>,
    /// Taken by whichever closes it first: [`Disposable::close`] or the drop.
    leftovers: Option<Leftovers>,
}

/// What closing a [`Disposable`] stops and removes.
struct Leftovers {
    cwd: tempfile::TempDir,
    /// The profile whose conversation of this folder is removed after.
    profile: Option<std::path::PathBuf>,
    session_id: Option<String>,
    /// The installation lease, released only once the agent is stopped.
    prepared: Option<Prepared>,
}

impl Leftovers {
    /// Stops the agent, then removes its conversation and folder.
    async fn close(self, runtime: AcpRuntime) {
        runtime.close().await;
        let Leftovers {
            cwd,
            profile,
            session_id,
            prepared,
        } = self;
        let _ = tokio::task::spawn_blocking(move || {
            if let Some(profile) = profile {
                remove_session_files(&profile, session_id.as_deref(), cwd.path());
            }
            drop(cwd);
        })
        .await;
        drop(prepared);
    }
}

impl Disposable {
    /// `start`, as the throwaway's own: a refused version is told apart from other failures.
    pub(crate) async fn start(&mut self) -> Result<StartResult, Failure> {
        match self.runtime.start().await {
            Ok(started) => {
                if let Some(leftovers) = &mut self.leftovers {
                    leftovers.session_id = Some(started.session_id.clone());
                }
                Ok(started)
            }
            Err(error) => Err(match lock(&self.refused).take() {
                Some(detail) => Failure::Refused(detail),
                None => Failure::Acp(error),
            }),
        }
    }

    /// The folder the agent runs in, until the runtime closes.
    pub(crate) fn cwd(&self) -> Option<&std::path::Path> {
        self.leftovers
            .as_ref()
            .map(|leftovers| leftovers.cwd.path())
    }

    /// Stops the agent, leaving its conversation and folder for [`Disposable::close`].
    pub(crate) async fn stop_agent(&self) {
        self.runtime.close().await;
    }

    /// Stops the agent, then removes its conversation and folder.
    pub(crate) async fn close(mut self) {
        if let Some(leftovers) = self.leftovers.take() {
            leftovers.close(self.runtime.clone()).await;
        }
    }
}

impl Drop for Disposable {
    fn drop(&mut self) {
        let Some(leftovers) = self.leftovers.take() else {
            return;
        };
        // Without a runtime (the server stopping), the agent's process is killed as it drops.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(leftovers.close(self.runtime.clone()));
        }
    }
}

/// What a throwaway runtime is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// A model refresh, a sign-in, a sign-out or a version check.
    Setup,
    Logout,
    /// A text generation (`AntigravityTextGeneration.ts`), whose conversation is removed after in
    /// either mode.
    Text,
}

/// `makeDisposableRuntime`: agy in a new temporary folder, managed or the user's own. A sign-in
/// gives a `sink` for the link agy prints.
pub(crate) async fn disposable(
    core: &Arc<Core>,
    sink: Option<AuthorizationUrlSink>,
) -> Result<Disposable, Failure> {
    disposable_with(core, sink, Purpose::Setup, Arc::new(NoClient)).await
}

/// [`disposable`] for `purpose`, with `handler` answering what the agent asks.
pub(crate) async fn disposable_with(
    core: &Arc<Core>,
    sink: Option<AuthorizationUrlSink>,
    purpose: Purpose,
    handler: Arc<dyn ClientHandler>,
) -> Result<Disposable, Failure> {
    let managed = core.managed();
    let (prefix, detail) = match purpose {
        Purpose::Text => (
            "tern-antigravity-text-",
            "Antigravity text generation failed.",
        ),
        Purpose::Setup | Purpose::Logout if managed => (
            "tern-antigravity-setup-",
            "Could not create an Antigravity setup workspace.",
        ),
        Purpose::Setup | Purpose::Logout => (
            "tern-agy-local-",
            "Could not create a temporary workspace for agy.",
        ),
    };
    let cwd = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir()
        .map_err(|_| Failure::setup("start", detail))?;
    let refused = Arc::new(std::sync::Mutex::new(None));
    let settings = &core.settings;
    let (launch, prepared) = if managed {
        let prepared = core.prepare(&settings.environment).await?;
        let mut env = prepared.env.clone();
        if purpose == Purpose::Logout && settings.managed_google() {
            // Keep GEMINI_HOME and the explicit ACP path. A fallback to CLI defaults
            // must not lead to the desktop user's home or Secret Service.
            let isolated = cwd.path().display().to_string();
            for key in [
                "HOME",
                "USERPROFILE",
                "APPDATA",
                "LOCALAPPDATA",
                "XDG_CONFIG_HOME",
                "XDG_CACHE_HOME",
                "XDG_DATA_HOME",
                "XDG_RUNTIME_DIR",
            ] {
                env.insert(key.into(), isolated.clone());
            }
            env.insert("DBUS_SESSION_BUS_ADDRESS".into(), "disabled:".into());
        }
        let launch = SetupLaunch {
            command: prepared.command.clone(),
            args: prepared.args.clone(),
            env,
            cwd: cwd.path().to_path_buf(),
            auth_method: Some(settings.auth.method.clone()),
            client_version: core.shared.options.client_version.clone(),
        };
        (launch, Some(prepared))
    } else {
        let command = core
            .local_executable()
            .map_err(|detail| Failure::setup("resolve", detail))?;
        let launch = SetupLaunch {
            command: command.display().to_string(),
            args: vec!["acp".into()],
            env: local_agy_environment(&settings.environment),
            cwd: cwd.path().to_path_buf(),
            // The user's own sign-in: tern never sends `authenticate` to it, which would open a
            // Google sign-in in the browser from a background check. The user signs in with
            // `agy acp --login` instead.
            auth_method: None,
            client_version: core.shared.options.client_version.clone(),
        };
        (launch, None)
    };
    let mut options = setup_runtime_options(launch, sink);
    if let Some(prepared) = &prepared {
        // `startCompatible`: the handshake's version, checked and remembered as a session's.
        let (check_core, executable, refusal) = (
            Arc::downgrade(core),
            prepared.executable.clone(),
            refused.clone(),
        );
        let attempt =
            lock(&core.rejections).begin(&executable.path, executable.version.as_deref(), false);
        let attempt = Arc::new(std::sync::Mutex::new(Some(attempt)));
        options.hooks.after_initialize = Some(Arc::new(move |initialize: &Value| {
            let version = initialize["agentInfo"]["version"]
                .as_str()
                .map(str::to_owned);
            let refused = check_core.upgrade().and_then(|core| {
                let refused = core.refusal(&executable, version.as_deref());
                if let Some(attempt) = lock(&attempt).take() {
                    lock(&core.rejections).finish(attempt, version.as_deref(), refused.is_some());
                }
                refused
            });
            *lock(&refusal) = refused.clone();
            Box::pin(
                async move { refused.map_or(Ok(()), |detail| Err(AcpError::transport(detail))) },
            )
        }));
    }
    let google_account = super::identity::account(core);
    let (runtime, events) = AcpRuntime::spawn(options, handler).map_err(Failure::Acp)?;
    let profile = match purpose {
        Purpose::Text => Some(core.profile_directory().to_path_buf()),
        Purpose::Setup | Purpose::Logout => managed.then(|| settings.profile.clone()),
    };
    Ok(Disposable {
        runtime,
        events: Some(events),
        google_account,
        refused,
        leftovers: Some(Leftovers {
            cwd,
            profile,
            session_id: None,
            prepared,
        }),
    })
}

/// `publishCatalog`: what the throwaway session found, then each model selected once for its
/// thinking levels. With an `epoch`, a sign-out meanwhile stops it.
pub(crate) async fn publish(
    core: &Arc<Core>,
    disposable: &mut Disposable,
    started: &StartResult,
    epoch: Option<u64>,
) {
    let current = move |core: &Core| epoch.is_none_or(|epoch| lock(&core.latch).epoch == epoch);
    if !current(core) {
        return;
    }
    core.session_started(
        &started.initialize_result,
        &started.session_setup_result,
        None,
        false,
        disposable.google_account.as_ref(),
    );
    core.signed_in_elsewhere();
    let consumer = disposable.events.take().map(|mut events| {
        let core = Arc::downgrade(core);
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(core) = core.upgrade() else { return };
                match event {
                    RuntimeEvent::Barrier(acknowledge) => {
                        let _ = acknowledge.send(());
                    }
                    RuntimeEvent::Parsed(parsed) if current(&core) => {
                        use tern_server_acp_core::model::AcpParsedSessionEvent as Parsed;
                        match parsed {
                            Parsed::ConfigOptionsUpdated { config_options, .. } => {
                                core.config_options_updated(&config_options, true);
                            }
                            Parsed::AvailableCommandsUpdated {
                                available_commands, ..
                            } => core.available_commands(&available_commands, None),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        })
    });
    let config: Vec<Value> = started.session_setup_result["configOptions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let selected = config
        .iter()
        .find(|option| option["id"] == "model")
        .and_then(|model| model["currentValue"].as_str())
        .map(str::to_owned);
    if let Some(selected) =
        selected.filter(|_| antigravity_thinking_config(Some(&config)).is_some())
    {
        let models: Vec<String> = antigravity_model_options(&config)
            .iter()
            .filter_map(|option| option["value"].as_str().map(str::to_owned))
            .chain([selected])
            .collect();
        for model in models {
            if !current(core) {
                break;
            }
            let _ = disposable.runtime.set_model(&model).await;
        }
    }
    if current(core) {
        disposable.runtime.drain_events().await;
    }
    if let Some(consumer) = consumer {
        consumer.abort();
    }
}

/// `refreshModels`: the models read again; the error says why not, in words for the person.
pub(crate) async fn refresh_models(core: &Arc<Core>) -> Result<(), String> {
    if !core.managed() {
        return retry_local(core).await;
    }
    let (stopped, _admitted) = core.admit_abortable()?;
    let load = {
        let core = core.clone();
        async move {
            let mut disposable = disposable(&core, None).await?;
            let started = disposable.start().await;
            let result = match started {
                Ok(started) => {
                    publish(&core, &mut disposable, &started, None).await;
                    Ok(())
                }
                Err(failure) => Err(failure),
            };
            disposable.close().await;
            result
        }
    };
    let mut work = tokio::spawn(Abortable::new(load, stopped));
    let result = match tokio::time::timeout(REFRESH_TIMEOUT, &mut work).await {
        Err(_) => {
            // The work stops where it waits, and its runtime is closed as it drops.
            work.abort();
            return Err(TIMED_OUT.into());
        }
        Ok(Ok(Ok(result))) => result,
        Ok(_) => return Err(REFRESH_FAILED.into()),
    };
    result.map_err(|failure| match failure {
        Failure::Acp(error) if is_antigravity_sign_in_required_error(&error) => {
            core.clear_account();
            SIGN_IN_FIRST.into()
        }
        Failure::Setup { detail, .. } | Failure::Refused(detail) => detail,
        Failure::Acp(error) => refresh_failure_detail(&error),
    })
}

/// `refreshFailureDetail`: fixed text, with the one cause agy reports that a person can fix.
fn refresh_failure_detail(error: &AcpError) -> String {
    let socks = matches!(error, AcpError::Request { data: Some(data), .. }
        if data["details"].as_str().is_some_and(|details| details.contains(PYTHON_SOCKS_REQUIRED)));
    if socks {
        format!("{REFRESH_FAILED} Antigravity reported: {PYTHON_SOCKS_REQUIRED}")
    } else {
        REFRESH_FAILED.into()
    }
}

/// The user's refresh in the existing mode while it runs, shared by every refresh asked for
/// meanwhile.
pub(crate) type Retry = Shared<BoxFuture<'static, Result<(), String>>>;

/// A refresh the user asked for in the existing mode. It tries a stored sign-in agy refused
/// once more, once however many refreshes ask at the same time, and the checks that run
/// meanwhile leave that sign-in to it. It runs on its own task, so a caller that goes away does
/// not leave the sign-in waiting on a retry that never ends.
async fn retry_local(core: &Arc<Core>) -> Result<(), String> {
    let retry = {
        let mut slot = lock(&core.local_retry);
        match slot.as_ref() {
            Some(running) => running.clone(),
            None => {
                let gate = core.admit_abortable()?;
                core.start_retrying_refused_sign_in();
                let task = tokio::spawn({
                    let core = core.clone();
                    async move {
                        let result = refresh_local(&core, None, gate).await;
                        core.stop_retrying_refused_sign_in();
                        *lock(&core.local_retry) = None;
                        result
                    }
                });
                let retry =
                    async move { task.await.unwrap_or_else(|_| Err(REFRESH_FAILED.into())) }
                        .boxed()
                        .shared();
                *slot = Some(retry.clone());
                retry
            }
        }
    };
    retry.await
}

/// The existing mode's `runRefreshModels`: the first load for `epoch`, or the user's retry for
/// the current one. A sign-in that begins meanwhile stops it, so it neither shows the old
/// sign-in's models nor takes the new sign-in for the one agy refused.
async fn refresh_local(core: &Arc<Core>, epoch: Option<u64>, gate: Gate) -> Result<(), String> {
    let (stopped, _admitted) = gate;
    let load = Abortable::new(load_local(core, epoch), stopped);
    match tokio::time::timeout(REFRESH_TIMEOUT, load).await {
        Err(_) => Err(TIMED_OUT.into()),
        Ok(Err(_)) => Err(GATE_REFUSED.into()),
        Ok(Ok(result)) => result.map(drop).map_err(|failure| match failure {
            Failure::Acp(error) if is_antigravity_sign_in_required_error(&error) => {
                SIGN_IN_FIRST.into()
            }
            Failure::Setup { detail, .. } => detail,
            _ => REFRESH_FAILED.into(),
        }),
    }
}

/// Reads the existing mode's sign-in, proves it in a throwaway session and lists its models.
/// Answers whether there was a sign-in to read.
async fn load_local(core: &Arc<Core>, epoch: Option<u64>) -> Result<bool, Failure> {
    let retry = epoch.is_none();
    let epoch = epoch.unwrap_or_else(|| lock(&core.latch).epoch);
    let auth = core.read_local_auth_as(retry).await;
    if lock(&core.latch).epoch != epoch {
        return Ok(true);
    }
    if !auth.authenticated {
        *lock(&core.local_auth) = auth;
        lock(&core.latch).reset();
        core.clear_account();
        return Ok(false);
    }
    *lock(&core.local_auth) = auth;
    let mut disposable = disposable(core, None).await?;
    let started = disposable.start().await;
    if let Err(Failure::Acp(error)) = &started
        && is_antigravity_sign_in_required_error(error)
        && lock(&core.latch).epoch == epoch
    {
        core.local_signed_out();
    }
    let result = match started {
        Ok(started) if lock(&core.latch).epoch == epoch => {
            publish(core, &mut disposable, &started, Some(epoch)).await;
            let mut latch = lock(&core.latch);
            if latch.epoch == epoch {
                latch.phase = Phase::Loaded;
            }
            Ok(true)
        }
        Ok(_) => Ok(true),
        Err(failure) => Err(failure),
    };
    disposable.close().await;
    result
}

/// [`load_local`] for the sign-in the user just made in the existing mode, whatever sign-in agy
/// refused or listed the models of before.
pub(crate) async fn load_new_sign_in(core: &Arc<Core>) -> Result<bool, Failure> {
    *lock(&core.refused_sign_in) = Refusal::default();
    lock(&core.latch).reset();
    let loaded = load_local(core, None).await;
    // The account shows even when it is all that changed, or its models could not be read.
    core.publish();
    loaded
}

/// `trigger`: starts the existing mode's first load, unless one runs or already loaded.
pub(crate) fn trigger_initial(core: &Core) {
    let Some(core) = core.me.upgrade() else {
        return;
    };
    // A sign-in under way loads them itself.
    let Ok(gate) = core.admit_abortable() else {
        return;
    };
    let (epoch, attempt) = {
        let mut latch = lock(&core.latch);
        if latch.phase != Phase::Idle {
            return;
        }
        latch.attempt += 1;
        latch.phase = Phase::InFlight;
        (latch.epoch, latch.attempt)
    };
    let task = tokio::spawn({
        let core = core.clone();
        async move {
            if let Err(error) = refresh_local(&core, Some(epoch), gate).await {
                tracing::warn!(instance_id = %core.id, %error, "could not load the Antigravity models");
            }
            let mut latch = lock(&core.latch);
            if latch.phase == Phase::InFlight && latch.epoch == epoch && latch.attempt == attempt {
                latch.phase = Phase::Idle;
            }
        }
    });
    let mut tasks = lock(&core.tasks);
    tasks.retain(|task| !task.is_finished());
    tasks.push(task.abort_handle());
}
