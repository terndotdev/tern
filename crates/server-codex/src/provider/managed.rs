//! What a managed Codex process runs with (`CodexManagedRuntime.resolve`, and the bridge's
//! `codex.prepareManagedLaunch` and `codex.releaseManagedRuntime`): tern's token broker, an
//! installed Codex, the ChatGPT connection's token and the instance's home.
//!
//! Every managed process, a session's, a status check's or a text generation's, gets a grant
//! for its lifetime: the broker hands a token only to a request whose instance and profile match
//! a live grant, and only while it stays live.

mod binding;
pub use binding::Binding;
pub(crate) use binding::Running;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use futures_util::future::BoxFuture;

use super::chatgpt::{Failure, Record};
use super::install::{Installs, Source};
use super::settings::Settings;
use crate::managed_token::{self, Token};

/// Only the broker can construct a request for a particular live launch.
pub struct TokenGrant {
    pub(super) profile: String,
    pub(super) binding: Binding,
}

/// Hands the token of `instance`'s connection with profile `profile_key`, as the broker asks.
pub type Access = Arc<
    dyn Fn(String, TokenGrant) -> BoxFuture<'static, Result<Token, managed_token::Error>>
        + Send
        + Sync,
>;
/// This server's environment id, which the broker's requests carry.
pub type EnvironmentId = Arc<dyn Fn() -> std::io::Result<String> + Send + Sync>;

/// The variables a managed launch never inherits, so nothing redirects tern's token.
const STRIPPED: [&str; 4] = [
    "ACCESS_TOKEN",
    "TERN_CODEX_LAUNCH_ARGS",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
];

// Only the Unix token broker reads a grant back (`platform` below), as
// `Endpoint::path` notes.
#[cfg_attr(not(unix), allow(dead_code))]
struct Entry {
    selector: String,
    binding: Binding,
    instance: String,
    profile_key: String,
    /// What the process holds while it runs: the installation lease, its sign-in admission.
    _held: Mutex<Option<Box<dyn Send>>>,
}

#[cfg_attr(not(unix), allow(dead_code))]
struct Grants {
    live: Mutex<HashMap<u64, Arc<Entry>>>,
    next: AtomicU64,
    access: Access,
}

/// A process's grant; dropping it ends the grant and what it held.
pub struct Grant {
    pub binding: Binding,
    grants: Weak<Grants>,
    id: u64,
}

impl Drop for Grant {
    fn drop(&mut self) {
        if let Some(grants) = self.grants.upgrade() {
            grants
                .live
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&self.id);
        }
    }
}

impl Grants {
    fn add(
        self: &Arc<Self>,
        instance: &str,
        selector: &str,
        profile_key: &str,
        held: Box<dyn Send>,
    ) -> Grant {
        let binding = Binding::default();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                id,
                Arc::new(Entry {
                    binding: binding.clone(),
                    selector: selector.to_owned(),
                    instance: instance.to_owned(),
                    profile_key: profile_key.to_owned(),
                    _held: Mutex::new(Some(held)),
                }),
            );
        Grant {
            binding,
            grants: Arc::downgrade(self),
            id,
        }
    }

    #[cfg(unix)]
    async fn access(&self, request: managed_token::Request) -> Result<Token, managed_token::Error> {
        let grant = self
            .live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .find(|grant| {
                grant.instance == request.instance_id() && grant.selector == request.profile_key()
            })
            .cloned()
            .ok_or(managed_token::Error)?;
        grant.binding.access().ok_or(managed_token::Error)?;
        let token = (self.access)(
            request.instance_id().to_owned(),
            TokenGrant {
                profile: grant.profile_key.clone(),
                binding: grant.binding.clone(),
            },
        )
        .await?;
        let still_live = self
            .live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .any(|live| Arc::ptr_eq(live, &grant));
        if still_live && grant.binding.access().is_some() {
            Ok(token)
        } else {
            Err(managed_token::Error)
        }
    }
}

/// A managed process ready to start.
pub struct Prepared {
    pub command: String,
    pub version: String,
    pub source: Source,
    /// `app-server` and the token-sharing provider's settings.
    pub args: Vec<String>,
    /// The process's `CODEX_HOME`.
    pub home: PathBuf,
    /// The instance's environment without what could redirect the token; `CODEX_HOME` apart.
    pub environment: HashMap<String, String>,
    /// The connection the process was made for.
    pub profile_key: String,
    pub grant: Grant,
}

