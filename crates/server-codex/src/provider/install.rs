//! Which Codex a managed instance runs (`resolve` and `acquire` of `CodexInstallation`, as the
//! bridge's `codexInstallation.ts` put them over Rust's installer): a supported Codex on `PATH`
//! first, else tern's own install when the manifest supports its version.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::sync::OnceCell;

use crate::installation::{Executable, Installer, Lease, LocalCodex, Target};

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
    /// The installs under `base_dir`, with `environment`'s `PATH` searched for a local Codex.
    pub fn new(
        base_dir: &Path,
        environment: &HashMap<String, String>,
        supported: Supported,
    ) -> Self {
        Self {
            local: LocalCodex::new(base_dir, environment),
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
