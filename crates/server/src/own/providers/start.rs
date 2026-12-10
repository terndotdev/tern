//! Starting the provider registry: its host, its four drivers, sign-in and installation, and what
//! it lends the rest of own mode.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use serde_json::Value;
use tern_server_acp::antigravity::local::resolve_command_path;
use tern_server_acp::antigravity::profile::BrowserHelper;
use tern_server_claude::pipe::{
    ClaudeSdk, HistoryCall, HistoryTarget, Probe, Query, QueryCallbacks, QueryStart, SdkAnswer,
    SdkError,
};
use tern_server_codex::provider::chatgpt::MODELS_URL;
use tern_server_codex::provider::oauth::Endpoints;
use tern_server_providers::auth::{AuthService, Sessions, SessionsError};
use tern_server_providers::background::Background;
use tern_server_providers::drivers::acp_registry::AcpRegistryDriver;
use tern_server_providers::drivers::antigravity::{self, AntigravityDriver};
use tern_server_providers::drivers::claude::ClaudeDriver;
use tern_server_providers::drivers::codex::{CodexDriver, Services, codex_instance};
use tern_server_providers::install::{Installation, Installer, Resolve};
use tern_server_providers::manifest::{Manifest, compatibility::SERVER_VERSION, fetch_published};
use tern_server_providers::{Driver, Host, Registry};
use tern_server_text_generation::PreparedLaunch;

use super::{ForTurns, Providers};
use crate::own::{Own, environment, turns};

/// What runs once the registry started.
pub(crate) struct Started {
    pub registry: Arc<Registry>,
    pub auth: Arc<AuthService>,
    pub installation: Arc<Installation>,
    pub codex: Arc<CodexDriver>,
    pub antigravity: Arc<AntigravityDriver>,
    /// The Claude agent SDK the probes go through, which the adapter's sessions share.
    pub claude: Arc<dyn ClaudeSdk>,
}

/// What the registry's host environment keeps of the server's own, whatever the agents' is:
/// a test that turns the Keychain off turns it off for the providers' sign-in reads too.
const KEPT_VARIABLES: [&str; 1] = ["TERN_KEYCHAIN"];

impl Providers {
    /// Starts the registry on `own`'s folder, with provider CLIs started in `environment`, and
    /// Claude's probes through `claude`. Only the first start counts.
    pub(crate) fn start(
        self: &Arc<Self>,
        own: &Arc<Own>,
        mut environment: HashMap<String, String>,
        claude: Arc<dyn ClaudeSdk>,
    ) {
        if self.started.get().is_some() {
            return;
        }
        for name in KEPT_VARIABLES {
            if let Ok(value) = std::env::var(name) {
                environment.entry(name.to_owned()).or_insert(value);
            }
        }
        let state_dir = own.state_dir();
        let settings = own.settings.clone();
        let manifest = Manifest::new(
            state_dir.clone(),
            fetch_published(),
            Arc::new(move || settings.current()["enableProviderUpdateChecks"] != false),
        );
        let host = Arc::new(Host {
            base_dir: own.base_dir.clone(),
            state_dir: state_dir.clone(),
            settings: own.settings.clone(),
            background: Arc::new(Background::default()),
            environment: Arc::new(move || environment.clone()),
            server_version: SERVER_VERSION.to_owned(),
            manifest,
        });
        let codex = CodexDriver::new(Services {
            cwd: own.cwd.clone(),
            program: own.server_program(),
            environment_id: {
                let state_dir = state_dir.clone();
                Arc::new(move || environment::environment_id(&state_dir))
            },
            models_url: MODELS_URL.to_owned(),
            oauth: Endpoints::default(),
        });
        let antigravity = AntigravityDriver::new(
            &host,
            antigravity::Options {
                browser_helper: BrowserHelper::tern_server(own.server_program()),
                keychain: antigravity::login_keychain(),
                client_version: SERVER_VERSION.to_owned(),
            },
        );
        let drivers: Vec<Arc<dyn Driver>> = vec![
            Arc::new(ClaudeDriver::new(claude.clone())),
            codex.clone(),
            antigravity.clone(),
            Arc::new(AcpRegistryDriver {
                cwd: own.cwd.clone(),
            }),
        ];
        let registry = Registry::new(host.clone(), drivers);
        // One installer per driver and server: each reads its installation's state once.
        let antigravity_installer = antigravity.installer(host.clone());
        let resolve: Resolve = Arc::new(resolve_command_path);
        let installation = Installation::new(
            registry.clone(),
            vec![
                ("codex", codex.installer(&host)),
                (antigravity::DRIVER, antigravity_installer.clone()),
            ],
            resolve,
        );
        codex.refresh_on_installed_version(&host, Arc::downgrade(&registry));
        refresh_on_installed_version(
            &antigravity_installer,
            antigravity::DRIVER,
            Arc::downgrade(&registry),
        );
        let auth = AuthService::new(
            registry.clone(),
            Arc::new(ThreadSessions(Arc::downgrade(&own.turns))),
        );
        let started = Started {
            registry: registry.clone(),
            auth,
            installation,
            codex,
            antigravity,
            claude,
        };
        if self.started.set(started).is_err() {
            registry.close();
            return;
        }
        self.follow(&registry);
        own.turns
            .attach_providers(Arc::new(ForTurns(Arc::downgrade(self))));
        own.threads
            .text_generation()
            .prepare_codex_with(prepare_codex(Arc::downgrade(&registry)));
        tokio::spawn(async move { registry.start().await });
    }

