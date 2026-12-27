//! The files of an install: the checked download, the one executable in its archive, and the
//! permissions that keep a release read-only so agy's own updater cannot replace it in place.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha512};

use super::release::{Asset, Format, Releases, agent};
use crate::drivers::antigravity::installation::InstallError;

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(45 * 60);
pub(crate) const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
pub(crate) const MAX_EXECUTABLE_BYTES: u64 = 512 * 1024 * 1024;
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

fn new_file(path: &Path, mode: u32) -> std::io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)
}

#[cfg(unix)]
pub(crate) fn chmod(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// Windows keeps no Unix modes; a release there stays writable.
#[cfg(not(unix))]
pub(crate) fn chmod(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

fn download_failed() -> InstallError {
    InstallError::new(
        "download",
        "Could not download Antigravity from Google. Check the network connection and any proxy settings, then try again.",
    )
}

/// Downloads `asset` to `path`, checking its size and SHA-512 as it comes; `progress` hears the
/// bytes so far at most every 250 ms.
pub(crate) fn download(
    releases: &Releases,
    asset: &Asset,
    path: &Path,
    progress: &dyn Fn(u64),
) -> Result<(), InstallError> {
    let response = agent(releases, DOWNLOAD_TIMEOUT)
        .get(&asset.url)
        .call()
        .map_err(|_| download_failed())?;
    let mut reader = response.into_body().into_reader();
    let mut file = new_file(path, 0o600).map_err(|_| download_failed())?;
    let mut hash = Sha512::new();
    let mut received = 0u64;
    let mut reported = Instant::now();
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let read = reader.read(&mut buffer).map_err(|_| download_failed())?;
        if read == 0 {
            break;
        }
        received += read as u64;
        if received > MAX_DOWNLOAD_BYTES {
            return Err(InstallError::new(
                "download",
                "The Antigravity download exceeded its allowed size.",
            ));
        }
        hash.update(&buffer[..read]);
        file.write_all(&buffer[..read])
            .map_err(|_| download_failed())?;
        if reported.elapsed() >= PROGRESS_EVERY {
            reported = Instant::now();
            progress(received);
        }
    }
    file.sync_all().map_err(|_| download_failed())?;
    let digest: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if digest != asset.sha512 {
        return Err(InstallError::new(
            "download",
            "The Antigravity download failed its size or checksum check. Nothing was installed.",
        ));
    }
    Ok(())
}

/// Takes the executable out of the checked download at `archive` into `directory`: a copy, or
/// the archive's one regular entry, which must carry the executable's name.
pub(crate) fn extract(
    asset: &Asset,
    archive: &Path,
    directory: &Path,
) -> Result<PathBuf, InstallError> {
    let executable = directory.join(asset.executable_name);
    let failed = || InstallError::new("extract", "Could not extract the Antigravity executable.");
    match asset.format {
        Format::Executable => {
            std::fs::copy(archive, &executable).map_err(|_| failed())?;
        }
        Format::TarGz => {
            let one_entry = || {
                InstallError::new(
                    "extract",
                    "The Antigravity archive must contain one regular executable.",
                )
            };
            let file = File::open(archive).map_err(|_| failed())?;
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
            let mut entries = tar.entries().map_err(|_| failed())?.raw(true);
            let mut entry = entries
                .next()
                .ok_or_else(one_entry)?
                .map_err(|_| failed())?;
            let named = entry
                .path_bytes()
                .as_ref()
                .eq(asset.executable_name.as_bytes());
            if !named || !entry.header().entry_type().is_file() {
                return Err(one_entry());
            }
            let mut output = new_file(&executable, 0o700).map_err(|_| failed())?;
            let copied = std::io::copy(
                &mut (&mut entry).take(MAX_EXECUTABLE_BYTES + 1),
                &mut output,
            )
            .map_err(|_| failed())?;
            if copied > MAX_EXECUTABLE_BYTES {
                return Err(InstallError::new(
                    "extract",
                    "The Antigravity executable exceeded its size limit.",
                ));
            }
            if copied == 0 {
                return Err(failed());
            }
            drop(entry);
            if entries.next().is_some() {
                return Err(one_entry());
            }
        }
    }
    std::fs::remove_file(archive).map_err(|_| failed())?;
    chmod(&executable, 0o755).map_err(|_| failed())?;
    Ok(executable)
}

pub(crate) fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|info| info.file_type().is_symlink())
}

