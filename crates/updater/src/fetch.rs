//! Asking GitHub Releases for the latest release and downloading its
//! archive. The latest release's manifest only says which tag to read; every
//! file tern trusts comes from that one tag, so a release published in
//! between cannot mix two versions.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::openpgp::PublicKey;
use crate::release::{
    self, Asset, CHECKSUMS, MANIFEST, Release, ReleaseError, SIGNATURE, Signed, Version,
};

/// Where tern's releases are.
pub const RELEASES: &str = "https://github.com/terndotdev/tern/releases";

/// The most a small release file may hold, so a wrong answer cannot fill
/// memory.
const SMALL_FILE_LIMIT: u64 = 64 * 1024;

/// The longest a small release file may take, redirects included, so an
/// answer that trickles in cannot hold a check. The archive has its own, longer deadline.
const SMALL_FILE_TIME: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    /// The request did not get an answer: offline, a timeout, TLS.
    #[error("could not reach GitHub: {0}")]
    Unreachable(String),
    /// GitHub answered with an error, such as 404 for a release without the
    /// file.
    #[error("GitHub answered {status} for {url}")]
    Status { status: u16, url: String },
    #[error("{0} is larger than expected")]
    TooLarge(String),
    #[error("could not write the download: {0}")]
    Disk(String),
}

