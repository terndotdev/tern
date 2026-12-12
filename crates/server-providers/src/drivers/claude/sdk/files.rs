//! The files of an SDK install: the tarball downloaded and checked against the pin, and the
//! package unpacked from it with nothing but plain files and folders under `package/`.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha512};
use tern_server_claude::sdk::{PACKAGE, Pin};

use crate::install::InstallError;

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// The tarball is a few megabytes; anything near this is not the SDK.
pub(super) const MAX_DOWNLOAD_BYTES: u64 = 64 * 1024 * 1024;
/// What the unpacked package may take on disk, and how many entries it may have.
pub(super) const MAX_UNPACKED_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ENTRIES: usize = 2_000;
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

/// Where the tarball comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registry {
    /// The registry's base address, such as `https://registry.npmjs.org`.
    pub url: String,
    pub https_only: bool,
}

impl Registry {
    pub fn npm() -> Self {
        Self {
            url: "https://registry.npmjs.org".into(),
            https_only: true,
        }
    }
}

fn error(operation: &str, detail: impl Into<String>) -> InstallError {
    InstallError {
        operation: operation.into(),
        detail: detail.into(),
    }
}

fn cancelled() -> InstallError {
    error("cancel", "")
}

/// Whether `error` is the cancellation [`download`] and [`unpack`] stop with.
pub(super) fn is_cancelled(error: &InstallError) -> bool {
    error.operation == "cancel" && error.detail.is_empty()
}

/// Words for a file the install could not write.
pub(super) fn write_failed(operation: &str, folder: &Path, cause: &std::io::Error) -> InstallError {
    let full = cause.kind() == std::io::ErrorKind::StorageFull
        || cause.kind() == std::io::ErrorKind::QuotaExceeded;
    if full {
        error(
            operation,
            "There is not enough free disk space to install the Claude Agent SDK. Free some space, then try again.",
        )
    } else {
        error(
            operation,
            format!(
                "tern could not write the Claude Agent SDK into {}. Check that the folder can be written to, then try again.",
                folder.display()
            ),
        )
    }
}

fn agent(registry: &Registry) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(registry.https_only)
        .max_redirects(5)
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Downloads the pinned tarball to `path` (a new file), checking its size as it comes and its
/// SHA-512 at the end; `progress` hears the bytes so far and the total, at most every 250 ms.
/// Stops when `cancel` is set.
pub(super) fn download(
    registry: &Registry,
    pin: &Pin,
    path: &Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64, Option<u64>),
) -> Result<(), InstallError> {
    let unreachable = || {
        error(
            "download",
            "Could not download the Claude Agent SDK from the npm registry. Check the network connection and any proxy settings, then try again.",
        )
    };
    let url = pin.tarball_url(&registry.url);
    let response = agent(registry)
        .get(&url)
        .call()
        .map_err(|_| unreachable())?;
    let status = response.status();
    if !status.is_success() {
        return Err(error(
            "download",
            format!(
                "The npm registry answered HTTP {} for {PACKAGE} {}. Try again later.",
                status.as_u16(),
                pin.version
            ),
        ));
    }
    let total = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|total| *total > 0);
    let too_large = || {
        error(
            "download",
            "The Claude Agent SDK download was larger than the SDK can be, so it was stopped. Nothing was installed.",
        )
    };
    if total.is_some_and(|total| total > MAX_DOWNLOAD_BYTES) {
        return Err(too_large());
    }
    let folder = path.parent().unwrap_or(path);
    let mut file = new_file(path).map_err(|cause| write_failed("download", folder, &cause))?;
    let mut reader = response.into_body().into_reader();
    let mut hash = Sha512::new();
    let mut received = 0u64;
    let mut reported = Instant::now();
    let mut buffer = vec![0; 128 * 1024];
    progress(0, total);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        let read = reader.read(&mut buffer).map_err(|_| unreachable())?;
        if read == 0 {
            break;
        }
        received += read as u64;
        if received > MAX_DOWNLOAD_BYTES {
            return Err(too_large());
        }
        hash.update(&buffer[..read]);
        file.write_all(&buffer[..read])
            .map_err(|cause| write_failed("download", folder, &cause))?;
        if reported.elapsed() >= PROGRESS_EVERY {
            reported = Instant::now();
            progress(received, total);
        }
    }
    file.sync_all()
        .map_err(|cause| write_failed("download", folder, &cause))?;
    progress(received, total);
    if hash.finalize().as_slice() != pin.sha512.as_slice() {
        return Err(error(
            "verify",
            "The Claude Agent SDK download did not match the checksum tern expects, so nothing was installed. Try again; if it keeps happening, the download is being changed on the way.",
        ));
    }
    Ok(())
}

fn new_file(path: &Path) -> std::io::Result<File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// The path an entry unpacks to under `package/`, or `None` for a path that would land
/// anywhere else.
fn inside_package(path: &Path) -> Option<PathBuf> {
    let mut components = path.components();
    if components.next() != Some(Component::Normal("package".as_ref())) {
        return None;
    }
    let mut relative = PathBuf::new();
    for component in components {
        match component {
            Component::Normal(part) => relative.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(relative)
}

/// Unpacks the checked tarball at `archive` into `folder` (an empty folder): every entry must
/// be a plain file or folder under `package/`. Stops when `cancel` is set.
pub(super) fn unpack(
    archive: &Path,
    folder: &Path,
    cancel: &AtomicBool,
) -> Result<(), InstallError> {
    let damaged = || {
        error(
            "extract",
            "The Claude Agent SDK archive could not be read, so nothing was installed. Try again.",
        )
    };
    let refused = |name: &str| {
        error(
            "extract",
            format!(
                "The Claude Agent SDK archive held an entry tern does not install ({name}), so nothing was installed."
            ),
        )
    };
    let file = File::open(archive).map_err(|_| damaged())?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut unpacked = 0u64;
    for (count, entry) in tar.entries().map_err(|_| damaged())?.enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        if count >= MAX_ENTRIES {
            return Err(error(
                "extract",
                "The Claude Agent SDK archive held more files than the SDK has, so nothing was installed.",
            ));
        }
        let mut entry = entry.map_err(|_| damaged())?;
        let raw = entry.path().map_err(|_| damaged())?.into_owned();
        let name = raw.display().to_string();
        let relative = inside_package(&raw).ok_or_else(|| refused(&name))?;
        let target = folder.join(&relative);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            std::fs::create_dir_all(&target)
                .map_err(|cause| write_failed("extract", folder, &cause))?;
            continue;
        }
        if !kind.is_file() || relative.as_os_str().is_empty() {
            return Err(refused(&name));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|cause| write_failed("extract", folder, &cause))?;
        }
        let mut output = new_file(&target).map_err(|cause| {
            if cause.kind() == std::io::ErrorKind::AlreadyExists {
                refused(&name)
            } else {
                write_failed("extract", folder, &cause)
            }
        })?;
        let left = MAX_UNPACKED_BYTES - unpacked;
        let copied = std::io::copy(&mut (&mut entry).take(left + 1), &mut output)
            .map_err(|cause| write_failed("extract", folder, &cause))?;
        unpacked += copied;
        if unpacked > MAX_UNPACKED_BYTES {
            return Err(error(
                "extract",
                "The Claude Agent SDK archive unpacked larger than the SDK can be, so nothing was installed.",
            ));
        }
    }
    Ok(())
}
