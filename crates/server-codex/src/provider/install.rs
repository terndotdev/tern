//! Which Codex a managed instance runs (`resolve` and `acquire` of `CodexInstallation`, as the
//! bridge's `codexInstallation.ts` put them over Rust's installer): a supported Codex on `PATH`
//! first, else tern's own install when the manifest supports its version. [`view`] is the
//! installation's state as the registry shows it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::installation::{Executable, InstallOffer, Installer, Lease, LocalCodex, Target};

/// Whether an operation is under way, which the state shows as it is.
pub fn running(state: &Value) -> bool {
    matches!(
        state["phase"].as_str(),
        Some("downloading" | "extracting" | "verifying")
    )
}

/// `localState`: a supported Codex on `PATH` shown as the installed one.
pub fn local_state(mut state: Value, executable: &Executable) -> Value {
    state["operationId"] = Value::Null;
    state["phase"] = json!("succeeded");
    state["downloadedBytes"] = json!(0);
    state["totalBytes"] = Value::Null;
    state["version"] = json!(executable.version);
    state["installedVersion"] = json!(executable.version);
    state["executablePath"] = json!(executable.path);
    state["source"] = json!("local");
    state["message"] = Value::Null;
    state
}

fn newer(left: &str, right: &str) -> bool {
    match (semver::Version::parse(left), semver::Version::parse(right)) {
        (Ok(left), Ok(right)) => left > right,
        _ => false,
    }
}

/// `stateFor`: the installer's `state` with the version the person would get. A running
/// operation shows as it is; a supported local Codex as installed; tern's install as current
/// while no supported offer is newer; otherwise the first supported offer, or none.
pub fn view(
    mut state: Value,
    offers: &[InstallOffer],
    local: Option<&Executable>,
    supported: &dyn Fn(&str) -> bool,
) -> Value {
    if running(&state) {
        return state;
    }
    if let Some(local) = local {
        return local_state(state, local);
    }
    let offer = offers.iter().find(|offer| supported(&offer.version));
    if let Some(installed) = state["installedVersion"]
        .as_str()
        .filter(|installed| supported(installed))
        .map(str::to_owned)
        && offer.is_none_or(|offer| !newer(&offer.version, &installed))
    {
        state["version"] = json!(installed);
        state["totalBytes"] = Value::Null;
        return state;
    }
    state["version"] = json!(offer.map(|offer| offer.version.clone()));
    state["totalBytes"] = json!(offer.and_then(|offer| offer.total_bytes));
    state
}

/// Whether this server supports Codex at a version, by the model manifest now.
pub type Supported = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Where a managed instance's Codex comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The user's own, on `PATH`.
    Local,
    /// tern's install in `<base>/tools/codex`.
    Managed,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Managed => "managed",
        }
    }
}

/// The executable a managed run uses, and the lease that keeps tern's install in place while it
/// runs (none for a local Codex).
pub struct Acquired {
    pub executable: Executable,
    pub source: Source,
    pub lease: Option<Lease>,
}

pub struct Installs {
    base_dir: PathBuf,
    target: Option<Target>,
    installer: OnceCell<Arc<Installer>>,
    local: LocalCodex,
    supported: Supported,
}

/// `CodexInstallation.resolve`'s refusals (upstream's, with tern's name).
const NOT_INSTALLED: &str = "Codex is not installed in tern. Install it to continue.";
const UPDATE_MANAGED: &str = "Update the managed Codex installation to continue.";

impl Installs {
    /// The installs under `base_dir`, with `environment`'s `PATH` searched for a local Codex, which
    /// gets `local_timeout` to say what it is.
    pub fn new(
        base_dir: &Path,
        environment: &HashMap<String, String>,
        supported: Supported,
        local_timeout: Duration,
    ) -> Self {
        Self {
            local: LocalCodex::new(base_dir, environment, local_timeout),
            base_dir: base_dir.to_owned(),
            target: Target::current(),
            installer: OnceCell::new(),
            supported,
        }
    }

    /// tern's installer, loaded once; none on a platform OpenAI publishes no Codex for.
    pub async fn installer(&self) -> Option<&Arc<Installer>> {
        let target = self.target?;
        Some(
            self.installer
                .get_or_init(|| Installer::load(&self.base_dir, target))
                .await,
        )
    }

    /// tern's installer, when it was loaded already.
    pub fn loaded(&self) -> Option<&Arc<Installer>> {
        self.installer.get()
    }

    pub fn supported(&self, version: &str) -> bool {
        (self.supported)(version)
    }

    /// A supported Codex on `PATH`.
    pub async fn local(&self) -> Option<Executable> {
        let supported = self.supported.clone();
        self.local.resolve(move |version| supported(version)).await
    }

    /// `resolve`: the executable a managed run would use now, or why there is none.
    pub async fn resolve(&self) -> Result<(Executable, Source), String> {
        if let Some(local) = self.local().await {
            return Ok((local, Source::Local));
        }
        let managed = match self.installer().await {
            Some(installer) => installer.active(),
            None => None,
        };
        match managed {
            Some(executable) if self.supported(&executable.version) => {
                Ok((executable, Source::Managed))
            }
            Some(_) => Err(UPDATE_MANAGED.into()),
            None => Err(NOT_INSTALLED.into()),
        }
    }

    /// `acquire`: [`Installs::resolve`], with tern's install leased for the run.
    pub async fn acquire(&self) -> Result<Acquired, String> {
        let (executable, source) = self.resolve().await?;
        if source == Source::Local {
            return Ok(Acquired {
                executable,
                source,
                lease: None,
            });
        }
        let installer = self
            .installer()
            .await
            .ok_or_else(|| NOT_INSTALLED.to_owned())?;
        let lease = installer
            .acquire()
            .await
            .map_err(|error| error.to_string())?;
        // The install changed between the look and the lease.
        if lease.executable != executable || !self.supported(&lease.executable.version) {
            return Err(crate::installation::Error::OfferChanged.to_string());
        }
        Ok(Acquired {
            executable: lease.executable.clone(),
            source,
            lease: Some(lease),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(version: &str) -> InstallOffer {
        InstallOffer {
            version: version.into(),
            total_bytes: Some(10),
        }
    }

    #[test]
    fn the_state_offers_the_newest_version_this_server_supports() {
        let idle = json!({ "phase": "idle", "installedVersion": "0.166.0", "version": "0.170.0",
                           "totalBytes": 10, "source": "managed" });
        let up_to_0_166 = |version: &str| version <= "0.166.0";
        let shown = view(
            idle.clone(),
            &[offer("0.170.0"), offer("0.166.0")],
            None,
            &up_to_0_166,
        );
        assert_eq!(shown["version"], "0.166.0");
        assert_eq!(shown["totalBytes"], Value::Null);

        let any = |_: &str| true;
        let shown = view(idle.clone(), &[offer("0.170.0")], None, &any);
        assert_eq!(shown["version"], "0.170.0");
        assert_eq!(shown["totalBytes"], 10);

        let none = |_: &str| false;
        assert_eq!(
            view(idle.clone(), &[offer("0.170.0")], None, &none)["version"],
            Value::Null
        );

        let local = Executable {
            path: "/usr/local/bin/codex".into(),
            version: "0.168.0".into(),
        };
        let shown = view(idle, &[], Some(&local), &any);
        assert_eq!(shown["source"], "local");
        assert_eq!(shown["installedVersion"], "0.168.0");
        assert_eq!(shown["phase"], "succeeded");

        let running = json!({ "phase": "downloading", "version": "0.170.0" });
        assert_eq!(view(running.clone(), &[], Some(&local), &any), running);
    }
}