/// The update check's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    /// The latest release is this one or older.
    UpToDate {
        latest: Version,
    },
    Available(Release),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CheckError {
    #[error(transparent)]
    Fetch(#[from] FetchError),
    #[error(transparent)]
    Release(#[from] ReleaseError),
}

/// What the updater asks of the network. `Web` is GitHub over HTTPS; the
/// tests use a fake.
pub trait Http: Send + Sync {
    /// The whole body of `url`, refused when it is longer than `limit`.
    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>, FetchError>;
    /// Streams `url` into `sink`, reporting the bytes received so far.
    fn download(
        &self,
        url: &str,
        limit: u64,
        sink: &mut dyn Write,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), FetchError>;
}

/// GitHub Releases over HTTPS, redirects included, as `curl --proto =https`
/// would fetch them.
pub struct Web {
    agent: ureq::Agent,
}

impl Web {
    pub fn new(user_agent: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .http_status_as_error(false)
            .user_agent(user_agent)
            .timeout_resolve(Some(Duration::from_secs(15)))
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_per_write(Some(Duration::from_secs(60)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .build()
            .into();
        Self { agent }
    }

    /// Asks for `url`, which must answer whole within `time` when given.
    fn call(
        &self,
        url: &str,
        time: Option<Duration>,
    ) -> Result<ureq::http::Response<ureq::Body>, FetchError> {
        let response = self
            .agent
            .get(url)
            .config()
            .timeout_global(time)
            .build()
            .call()
            .map_err(|error| FetchError::Unreachable(error.to_string()))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(FetchError::Status {
                status,
                url: url.to_owned(),
            });
        }
        Ok(response)
    }
}

impl Http for Web {
    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>, FetchError> {
        let mut response = self.call(url, Some(SMALL_FILE_TIME))?;
        let mut body = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(limit + 1)
            .read_to_end(&mut body)
            .map_err(|error| FetchError::Unreachable(error.to_string()))?;
        if body.len() as u64 > limit {
            return Err(FetchError::TooLarge(url.to_owned()));
        }
        Ok(body)
    }

    fn download(
        &self,
        url: &str,
        limit: u64,
        sink: &mut dyn Write,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), FetchError> {
        let mut response = self.call(url, Some(Duration::from_secs(30 * 60)))?;
        let mut reader = response.body_mut().as_reader();
        let mut buffer = vec![0u8; 256 * 1024];
        let mut received = 0u64;
        loop {
            let read = match reader.read(&mut buffer) {
                Ok(0) => return Ok(()),
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(FetchError::Unreachable(error.to_string())),
            };
            received += read as u64;
            if received > limit {
                return Err(FetchError::TooLarge(url.to_owned()));
            }
            sink.write_all(&buffer[..read])
                .map_err(|error| FetchError::Disk(error.to_string()))?;
            progress(received);
        }
    }
}

fn latest_url(name: &str) -> String {
    format!("{RELEASES}/latest/download/{name}")
}

fn tag_url(version: Version, name: &str) -> String {
    format!("{RELEASES}/download/v{version}/{name}")
}

const LATEST: &str = "https://api.github.com/repos/terndotdev/tern/releases/latest";

#[derive(serde::Deserialize)]
struct Latest {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<RemoteAsset>,
}

#[derive(serde::Deserialize)]
struct RemoteAsset {
    name: String,
    size: u64,
}

/// GitHub only chooses a candidate tag and a bounded download length.
/// The signed list binds Linux packages to their version by name. Setup's
/// fixed name also requires checking its embedded version before launch.
pub fn check_for(
    http: &dyn Http,
    key: &PublicKey,
    current: Version,
    now: u64,
    asset: Asset,
) -> Result<Check, CheckError> {
    if asset == Asset::Mac {
        return check(http, key, current, now);
    }
    let invalid = || ReleaseError::Manifest("invalid release metadata".into());
    let info: Latest =
        serde_json::from_slice(&http.get(LATEST, 1024 * 1024)?).map_err(|_| invalid())?;
    if info.draft || info.prerelease {
        return Err(invalid().into());
    }
    let latest = info
        .tag_name
        .strip_prefix('v')
        .and_then(Version::parse)
        .ok_or_else(invalid)?;
    if latest <= current {
        return Ok(Check::UpToDate { latest });
    }
    let name = asset.name(latest);
    let mut matching = info.assets.iter().filter(|entry| entry.name == name);
    let size = matching
        .next()
        .ok_or_else(|| FetchError::Status {
            status: 404,
            url: tag_url(latest, &name),
        })?
        .size;
    if matching.next().is_some() || !(1..=1024 * 1024 * 1024).contains(&size) {
        return Err(invalid().into());
    }
    let list = asset.checksums();
    let sums = http.get(&tag_url(latest, list), SMALL_FILE_LIMIT)?;
    let signature = http.get(&tag_url(latest, &format!("{list}.sig")), SMALL_FILE_LIMIT)?;
    crate::openpgp::verify(key, &sums, &signature, now).map_err(ReleaseError::from)?;
    let sums = std::str::from_utf8(&sums).map_err(|_| ReleaseError::Checksums)?;
    Ok(Check::Available(Release {
        asset,
        version: latest,
        sha256: release::listed_digest(sums, &name)?,
        size,
    }))
}

/// Asks for the latest release and, when it is newer than `current`, checks
/// its signed files. `now` is seconds since the Unix epoch.
pub fn check(
    http: &dyn Http,
    key: &PublicKey,
    current: Version,
    now: u64,
) -> Result<Check, CheckError> {
    let latest = http.get(&latest_url(MANIFEST), SMALL_FILE_LIMIT)?;
    let latest = release::manifest_version(&latest)?;
    if latest <= current {
        return Ok(Check::UpToDate { latest });
    }
    let checksums = http.get(&tag_url(latest, CHECKSUMS), SMALL_FILE_LIMIT)?;
    let signature = http.get(&tag_url(latest, SIGNATURE), SMALL_FILE_LIMIT)?;
    let manifest = http.get(&tag_url(latest, MANIFEST), SMALL_FILE_LIMIT)?;
    let release = release::trust(
        key,
        Signed {
            checksums: &checksums,
            signature: &signature,
            manifest: &manifest,
        },
        latest,
        now,
    )?;
    Ok(Check::Available(release))
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DownloadError {
    #[error(transparent)]
    Fetch(#[from] FetchError),
    #[error("the downloaded archive does not match the signed digest")]
    Digest,
    #[error("could not save the download in {path}: {message}")]
    Disk { path: PathBuf, message: String },
}

/// Downloads the release's archive into `folder` and checks it against the
/// signed digest and size, reporting the bytes received. An archive a
/// previous download left there is reused when it still matches.
pub fn download(
    http: &dyn Http,
    release: &Release,
    folder: &Path,
    progress: &mut dyn FnMut(u64),
) -> Result<PathBuf, DownloadError> {
    let disk = |path: &Path| {
        let path = path.to_owned();
        move |error: io::Error| DownloadError::Disk {
            path,
            message: error.to_string(),
        }
    };
    fs::create_dir_all(folder).map_err(disk(folder))?;
    let archive = folder.join(release.asset.cached_name(release.version));
    remove_other_downloads(folder, &archive);
    if fs::symlink_metadata(&archive).is_ok_and(|m| m.is_file() && m.len() == release.size)
        && file_digest(&archive).ok().as_deref() == Some(release.sha256.as_str())
    {
        progress(release.size);
        return Ok(archive);
    }
    let partial = folder.join(format!(
        "{}.partial",
        release.asset.cached_name(release.version)
    ));
    let file = File::create_new(&partial).map_err(disk(&partial))?;
    let mut sink = Hashing::new(file);
    let fetched = http.download(
        &tag_url(release.version, &release.asset.name(release.version)),
        release.size,
        &mut sink,
        progress,
    );
    let (file, digest, written) = sink.finish();
    let result = fetched.map_err(DownloadError::from).and_then(|()| {
        file.sync_all().map_err(disk(&partial))?;
        if written != release.size || digest != release.sha256 {
            return Err(DownloadError::Digest);
        }
        fs::rename(&partial, &archive).map_err(disk(&archive))
    });
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result.map(|()| archive)
}

/// Removes what earlier downloads left in `folder`, such as an older
/// release's archive, so only the one release on its way takes room.
fn remove_other_downloads(folder: &Path, keep: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let ours = name.to_str().is_some_and(|name| {
            let name = name.strip_suffix(".partial").unwrap_or(name);
            [
                ("tern-", ".exe"),
                ("tern-", ".zip"),
                ("tern-desktop_", "_amd64.deb"),
                ("tern-desktop-", "-1-x86_64.pkg.tar.zst"),
            ]
            .iter()
            .any(|(prefix, suffix)| {
                name.strip_prefix(prefix)
                    .and_then(|s| s.strip_suffix(suffix))
                    .and_then(Version::parse)
                    .is_some()
            })
        });
        if ours && path != keep && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = fs::remove_file(path);
        }
    }
}

/// A separate cache for each user's downloads.
pub fn download_folder() -> Option<PathBuf> {
    let absolute = |var| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if cfg!(windows) {
        return Some(absolute("LOCALAPPDATA")?.join("tern/updates"));
    }
    if cfg!(target_os = "macos") {
        return Some(absolute("HOME")?.join("Library/Caches/tern/updates"));
    }
    let cache = absolute("XDG_CACHE_HOME").or_else(|| Some(absolute("HOME")?.join(".cache")))?;
    Some(cache.join("tern/updates"))
}

/// The SHA-256 of a file, in lowercase hex.
pub fn file_digest(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut context = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => context.update(&buffer[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(release::hex(context.finish().as_ref()))
}

/// A file that hashes what is written to it.
struct Hashing {
    file: File,
    context: aws_lc_rs::digest::Context,
    written: u64,
}

impl Hashing {
    fn new(file: File) -> Self {
        Self {
            file,
            context: aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256),
            written: 0,
        }
    }

    fn finish(self) -> (File, String, u64) {
        (
            self.file,
            release::hex(self.context.finish().as_ref()),
            self.written,
        )
    }
}

impl Write for Hashing {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.file.write(bytes)?;
        self.context.update(&bytes[..written]);
        self.written += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests;
