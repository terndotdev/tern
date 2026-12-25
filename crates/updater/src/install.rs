//! Putting a downloaded release in place of the running app, and starting
//! it. Unpacking and checking the app need macOS's own tools, so they are in
//! the platform module; renaming the new app into place is the same
//! everywhere.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::release::Version;

/// The bundle identifier `scripts/bundle-macos.sh` writes.
pub const BUNDLE_ID: &str = "io.github.opficdev.tern";
/// The Team ID of tern's Developer ID certificate, which
/// `.github/release-platforms.json` pins.
pub const TEAM_ID: &str = "4CPC6N38WA";

/// The code signing requirement a release's app must meet: tern's bundle
/// identifier, Apple's Developer ID chain and tern's Team ID, as the `curl`
/// installer asks.
pub fn requirement() -> String {
    format!(
        "identifier \"{BUNDLE_ID}\" and anchor apple generic and certificate leaf[subject.OU] = \"{TEAM_ID}\""
    )
}

/// Why this copy of tern cannot update itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// This installation must update through its original source.
    Platform,
    /// No system authorization prompt is available.
    Authorization,
    /// tern is not running from an app bundle, as under `cargo run`.
    NotBundled,
    /// The app is not signed with tern's Developer ID, as a local build is.
    NotReleased,
    /// The app's signature could not be read, such as when `codesign` did not
    /// finish. The next launch tries again.
    Unchecked(String),
    /// tern cannot write the folder the app is in, such as a disk image or
    /// a folder macOS moved the app to before it opened.
    ReadOnly(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InstallError {
    #[error("could not obtain authorization from the system")]
    Authorization,
    #[error("authorization or installation was cancelled")]
    Cancelled,
    #[error("tern or its server is still running")]
    Busy,
    #[error("the package manager could not complete the upgrade")]
    Package,
    #[error("the installer failed")]
    Installer,
    #[error("the installation could not be confirmed")]
    Unconfirmed,
    #[error("setup did not complete shortcut registration")]
    Incomplete,
    #[error("the installer did not finish in time")]
    TimedOut,
    #[error("there are unsaved changes")]
    Unsaved,
    #[error("the downloaded update changed on disk since it was checked")]
    Changed,
    #[error("could not unpack the update: {0}")]
    Unpack(String),
    #[error("the update does not hold tern.app alone")]
    Contents,
    #[error("the update is tern {found}, not {expected}")]
    Version { expected: Version, found: String },
    #[error("the update is not signed with tern's Developer ID")]
    Signature,
    /// A tool that checks the update did not answer, which says nothing
    /// about the update itself.
    #[error("could not check the update: {0}")]
    Unchecked(String),
    #[error("could not put the update in place of {path}: {message}")]
    Replace { path: PathBuf, message: String },
    #[error("could not start tern again: {0}")]
    Relaunch(String),
    #[error("updating is not available here")]
    Unavailable,
}

/// The app bundle tern runs from: `<bundle>/Contents/MacOS/tern`.
pub fn bundle_of(executable: &Path) -> Option<PathBuf> {
    let macos = executable.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let named = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app";
    named.then(|| bundle.to_owned())
}

/// Whether tern can create files beside `bundle`, by making and removing a
/// folder there.
pub fn writable_beside(bundle: &Path) -> bool {
    let Some(parent) = bundle.parent() else {
        return false;
    };
    let probe = parent.join(format!(".tern-update-probe-{}", std::process::id()));
    match fs::create_dir(&probe) {
        Ok(()) => fs::remove_dir(&probe).is_ok(),
        Err(_) => false,
    }
}

/// A new folder beside `bundle`, on the same volume, so the new app can be
/// renamed into place.
pub fn staging_beside(bundle: &Path) -> io::Result<PathBuf> {
    let parent = bundle
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the app has no folder"))?;
    for attempt in 0..100u32 {
        let path = parent.join(format!(".tern-update-{}-{attempt}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free name for the update folder",
    ))
}

/// Moves the installed app into `staging` and `new_app` into its place. If
/// the second rename fails, the installed app goes back, so `bundle` is
/// never left without an app. The old app stays in `staging` until tern has
/// quit and `staging` is removed.
pub fn swap(bundle: &Path, new_app: &Path, staging: &Path) -> Result<(), InstallError> {
    let replace = |error: io::Error| InstallError::Replace {
        path: bundle.to_owned(),
        message: error.to_string(),
    };
    let previous = staging.join("previous.app");
    fs::rename(bundle, &previous).map_err(replace)?;
    if let Err(error) = fs::rename(new_app, bundle) {
        return match fs::rename(&previous, bundle) {
            Ok(()) => Err(replace(error)),
            Err(back) => Err(InstallError::Replace {
                path: bundle.to_owned(),
                message: format!(
                    "{error}; the installed app could not be put back ({back}) and is at {}",
                    previous.display()
                ),
            }),
        };
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(
    target_os = "macos",
    all(any(windows, target_os = "linux"), target_arch = "x86_64")
))]
mod tool;
#[cfg(target_os = "macos")]
pub use macos::{asset, availability, install, outcome, relaunch, start};

#[cfg(not(any(
    target_os = "macos",
    all(any(windows, target_os = "linux"), target_arch = "x86_64")
)))]
mod other;
#[cfg(not(any(
    target_os = "macos",
    all(any(windows, target_os = "linux"), target_arch = "x86_64")
)))]
pub use other::{asset, availability, install as start, outcome};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use linux::{asset, availability, install as start, outcome};

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
mod windows;
#[cfg(all(windows, target_arch = "x86_64"))]
pub use windows::{asset, availability, install as start, outcome};

#[cfg(test)]
mod tests;