/// The broker and the homes every managed instance shares.
pub struct ManagedRuntime {
    state_dir: PathBuf,
    program: PathBuf,
    environment_id: EnvironmentId,
    grants: Arc<Grants>,
    platform: platform::Runtime,
}

impl ManagedRuntime {
    /// `program` is tern-server, which Codex runs as its token command; `home_dir` and `cwd`
    /// resolve the configured homes.
    pub fn new(
        state_dir: PathBuf,
        home_dir: PathBuf,
        cwd: PathBuf,
        program: PathBuf,
        environment_id: EnvironmentId,
        access: Access,
    ) -> Self {
        Self {
            platform: platform::Runtime::new(state_dir.clone(), home_dir, cwd),
            state_dir,
            program,
            environment_id,
            grants: Arc::new(Grants {
                live: Mutex::default(),
                next: AtomicU64::new(1),
                access,
            }),
        }
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// `resolve`: the broker first, before a token read could spend a refresh token, then the
    /// installation, the token (`credentials`), and the home. `held` stays with the grant.
    pub async fn prepare(
        &self,
        instance_id: &str,
        settings: &Settings,
        environment: &HashMap<String, String>,
        installs: &Installs,
        credentials: BoxFuture<'_, Result<Record, Failure>>,
        held: Box<dyn Send>,
    ) -> Result<Prepared, Failure> {
        let endpoint = self
            .platform
            .endpoint(&self.grants, &self.environment_id)
            .await?;
        let acquired = installs.acquire().await.map_err(|_| {
            Failure::new("install", "Set up managed Codex before starting a session.")
        })?;
        let record = credentials.await?;
        let profile_key = record.profile_key();
        // A profile can have multiple simultaneous launches. Give each a
        // distinct broker selector so a probe cannot borrow a turn's grant.
        use ring::rand::{SecureRandom, SystemRandom};
        let mut nonce = [0; 32];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| listener_failure())?;
        let selector = tern_server_wire::encoding::sha256_hex(&nonce);
        let request = managed_token::Request::new(
            instance_id.to_owned(),
            endpoint.environment_id.clone(),
            selector.clone(),
        )
        .map_err(|_| Failure::new("runtime", "Could not prepare the managed Codex runtime."))?;
        let home = self
            .platform
            .home(instance_id, &settings.home_path, &settings.shadow_home_path)
            .await?;
        let args = self.platform.args(&self.program, &endpoint, &request)?;
        let mut stripped = environment.clone();
        for key in STRIPPED {
            stripped.remove(key);
        }
        stripped.remove("CODEX_HOME");
        let grant = self.grants.add(
            instance_id,
            &selector,
            &profile_key,
            Box::new((acquired.lease, held)),
        );
        Ok(Prepared {
            command: acquired.executable.path.display().to_string(),
            version: acquired.executable.version,
            source: acquired.source,
            args,
            home,
            environment: stripped,
            profile_key,
            grant,
        })
    }
}

/// The broker's endpoint for this server.
pub struct Endpoint {
    pub environment_id: String,
    #[cfg_attr(not(unix), allow(dead_code))]
    path: PathBuf,
}

fn listener_failure() -> Failure {
    Failure::new(
        "runtime",
        "Could not prepare the private managed Codex token listener. Restart tern and retry.",
    )
}

#[cfg(unix)]
mod platform {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use tokio::sync::OnceCell;

    use super::{Endpoint, EnvironmentId, Failure, Grants, listener_failure};
    use crate::managed_home::ManagedHomes;
    use crate::managed_token::{self, Broker};

    pub(super) struct Runtime {
        homes: ManagedHomes,
        broker: OnceCell<(Broker, String)>,
    }

    impl Runtime {
        pub(super) fn new(state_dir: PathBuf, home_dir: PathBuf, cwd: PathBuf) -> Self {
            Self {
                homes: ManagedHomes::new(state_dir, home_dir, cwd),
                broker: OnceCell::new(),
            }
        }

