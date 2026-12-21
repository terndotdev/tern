//! The macOS in-app updater (docs/release.md, "The update archive"): it asks
//! GitHub Releases for the latest release, trusts it only when the release
//! key signed its checksum list, downloads the archive and checks it against
//! that list, then unpacks it, checks the app's Developer ID signature and
//! version, and renames it into place of the running app before starting
//! it again. GPUI-free; the app drives it and `tern-updater-view` draws it.

pub mod fetch;
pub mod install;
pub mod openpgp;
pub mod release;
pub mod state;

pub use fetch::{Check, CheckError, DownloadError, FetchError, Http, Web, download_folder};
pub use install::{InstallError, Unavailable};
pub use release::{Release, ReleaseError, Version};
pub use state::{Action, CHECK_INTERVAL, Failure, Phase};

/// The version of this build, which every crate of the workspace shares.
pub fn running_version() -> Option<Version> {
    Version::parse(env!("CARGO_PKG_VERSION"))
}