/// `isInsideDirectory`: `path` sits under `directory`, both as written and once real.
fn inside(path: &Path, directory: &Path) -> bool {
    let (Ok(path), Ok(directory)) = (
        tern_server_paths::canonicalize(path),
        tern_server_paths::canonicalize(directory),
    ) else {
        return false;
    };
    path.starts_with(&directory) && path != directory
}

/// `lockReleaseDirectory`: the executable, its record and their folder made read-only. `strict`
/// fails on any problem; otherwise the release stays as it is.
pub(crate) fn lock_release(
    versions: &Path,
    directory: &Path,
    executable: &Path,
    record: &Path,
    strict: bool,
) -> Result<(), InstallError> {
    if cfg!(windows) {
        return Ok(());
    }
    let apply = || {
        let linked = [versions, directory, executable, record]
            .into_iter()
            .any(is_symlink)
            || versions.parent().is_some_and(is_symlink);
        if linked
            || !inside(directory, versions)
            || !inside(executable, directory)
            || !inside(record, directory)
        {
            return Err(InstallError::new(
                "activate",
                "The managed Antigravity runtime contains an unexpected symbolic link. Reinstall it.",
            ));
        }
        let failed = |_| {
            InstallError::new(
                "activate",
                "Could not activate Antigravity. The previous runtime is unchanged. Check for locked files and try again.",
            )
        };
        chmod(executable, 0o555).map_err(failed)?;
        chmod(record, 0o400).map_err(failed)?;
        chmod(directory, 0o500).map_err(failed)
    };
    match apply() {
        Err(error) if strict => Err(error),
        _ => Ok(()),
    }
}

/// `unlockDirectoryTree`: folders under `managed` made writable again so they can be removed;
/// links are left alone.
pub(crate) fn unlock_tree(managed: &Path, directory: &Path) {
    if cfg!(windows) || is_symlink(directory) || !inside(directory, managed) {
        return;
    }
    if !directory.is_dir() {
        return;
    }
    let _ = chmod(directory, 0o700);
    for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        let path = entry.path();
        if !is_symlink(&path) && path.is_dir() {
            unlock_tree(managed, &path);
        }
    }
}

/// `removeReleaseDirectory`.
pub(crate) fn remove_tree(managed: &Path, directory: &Path) -> std::io::Result<()> {
    unlock_tree(managed, directory);
    match std::fs::remove_dir_all(directory) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Writes `contents` to a new file at `path` with `mode`.
pub(crate) fn write_new(path: &Path, contents: &[u8], mode: u32) -> std::io::Result<()> {
    let mut file = new_file(path, mode)?;
    file.write_all(contents)?;
    file.sync_all()
}

/// The space free for this user in `directory`'s file system, when the system tells it.
#[cfg(unix)]
pub(crate) fn free_bytes(directory: &Path) -> Option<u64> {
    let stats = rustix::fs::statvfs(directory).ok()?;
    Some(stats.f_bavail.saturating_mul(stats.f_frsize))
}

#[cfg(windows)]
pub(crate) fn free_bytes(directory: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    // Query the actual staging parent, including volume mount points and UNC paths.
    let mut path: Vec<_> = directory.as_os_str().encode_wide().collect();
    if path.is_empty() || path.contains(&0) {
        return None;
    }
    if !path.ends_with(&[b'\\' as u16]) {
        path.push(b'\\' as u16);
    }
    path.push(0);
    let mut available = 0;
    // SAFETY: The Win32 call borrows the terminated path and writes the caller's
    // quota-adjusted count to a live u64. Both optional totals may be null.
    #[allow(unsafe_code)]
    let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut available, null_mut(), null_mut()) };
    (ok != 0).then_some(available)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn free_bytes(_directory: &Path) -> Option<u64> {
    None
}
