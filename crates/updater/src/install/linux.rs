//! Only the installed tern-desktop package can initiate an upgrade. The
//! unprivileged helper outlives the app and waits for its server. Polkit
//! authorizes a fixed command that stages and checks the bytes again in a
//! root-owned directory before apt or pacman ever opens them.

use std::fs;
use std::io::Read as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use super::{InstallError, Unavailable, tool};
use crate::{Asset, Release, Version, download_folder, running_version};

const APP: &str = "/usr/lib/tern-desktop/tern";
const QUERY: &str = include_str!("linux/query.sh");
const HANDOFF: &str = include_str!("linux/handoff.sh");
const UPGRADE: &str = include_str!("linux/upgrade.sh");
const RESULT: &str = "linux-install-result";

pub fn availability(executable: &Path) -> Result<PathBuf, Unavailable> {
    check_installation(executable, Path::new("/usr/bin/pkexec").is_file())
}

fn check_installation(executable: &Path, authorization: bool) -> Result<PathBuf, Unavailable> {
    if executable != Path::new(APP) {
        return Err(Unavailable::Platform);
    }
    if !authorization {
        return Err(Unavailable::Authorization);
    }
    Ok(executable.to_owned())
}

pub fn asset(bundle: &Path) -> Result<Asset, Unavailable> {
    if bundle != Path::new(APP) {
        return Err(Unavailable::Platform);
    }
    let current = running_version().ok_or(Unavailable::NotReleased)?;
    let mut command = shell(QUERY);
    command.env_clear().arg(current.to_string());
    let output =
        tool::run(&mut command, Duration::from_secs(15)).map_err(|_| Unavailable::Platform)?;
    match (output.status.success(), output.stdout.as_slice()) {
        (true, b"deb\n") => Ok(Asset::Deb),
        (true, b"arch\n") => Ok(Asset::Arch),
        _ => Err(Unavailable::Platform),
    }
}

fn shell(script: &str) -> Command {
    let mut command = Command::new("/usr/bin/bash");
    // Ignore startup files, inherited functions and BASH_ENV. Data only
    // ever appears as positional arguments, never as part of the script.
    command.args(["--noprofile", "--norc", "-p", "-c", script, "tern-update"]);
    command
}

fn manager(release: &Release, current: Version) -> Result<&'static str, InstallError> {
    if release.version <= current
        || release.sha256.len() != 64
        || !release.sha256.bytes().all(|c| c.is_ascii_hexdigit())
        || !(1..=1024 * 1024 * 1024).contains(&release.size)
    {
        return Err(InstallError::Changed);
    }
    match release.asset {
        Asset::Deb => Ok("deb"),
        Asset::Arch => Ok("arch"),
        _ => Err(InstallError::Unavailable),
    }
}

/// Called in the same UI turn as quit. Only launch the waiting helper here.
/// All package I/O, including rechecking the download, runs in that helper.
pub fn install(archive: &Path, release: &Release, bundle: &Path) -> Result<(), InstallError> {
    let folder = download_folder().ok_or(InstallError::Unavailable)?;
    let current = running_version().ok_or(InstallError::Unavailable)?;
    let format = manager(release, current)?;
    if bundle != Path::new(APP)
        || archive != folder.join(release.asset.cached_name(release.version))
    {
        return Err(InstallError::Unavailable);
    }
    shell(HANDOFF)
        .arg(std::process::id().to_string())
        .arg(archive)
        .arg(folder.join(RESULT))
        .arg(format)
        .arg(current.to_string())
        .arg(release.version.to_string())
        .arg(&release.sha256)
        .arg(release.size.to_string())
        .arg(QUERY)
        .arg(UPGRADE)
        .current_dir("/")
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| InstallError::Installer)?;
    Ok(())
}

/// The result is informational only. No path, command or version to
/// install comes from disk. The package database and both owners have
/// already been checked against the running version by `asset`.
pub fn outcome(bundle: &Path) -> Option<Result<Version, InstallError>> {
    if bundle != Path::new(APP) {
        return None;
    }
    read_result(&download_folder()?.join(RESULT), running_version()?)
}

fn read_result(path: &Path, running: Version) -> Option<Result<Version, InstallError>> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() {
        return Some(Err(InstallError::Unconfirmed));
    }
    let mut message = String::new();
    let read = fs::File::open(path).and_then(|file| file.take(128).read_to_string(&mut message));
    if fs::remove_file(path).is_err() || read.is_err() || metadata.len() >= 128 {
        return Some(Err(InstallError::Unconfirmed));
    }
    Some(match message.trim_end() {
        "authorization" => Err(InstallError::Authorization),
        "cancelled" => Err(InstallError::Cancelled),
        "busy" => Err(InstallError::Busy),
        "changed" => Err(InstallError::Changed),
        "failed" => Err(InstallError::Package),
        "timeout" => Err(InstallError::TimedOut),
        value if value.strip_prefix("installed ").and_then(Version::parse) == Some(running) => {
            Ok(running)
        }
        _ => Err(InstallError::Unconfirmed),
    })
}

#[cfg(test)]
mod tests;
