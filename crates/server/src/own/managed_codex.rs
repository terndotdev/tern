//! Prepare an opt-in Rust Codex process with the private token helper. The
//! existing provider registry retains the setup, authorization and install lease.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde::Deserialize;
use serde_json::json;

mod credentials;
use tern_server_codex::installation::Lease;
use tern_server_codex::managed_home::ManagedHomes;
use tern_server_codex::managed_token::{self, Broker, Request, Token};
use tern_server_codex::{ManagedSpawn, PrepareManaged, ReleaseManaged};
use tern_server_provider::AdapterError;
use tokio::sync::OnceCell;

use super::{Own, bridge, codex_installation::NativeInstallation, environment};

pub(super) fn hooks(
    own: &Arc<Own>,
    bridge: &Arc<bridge::Bridge>,
    environment: &HashMap<String, String>,
    installer: Option<Arc<NativeInstallation>>,
) -> (PrepareManaged, ReleaseManaged) {
    let state_dir = std::path::absolute(own.state_dir()).unwrap_or_else(|_| own.state_dir());
    let home = environment
        .get("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let runtime = Arc::new(Runtime {
        bridge: bridge.clone(),
        homes: ManagedHomes::new(state_dir.clone(), home, own.cwd.clone()),
        state_dir,
        installer,
        program: own.server_program(),
        grants: Arc::new(Grants::new(credentials::Credentials::new(
            crate::store::secrets::dir(&own.state_dir()),
            {
                let bridge = bridge.clone();
                Arc::new(move |instance, profile| {
                    let bridge = bridge.clone();
                    Box::pin(async move {
                        bridge
                            .request(
                                "codex.renewManagedToken",
                                json!({
                                    "instanceId": instance,
                                    "profileKey": profile,
                                }),
                            )
                            .await
                            .map(|_| ())
                            .map_err(|_| managed_token::Error)
                    })
                })
            },
        ))),
        context: OnceCell::new(),
    });
    let prepare = runtime.clone();
    (
        Arc::new(move |instance, lease| {
            let runtime = prepare.clone();
            let (instance, lease) = (instance.to_owned(), lease.to_owned());
            Box::pin(async move { runtime.prepare(&instance, &lease).await })
        }),
        Arc::new(move |lease| runtime.release(lease)),
    )
}

struct Runtime {
    bridge: Arc<bridge::Bridge>,
    homes: ManagedHomes,
    state_dir: PathBuf,
    installer: Option<Arc<NativeInstallation>>,
    program: PathBuf,
    grants: Arc<Grants>,
    context: OnceCell<Context>,
}

struct Context {
    environment_id: String,
    broker: Broker,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Launch {
    command: String,
    version: String,
    source: String,
    profile_key: String,
    home_path: String,
    shadow_home_path: String,
}

struct Grants {
    live: Mutex<HashMap<String, Arc<Grant>>>,
    credentials: credentials::Credentials,
}

struct Grant {
    _installation: Option<Lease>,
    instance: String,
    profile_key: String,
}

impl Grants {
    fn new(credentials: credentials::Credentials) -> Self {
        Self {
            live: Mutex::default(),
            credentials,
        }
    }

    fn add(&self, lease: &str, grant: Grant) {
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(lease.to_owned(), Arc::new(grant));
    }

    fn remove(&self, lease: &str) {
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(lease);
    }

    async fn access(&self, request: Request) -> Result<Token, managed_token::Error> {
        let grant = self
            .live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .find(|grant| {
                grant.instance == request.instance_id()
                    && grant.profile_key == request.profile_key()
            })
            .cloned()
            .ok_or(managed_token::Error)?;
        let token = self.credentials.access(request).await?;
        if self
            .live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .any(|live| Arc::ptr_eq(live, &grant))
        {
            Ok(token)
        } else {
            Err(managed_token::Error)
        }
    }

    async fn listen(
        self: &Arc<Self>,
        temporary: &Path,
        environment_id: &str,
    ) -> Result<Broker, managed_token::Error> {
        let grants = self.clone();
        Broker::start(temporary, environment_id.to_owned(), move |request| {
            let grants = grants.clone();
            async move { grants.access(request).await }
        })
        .await
    }
}

impl Runtime {
    async fn context(&self) -> Result<&Context, AdapterError> {
        self.context
            .get_or_try_init(|| async {
                let state = self.state_dir.clone();
                let environment_id =
                    tokio::task::spawn_blocking(move || environment::environment_id(&state))
                        .await
                        .map_err(|_| failure())?
                        .map_err(|_| failure())?;
                let broker = match self
                    .grants
                    .listen(&std::env::temp_dir(), &environment_id)
                    .await
                {
                    Ok(broker) => broker,
                    Err(_) => self
                        .grants
                        .listen(Path::new("/tmp"), &environment_id)
                        .await
                        .map_err(|_| failure())?,
                };
                Ok(Context {
                    environment_id,
                    broker,
                })
            })
            .await
    }

    async fn prepare(&self, instance: &str, lease: &str) -> Result<ManagedSpawn, AdapterError> {
        let context = self.context().await?;
        // The provider authorizes the profile and prepares its executable lease.
        let value = self
            .bridge
            .request(
                "codex.prepareManagedLaunch",
                json!({"instanceId": instance, "leaseId": lease}),
            )
            .await?;
        let launch: Launch = serde_json::from_value(value).map_err(|_| failure())?;
        let process_lease = match &self.installer {
            Some(installer) if launch.source == "managed" => Some(
                installer
                    .lease(&launch.command, &launch.version)
                    .await
                    .map_err(AdapterError::Failed)?,
            ),
            _ => None,
        };
        let request = Request::new(
            instance.to_owned(),
            context.environment_id.clone(),
            launch.profile_key.clone(),
        )
        .map_err(|_| failure())?;
        let home = self
            .homes
            .prepare(instance, &launch.home_path, &launch.shadow_home_path)
            .await
            .map_err(|error| {
                AdapterError::Failed(bridge::RpcError::new(
                    bridge::RpcError::FAILED,
                    error.to_string(),
                ))
            })?;
        let args =
            managed_token::app_server_args(&self.program, context.broker.endpoint(), &request)
                .map_err(|_| failure())?;
        let home = home.into_os_string().into_string().map_err(|_| failure())?;
        self.grants.add(
            lease,
            Grant {
                _installation: process_lease,
                instance: instance.to_owned(),
                profile_key: launch.profile_key,
            },
        );
        Ok(ManagedSpawn {
            command: launch.command,
            args,
            home,
        })
    }

    fn release(&self, lease: String) {
        self.grants.remove(&lease);
        let bridge = self.bridge.clone();
        tokio::spawn(async move {
            if let Some(client) = bridge.running().await {
                let _ = client.notify("codex.releaseManagedRuntime", json!({"leaseId": lease}));
            }
        });
    }
}

fn failure() -> AdapterError {
    AdapterError::Failed(bridge::RpcError::new(
        bridge::RpcError::FAILED,
        "Managed Codex could not start. Check the installed version and ChatGPT sign-in in provider settings.",
    ))
}

#[cfg(test)]
mod tests;
