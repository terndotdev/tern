//! Checks the release key's signature and the downloaded file's digest
//! before handing it to the installer for this copy of tern. GPUI-free.

pub mod fetch;
pub mod install;
pub mod openpgp;
pub mod release;
pub mod state;

pub use fetch::{Check, CheckError, DownloadError, FetchError, Http, Web, download_folder};
pub use install::{InstallError, Unavailable};
pub use release::{Asset, Release, ReleaseError, Version};
pub use state::{Action, CHECK_INTERVAL, Failure, Phase};

/// The version of this build, which every crate of the workspace shares.
pub fn running_version() -> Option<Version> {
    Version::parse(env!("CARGO_PKG_VERSION"))
}
