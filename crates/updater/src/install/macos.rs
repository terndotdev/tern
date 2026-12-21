//! Unpacking, checking and starting the app with macOS's own tools: `ditto`,
//! `PlistBuddy`, `codesign` and `open`.

use std::fs;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{
    InstallError, Unavailable, bundle_of, requirement, staging_beside, swap, writable_beside,
};
use crate::fetch::file_digest;
use crate::release::Release;

/// The bundle tern runs from, when it can update itself there.
pub fn availability(executable: &Path) -> Result<PathBuf, Unavailable> {
    let bundle = bundle_of(executable).ok_or(Unavailable::NotBundled)?;
    if !signed_by_tern(&bundle, false) {
        return Err(Unavailable::NotReleased);
    }
    if !writable_beside(&bundle) {
        let folder = bundle.parent().unwrap_or(&bundle).to_owned();
        return Err(Unavailable::ReadOnly(folder));
    }
    Ok(bundle)
}

/// Whether `app` is signed with tern's Developer ID and unchanged since.
fn signed_by_tern(app: &Path, deep: bool) -> bool {
    let mut command = Command::new("/usr/bin/codesign");
    command.arg("--verify");
    if deep {
        command.arg("--deep");
    }
    command
        .arg("--strict")
        .arg("-R")
        .arg(format!("={}", requirement()))
        .arg(app)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Unpacks `archive` beside `bundle`, checks the app in it and puts it in
/// place of `bundle`. Returns the folder that now holds the old app, which
/// `relaunch` removes once tern has quit.
pub fn install(archive: &Path, release: &Release, bundle: &Path) -> Result<PathBuf, InstallError> {
    // The archive was checked when it was downloaded; it is read again here
    // in case it changed on disk since.
    if file_digest(archive).ok().as_deref() != Some(release.sha256.as_str()) {
        return Err(InstallError::Changed);
    }
    let staging = staging_beside(bundle).map_err(|error| InstallError::Replace {
        path: bundle.to_owned(),
        message: error.to_string(),
    })?;
    let result = unpack_and_swap(archive, release, bundle, &staging);
    match result {
        // The archive is not needed once its app is in place.
        Ok(()) => {
            let _ = fs::remove_file(archive);
            Ok(staging)
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            Err(error)
        }
    }
}

fn unpack_and_swap(
    archive: &Path,
    release: &Release,
    bundle: &Path,
    staging: &Path,
) -> Result<(), InstallError> {
    let app = unpack(archive, staging)?;
    let found = bundle_version(&app);
    if found.as_deref() != Some(release.version.to_string().as_str()) {
        return Err(InstallError::Version {
            expected: release.version,
            found: found.unwrap_or_default(),
        });
    }
    if !signed_by_tern(&app, true) {
        return Err(InstallError::Signature);
    }
    swap(bundle, &app, staging)
}

/// Unpacks the archive into `staging` without a quarantine attribute and
/// returns its one `tern.app`.
pub(crate) fn unpack(archive: &Path, staging: &Path) -> Result<PathBuf, InstallError> {
    let unpacked = staging.join("unpacked");
    let output = Command::new("/usr/bin/ditto")
        .args(["-x", "-k", "--noqtn"])
        .arg(archive)
        .arg(&unpacked)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| InstallError::Unpack(error.to_string()))?;
    if !output.status.success() {
        return Err(InstallError::Unpack(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    let entries = fs::read_dir(&unpacked)
        .map_err(|error| InstallError::Unpack(error.to_string()))?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| InstallError::Unpack(error.to_string()))?;
    let app = unpacked.join("tern.app");
    let alone = entries.len() == 1 && entries[0] == "tern.app";
    let is_folder = fs::symlink_metadata(&app).is_ok_and(|metadata| metadata.is_dir());
    if !alone || !is_folder {
        return Err(InstallError::Contents);
    }
    Ok(app)
}

/// The version an app's Info.plist gives.
pub(crate) fn bundle_version(app: &Path) -> Option<String> {
    let output = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleShortVersionString"])
        .arg(app.join("Contents/Info.plist"))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Starts a helper that waits for this tern to quit, removes `leftover`
/// (the folder with the old app) and opens `bundle`. The helper runs in a
/// process group of its own, so it outlives tern. The caller quits tern
/// after this returns.
pub fn relaunch(bundle: &Path, leftover: &Path) -> Result<(), InstallError> {
    const SCRIPT: &str = "while /bin/kill -0 \"$1\" 2>/dev/null; do /bin/sleep 0.2; done; \
                          /bin/rm -rf -- \"$3\"; exec /usr/bin/open \"$2\"";
    Command::new("/bin/sh")
        .arg("-c")
        .arg(SCRIPT)
        .arg("tern-relaunch")
        .arg(std::process::id().to_string())
        .arg(bundle)
        .arg(leftover)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map(drop)
        .map_err(|error| InstallError::Relaunch(error.to_string()))
}