        /// Starts the broker once: in the temporary folder, else `/tmp`.
        pub(super) async fn endpoint(
            &self,
            grants: &Arc<Grants>,
            environment_id: &EnvironmentId,
        ) -> Result<Endpoint, Failure> {
            let (broker, id) = self
                .broker
                .get_or_try_init(|| async {
                    let read = environment_id.clone();
                    let id = tokio::task::spawn_blocking(move || read())
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .ok_or_else(listener_failure)?;
                    let listen = |folder: PathBuf| {
                        let grants = grants.clone();
                        let id = id.clone();
                        async move {
                            Broker::start(&folder, id, move |request| {
                                let grants = grants.clone();
                                async move { grants.access(request).await }
                            })
                            .await
                        }
                    };
                    let broker = match listen(std::env::temp_dir()).await {
                        Ok(broker) => broker,
                        Err(_) => listen(PathBuf::from("/tmp"))
                            .await
                            .map_err(|_| listener_failure())?,
                    };
                    Ok::<_, Failure>((broker, id))
                })
                .await?;
            Ok(Endpoint {
                environment_id: id.clone(),
                path: broker.endpoint().to_owned(),
            })
        }

        pub(super) async fn home(
            &self,
            instance_id: &str,
            home: &str,
            shadow: &str,
        ) -> Result<PathBuf, Failure> {
            self.homes
                .prepare(instance_id, home, shadow)
                .await
                .map_err(|error| Failure::new("runtime", &error.to_string()))
        }

        pub(super) fn args(
            &self,
            program: &Path,
            endpoint: &Endpoint,
            request: &managed_token::Request,
        ) -> Result<Vec<String>, Failure> {
            managed_token::app_server_args(program, &endpoint.path, request).map_err(|_| {
                Failure::new("runtime", "Could not prepare the managed Codex runtime.")
            })
        }
    }
}

#[cfg(not(unix))]
mod platform {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use super::{Endpoint, EnvironmentId, Failure, Grants};
    use crate::managed_token;

    const UNAVAILABLE: &str = "Managed Codex is not available on this platform yet. Use an existing Codex installation instead.";

    pub(super) struct Runtime;

    impl Runtime {
        pub(super) fn new(_state_dir: PathBuf, _home_dir: PathBuf, _cwd: PathBuf) -> Self {
            Self
        }

        pub(super) async fn endpoint(
            &self,
            _grants: &Arc<Grants>,
            _environment_id: &EnvironmentId,
        ) -> Result<Endpoint, Failure> {
            Err(Failure::new("runtime", UNAVAILABLE))
        }

        pub(super) async fn home(&self, _: &str, _: &str, _: &str) -> Result<PathBuf, Failure> {
            Err(Failure::new("runtime", UNAVAILABLE))
        }

        pub(super) fn args(
            &self,
            _: &Path,
            _: &Endpoint,
            _: &managed_token::Request,
        ) -> Result<Vec<String>, Failure> {
            Err(Failure::new("runtime", UNAVAILABLE))
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_broker_hands_a_token_only_while_a_matching_grant_lives() {
        let scratch = tempfile::tempdir().unwrap();
        let access: Access =
            Arc::new(|_, _| Box::pin(async { managed_token::Token::new("fixture-token".into()) }));
        let runtime = ManagedRuntime::new(
            scratch.path().join("state"),
            scratch.path().join("home"),
            scratch.path().to_owned(),
            PathBuf::from("/opt/tern/tern-server"),
            Arc::new(|| Ok("fixture-environment".into())),
            access,
        );
        let endpoint = runtime
            .platform
            .endpoint(&runtime.grants, &runtime.environment_id)
            .await
            .unwrap();
        let key = "a".repeat(64);
        let request = |profile: &str| {
            managed_token::Request::new(
                "work".into(),
                "fixture-environment".into(),
                profile.to_owned(),
            )
            .unwrap()
        };
        // A process without a grant, such as a check's probe before it had one, gets nothing.
        assert!(
            managed_token::exchange(&endpoint.path, &request(&key))
                .await
                .is_err()
        );
        let grant = runtime.grants.add("work", &key, &key, Box::new(()));
        let token = managed_token::exchange(&endpoint.path, &request(&key))
            .await
            .unwrap();
        assert_eq!(token.expose(), "fixture-token");
        assert!(
            managed_token::exchange(&endpoint.path, &request(&"b".repeat(64)))
                .await
                .is_err()
        );
        drop(grant);
        assert!(
            managed_token::exchange(&endpoint.path, &request(&key))
                .await
                .is_err()
        );
    }
}
