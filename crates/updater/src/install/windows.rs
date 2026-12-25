//! Inno Setup cannot replace a running tern.exe. After the app has saved and
//! agreed to quit, a separate Windows PowerShell process waits for it, checks
//! the signed download again, runs Setup and opens tern. The only information
//! the next launch accepts from disk is the result, never an install request.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::InstallError;
use crate::{Asset, Release, Version};

#[cfg(all(windows, target_arch = "x86_64"))]
mod native;
#[cfg(all(windows, target_arch = "x86_64"))]
pub use native::{asset, availability, install, outcome};

const RESULT: &str = "windows-setup.result";

fn installed_folder(local: &Path, executable: &Path) -> Option<PathBuf> {
    let folder = local.join("Programs").join("tern");
    (local.is_absolute() && executable == folder.join("tern.exe")).then_some(folder)
}

// Arguments to the helper are data, passed separately from the embedded
// program. Refuse another package, cache entry, or version before quitting.
fn validate(
    archive: &Path,
    downloads: &Path,
    release: &Release,
    running: Version,
) -> Result<(), InstallError> {
    if release.asset != Asset::Windows || release.version <= running {
        return Err(InstallError::Unavailable);
    }
    if archive != downloads.join(Asset::Windows.cached_name(release.version))
        || release.size == 0
        || release.sha256.len() != 64
        || !release.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(InstallError::Changed);
    }
    Ok(())
}

// Reserve the result before starting the helper. Its stdout is this exact
// handle. A crashed helper leaves an empty record, never a success.
fn reserve(downloads: &Path) -> Result<File, InstallError> {
    File::create_new(downloads.join(RESULT)).map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => InstallError::Busy,
        _ => InstallError::Installer,
    })
}

fn consume(downloads: &Path, running: Version) -> Option<Result<Version, InstallError>> {
    let path = downloads.join(RESULT);
    let mut result = String::new();
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Ok(meta) if meta.is_file() => {}
        _ => return Some(Err(InstallError::Unconfirmed)),
    }
    let read = File::open(&path).and_then(|file| file.take(129).read_to_string(&mut result));
    if fs::remove_file(path).is_err() || read.is_err() {
        return Some(Err(InstallError::Unconfirmed));
    }
    Some(match result.as_str() {
        "changed" => Err(InstallError::Changed),
        "cancelled" => Err(InstallError::Cancelled),
        "busy" => Err(InstallError::Busy),
        "incomplete" => Err(InstallError::Incomplete),
        "timeout" => Err(InstallError::TimedOut),
        "failed" => Err(InstallError::Installer),
        text if text.strip_prefix("installed ").and_then(Version::parse) == Some(running) => {
            Ok(running)
        }
        _ => Err(InstallError::Unconfirmed),
    })
}

#[cfg(test)]
mod tests;
