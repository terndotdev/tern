//! The registry's side of an Antigravity session (`prepareSpawn`, `startCompatible`, and the
//! hooks of `makeAntigravityAdapterV2`): a managed instance's agent starts under a lease that
//! holds its installation, its sign-in admission and its temp folder until the agent is gone,
//! and its handshake's version is checked; every session tells the registry what it learns.
//!
//! The ACP adapter calls these in-process through [`AntigravityHost`]; the bridge's
//! `antigravity.*` messages and `antigravity.stopProcess` are what they replace.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures_util::future::{AbortHandle, AbortRegistration, BoxFuture};
use serde_json::Value;
use tern_server_acp_antigravity::host::{AntigravityHost, PreparedSpawn};
use tern_server_acp_antigravity::profile::{ProfileInput, prepare_profile};
use tern_server_acp_core::rpc::AcpError;
use tokio::sync::watch;

use super::installation::{Executable, ReleaseLease, Source};
use super::probe::{Attempt, Update, runtime_incompatibility};
use super::{Core, Shared, lock};
use crate::auth::flow::{Access, Stop};

/// How long a stop waits for the agent to end.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const GATE_REFUSED: &str =
    "Antigravity sign-in or sign-out is in progress. Try again after it finishes.";

/// Why a managed start could not be prepared, or a throwaway runtime failed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Failure {
    /// `ProviderSetupError`.
    Setup {
        operation: String,
        detail: String,
    },
    /// The handshake reported a version this server refuses.
    Refused(String),
    Acp(AcpError),
}

impl Failure {
    pub(crate) fn setup(operation: &str, detail: impl Into<String>) -> Self {
        Self::Setup {
            operation: operation.to_owned(),
            detail: detail.into(),
        }
    }

    /// The error a session's start fails with.
    pub(crate) fn into_acp(self) -> AcpError {
        match self {
            Self::Setup { detail, .. } | Self::Refused(detail) => AcpError::transport(detail),
            Self::Acp(error) => error,
        }
    }
}

/// A folder removed once dropped, with a warning when it stays.
pub(crate) struct RunTemp(PathBuf);

impl Drop for RunTemp {
    fn drop(&mut self) {
        if std::fs::remove_dir_all(&self.0).is_err() && self.0.exists() {
            tracing::warn!("Could not remove an Antigravity runtime temp directory.");
        }
    }
}

/// What a managed agent runs as, and what it holds while it runs.
pub(crate) struct Prepared {
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub executable: Executable,
    pub release: Option<ReleaseLease>,
    pub run_temp: RunTemp,
}

/// What [`Core::admit_abortable`] admits: what to run the work under, and its admission.
pub(crate) type Gate = (AbortRegistration, Admission);