    /// Copies each change of the registry's list into the one the config stream reads.
    fn follow(self: &Arc<Self>, registry: &Registry) {
        let mut changes = registry.changes();
        let providers = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let list = changes.borrow_and_update().clone();
                let Some(providers) = providers.upgrade() else {
                    return;
                };
                providers.list.send_if_modified(|current| {
                    let changed = *current != list;
                    *current = list;
                    changed
                });
                drop(providers);
                if changes.changed().await.is_err() {
                    return;
                }
            }
        });
    }
}

/// Checks each instance of `driver` again when the version its installer installed changes, as
/// the bridge's `installationRefreshLayer` did.
fn refresh_on_installed_version(
    installer: &Arc<dyn Installer>,
    driver: &'static str,
    registry: Weak<Registry>,
) {
    let mut changes = installer.changes();
    tokio::spawn(async move {
        let Some(first) = changes.next().await else {
            return;
        };
        let mut installed = first["installedVersion"].clone();
        while let Some(state) = changes.next().await {
            if state["installedVersion"] == installed {
                continue;
            }
            installed = state["installedVersion"].clone();
            let Some(registry) = registry.upgrade() else {
                return;
            };
            let ids: Vec<String> = registry
                .live()
                .into_iter()
                .filter(|(_, entry, _)| entry["driver"] == driver)
                .map(|(id, _, _)| id)
                .collect();
            for id in ids {
                registry.refresh_instance(&id).await;
            }
        }
    });
}

/// A Codex text generation prepared on the instance the selection names, as its driver prepares
/// one: managed Codex's ChatGPT sign-in stays with the registry, which alone renews its token.
fn prepare_codex(registry: Weak<Registry>) -> tern_server_text_generation::PrepareCodex {
    Arc::new(move |selection: &Value| {
        let id = selection["instanceId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let (registry, selection) = (registry.clone(), selection.clone());
        Box::pin(async move {
            let instance = match registry.upgrade() {
                Some(registry) => {
                    registry.ready().await;
                    registry.instance(&id)
                }
                None => None,
            };
            let Some(codex) = instance.as_ref().and_then(codex_instance) else {
                return Err(format!("No provider instance registered for id '{id}'."));
            };
            let launch = codex.text_generation(&selection).await?;
            Ok(PreparedLaunch {
                prepared: launch.prepared,
                guard: launch.guard,
            })
        })
    })
}

/// The sessions own mode runs, which a sign-in change stops (`stopSessions`): every live session
/// on one of the instances, as the threads' projections record them.
struct ThreadSessions(Weak<turns::Turns>);

impl Sessions for ThreadSessions {
    fn release(&self, instance_ids: Vec<String>) -> BoxFuture<'static, Result<(), SessionsError>> {
        let turns = self.0.clone();
        Box::pin(async move {
            let turns = turns.upgrade().ok_or(SessionsError::Read)?;
            let mut released = std::collections::HashSet::new();
            for thread_id in turns.threads_with_sessions().await {
                let reader = turns.clone();
                let sessions =
                    tokio::task::spawn_blocking(move || reader.thread_sessions(&thread_id))
                        .await
                        .map_err(|_| SessionsError::Stop)?
                        .map_err(|_| SessionsError::Stop)?;
                for session in sessions {
                    let Some(id) = session["id"].as_str() else {
                        continue;
                    };
                    let affected = session["providerInstanceId"]
                        .as_str()
                        .is_some_and(|instance| {
                            instance_ids.iter().any(|wanted| wanted == instance)
                        });
                    let live = !matches!(session["status"].as_str(), Some("stopped" | "error"));
                    if affected && live && released.insert(id.to_owned()) {
                        turns.release_session(id).await;
                    }
                }
            }
            Ok(())
        })
    }
}

/// Claude's SDK when no Node runs the bridge: every call fails with what is missing, so Claude's
/// check shows it as the instance's status.
pub(crate) fn claude_sdk_without_node() -> Arc<dyn ClaudeSdk> {
    Arc::new(WithoutNode)
}

struct WithoutNode;

const WITHOUT_NODE: &str = "tern-server runs Claude Code through Node, which it did not find. Set TERN_NODE to Node 26.13.1, then restart tern.";

fn without_node<T: Send + 'static>() -> SdkAnswer<T> {
    Box::pin(async { Err(SdkError::Unavailable(WITHOUT_NODE.into())) })
}

impl ClaudeSdk for WithoutNode {
    fn start(&self, _: QueryStart, _: Arc<dyn QueryCallbacks>) -> SdkAnswer<Query> {
        without_node()
    }

    fn probe(&self, _: Probe) -> SdkAnswer {
        without_node()
    }

    fn settings(&self, _: Option<String>, _: Vec<String>) -> SdkAnswer {
        without_node()
    }

    fn history(&self, _: HistoryCall, _: HistoryTarget) -> SdkAnswer {
        without_node()
    }
}