/// Something admitted under the sign-in gate (`withProcess`), until dropped.
pub(crate) struct Admission(#[allow(dead_code, reason = "held for its drop")] Option<Access>);

impl Core {
    /// `withProcess`: admits work on the current sign-in, refused while it changes; `stop` ends
    /// the work when the sign-in next changes.
    pub(crate) fn admit(&self, stop: Stop) -> Result<Admission, String> {
        match self.auth_flow() {
            Some(flow) => flow
                .access(stop)
                .map(|access| Admission(Some(access)))
                .map_err(|_| GATE_REFUSED.to_owned()),
            None => Ok(Admission(None)),
        }
    }

    /// [`Core::admit`] for work with nothing to end but itself: a sign-in that begins meanwhile
    /// stops it where it waits.
    pub(crate) fn admit_abortable(&self) -> Result<Gate, String> {
        let (stop, stopped) = AbortHandle::new_pair();
        let admission = self.admit(Arc::new(move || {
            stop.abort();
            Box::pin(async {})
        }))?;
        Ok((stopped, admission))
    }

    /// `prepareSpawn`: the installation, the profile and a temp folder of the run's own, for an
    /// agent with `base_env`.
    pub(crate) async fn prepare(
        &self,
        base_env: &HashMap<String, String>,
    ) -> Result<Prepared, Failure> {
        if self.settings.managed_google() && self.settings.google_storage().is_none() {
            return Err(Failure::setup(
                "start",
                "No usable Google sign-in was found in this profile. Sign in again from this instance in provider settings.",
            ));
        }
        self.prepare_profile_spawn(base_env).await
    }

    /// Code login creates the sign-in, so only it skips the existing-file check.
    pub(super) async fn prepare_profile_spawn(
        &self,
        base_env: &HashMap<String, String>,
    ) -> Result<Prepared, Failure> {
        let settings = &self.settings;
        if let Some(issue) = settings.auth.issue() {
            return Err(Failure::setup("configure", issue));
        }
        let (executable, release) = self
            .shared
            .installation
            .acquire(&settings.binary_path, &settings.environment)
            .await
            .map_err(|error| Failure::setup("resolve", error.detail))?;
        let profile = prepare_profile(ProfileInput {
            profile_directory: &settings.profile,
            base_env: &settings.environment,
            auth: &settings.auth,
            user_home: &settings.user_home,
            temp_directory: Some(&settings.runtime_temp),
            helper: &self.shared.options.browser_helper,
        })
        .await
        .map_err(Failure::Acp)?;
        // One folder a process, since a shared clean-up could delete what another still reads.
        let run_temp = make_run_temp(&profile.temp_directory).map_err(|_| {
            Failure::setup(
                "start",
                "Could not create an Antigravity runtime temp directory.",
            )
        })?;
        let env = profile.environment(base_env, &settings.auth, Some(&run_temp.0));
        self.check_google_version(&executable, &env).await?;
        Ok(Prepared {
            command: executable.path.display().to_string(),
            args: profile.spawn_args(),
            env,
            executable,
            release,
            run_temp,
        })
    }

    /// Login and usage have no ACP handshake. Check external launchers
    /// before allowing an operation that can use or change a sign-in.
    pub(super) async fn check_google_version(
        &self,
        executable: &Executable,
        env: &HashMap<String, String>,
    ) -> Result<(), Failure> {
        if !self.settings.managed_google() {
            return Ok(());
        }
        let version = match &executable.version {
            Some(version) => Some(version.clone()),
            None => super::probe::read_local_version(&executable.path, env).await,
        };
        match self.refusal(executable, version.as_deref()) {
            Some(detail) => Err(Failure::setup("resolve", detail)),
            None => Ok(()),
        }
    }

    /// `runtimeIncompatibility` for `executable` at the version a handshake reported.
    pub(crate) fn refusal(&self, executable: &Executable, version: Option<&str>) -> Option<String> {
        let update = match executable.source {
            Source::Managed => Update::Managed,
            _ => Update::Executable(&executable.path),
        };
        if self.settings.managed_google() {
            return super::probe::google_incompatibility(
                &self.shared.installation,
                version,
                update,
            );
        }
        runtime_incompatibility(&self.shared.installation, version?, update)
    }
}

/// `mkdtemp(<temp>/run-XXXXXX)`.
fn make_run_temp(parent: &Path) -> std::io::Result<RunTemp> {
    std::fs::create_dir_all(parent)?;
    tempfile::Builder::new()
        .prefix("run-")
        .tempdir_in(parent)
        .map(|dir| RunTemp(dir.keep()))
}

/// A session's lease: the stop switch, and what its start holds until the agent is gone.
struct Lease {
    core: Weak<Core>,
    cwd: String,
    stop: Arc<watch::Sender<bool>>,
    /// Filled once the spawn is prepared.
    held: Option<Held>,
    /// The preparation, which a stop before it finishes interrupts.
    preparing: Option<tokio::task::AbortHandle>,
}

struct Held {
    google_account: Option<super::identity::Account>,
    executable: Executable,
    attempt: Option<Attempt>,
    _release: Option<ReleaseLease>,
    _run_temp: RunTemp,
    _admission: Admission,
}

/// The leases tern's managed agents run under.
#[derive(Default)]
pub(crate) struct Leases {
    leases: Mutex<HashMap<String, Lease>>,
    next: AtomicU64,
}

impl Leases {
    fn open(&self, core: &Arc<Core>, cwd: String) -> (String, watch::Receiver<bool>) {
        let id = format!("agy-{}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let (stop, stopped) = watch::channel(false);
        lock(&self.leases).insert(
            id.clone(),
            Lease {
                core: Arc::downgrade(core),
                cwd,
                stop: Arc::new(stop),
                held: None,
                preparing: None,
            },
        );
        (id, stopped)
    }

    /// Ends the lease: its admission, installation lease and temp folder go.
    pub(crate) fn close(&self, id: &str) {
        let lease = lock(&self.leases).remove(id);
        drop(lease);
    }

    /// Stops the lease's agent and waits until it is gone, then ends the lease.
    pub(crate) async fn stop(&self, id: &str) {
        let stop = {
            let mut leases = lock(&self.leases);
            let Some(lease) = leases.get_mut(id) else {
                return;
            };
            if let Some(preparing) = lease.preparing.take() {
                preparing.abort();
            }
            lease.stop.clone()
        };
        stop.send_replace(true);
        // The runtime's stop task holds the only receiver until the agent is killed.
        if tokio::time::timeout(STOP_TIMEOUT, stop.closed())
            .await
            .is_err()
        {
            tracing::warn!(lease = id, "an Antigravity agent did not stop in time");
        }
        self.close(id);
    }
}

/// What the ACP adapter's Antigravity flavor asks of the registry.
pub(crate) struct Sessions {
    pub shared: Arc<Shared>,
}

impl Sessions {
    fn managed_core(&self, instance_id: &str) -> Result<Arc<Core>, AcpError> {
        self.shared
            .core(instance_id)
            .filter(|core| core.managed())
            .ok_or_else(|| {
                AcpError::transport(format!("no managed Antigravity instance {instance_id}"))
            })
    }
}

impl AntigravityHost for Sessions {
    fn prepare_spawn(
        &self,
        instance_id: &str,
        cwd: &str,
        thread_env: Option<HashMap<String, String>>,
    ) -> BoxFuture<'static, Result<PreparedSpawn, AcpError>> {
        let core = self.managed_core(instance_id);
        let leases = self.shared.leases.clone();
        let cwd = cwd.to_owned();
        Box::pin(async move {
            let core = core?;
            let (lease_id, stopped) = leases.open(&core, cwd);
            let stop: Stop = {
                let (leases, id) = (Arc::downgrade(&leases), lease_id.clone());
                Arc::new(move || {
                    let (leases, id) = (leases.clone(), id.clone());
                    Box::pin(async move {
                        if let Some(leases) = leases.upgrade() {
                            leases.stop(&id).await;
                        }
                    })
                })
            };
            let admission = match core.admit(stop) {
                Ok(admission) => admission,
                Err(detail) => {
                    leases.close(&lease_id);
                    return Err(AcpError::transport(detail));
                }
            };
            let thread = thread_env.is_some();
            let mut base_env = core.settings.environment.clone();
            base_env.extend(thread_env.unwrap_or_default());
            let preparing = tokio::spawn({
                let core = core.clone();
                async move { core.prepare(&base_env).await }
            });
            if let Some(lease) = lock(&leases.leases).get_mut(&lease_id) {
                lease.preparing = Some(preparing.abort_handle());
            }
            // Ends the lease unless the spawn is answered.
            struct Pending<'a>(&'a Leases, &'a str, bool);
            impl Drop for Pending<'_> {
                fn drop(&mut self) {
                    if !self.2 {
                        self.0.close(self.1);
                    }
                }
            }
            let mut pending = Pending(&leases, &lease_id, false);
            let prepared = match preparing.await {
                Ok(Ok(prepared)) => prepared,
                Ok(Err(failure)) => return Err(failure.into_acp()),
                Err(_) => return Err(AcpError::transport(GATE_REFUSED)),
            };
            let attempt = lock(&core.rejections).begin(
                &prepared.executable.path,
                prepared.executable.version.as_deref(),
                thread,
            );
            let spawn = PreparedSpawn {
                command: prepared.command,
                args: prepared.args,
                env: prepared.env,
                lease_id: lease_id.clone(),
                profile_directory: core.settings.profile.display().to_string(),
                auth_method: core.settings.auth.method.clone(),
                stop: Some(stopped),
            };
            let google_account = super::identity::account(&core);
            let mut leases_now = lock(&leases.leases);
            let Some(lease) = leases_now.get_mut(&lease_id) else {
                return Err(AcpError::transport(
                    "the Antigravity lease ended while it was prepared",
                ));
            };
            lease.preparing = None;
            lease.held = Some(Held {
                google_account,
                executable: prepared.executable,
                attempt: Some(attempt),
                _release: prepared.release,
                _run_temp: prepared.run_temp,
                _admission: admission,
            });
            drop(leases_now);
            pending.2 = true;
            Ok(spawn)
        })
    }

    fn check_version(
        &self,
        lease_id: &str,
        version: Option<String>,
    ) -> BoxFuture<'static, Result<(), AcpError>> {
        let checked = (|| {
            let mut leases = lock(&self.shared.leases.leases);
            let lease = leases.get_mut(lease_id)?;
            let core = lease.core.upgrade()?;
            let held = lease.held.as_mut()?;
            let refused = core.refusal(&held.executable, version.as_deref());
            if let Some(attempt) = held.attempt.take() {
                lock(&core.rejections).finish(attempt, version.as_deref(), refused.is_some());
            }
            Some(refused)
        })();
        Box::pin(async move {
            match checked {
                None => Err(AcpError::transport(
                    "the Antigravity lease is no longer held",
                )),
                Some(Some(detail)) => Err(AcpError::transport(detail)),
                Some(None) => Ok(()),
            }
        })
    }

    fn release(&self, lease_id: &str) {
        self.shared.leases.close(lease_id);
    }

    fn session_started(&self, instance_id: &str, started: Value, cwd: &str, resumed: bool) {
        let Some(core) = self.shared.core(instance_id) else {
            return;
        };
        // The host callback gives a workspace, so bind the observation only when
        // every possible live lease for it agrees on the same profile generation.
        let google_account = {
            let leases = lock(&self.shared.leases.leases);
            let mut matching = leases.values().filter_map(|lease| {
                let owner = lease.core.upgrade()?;
                (owner.id == instance_id && lease.cwd == cwd).then(|| {
                    Arc::ptr_eq(&owner, &core)
                        .then(|| lease.held.as_ref()?.google_account.as_ref())
                        .flatten()
                })
            });
            matching
                .next()
                .flatten()
                .filter(|first| matching.all(|next| next == Some(*first)))
                .cloned()
        };
        core.session_started(
            &started["initializeResult"],
            &started["sessionSetupResult"],
            Some(cwd),
            resumed,
            google_account.as_ref(),
        );
        core.signed_in_elsewhere();
    }

    fn session_event(&self, instance_id: &str, event: Value, cwd: &str) {
        let Some(core) = self.shared.core(instance_id) else {
            return;
        };
        let list = |key: &str| event[key].as_array().cloned().unwrap_or_default();
        match event["_tag"].as_str() {
            Some("ConfigOptionsUpdated") => {
                core.config_options_updated(&list("configOptions"), false);
            }
            Some("AvailableCommandsUpdated") => {
                core.available_commands(&list("availableCommands"), Some(cwd));
            }
            _ => {}
        }
    }

    fn auth_required(&self, instance_id: &str, _lease_id: Option<&str>) {
        let Some(core) = self.shared.core(instance_id) else {
            return;
        };
        if core.managed() {
            core.clear_account();
        } else {
            core.local_signed_out();
        }
    }

    fn default_model(&self, instance_id: &str) -> BoxFuture<'static, Option<String>> {
        let model = self
            .shared
            .core(instance_id)
            .and_then(|core| core.default_model());
        Box::pin(async move { model })
    }

    fn provider(&self, instance_id: &str) -> Option<Value> {
        Some(self.shared.core(instance_id)?.snapshot()?.get())
    }
}
