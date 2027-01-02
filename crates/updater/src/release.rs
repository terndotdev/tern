//! What a release says about itself, and how tern decides it can trust it:
//! `latest-macos.json` names the version and the archive, `SHA256SUMS-macos`
//! lists the digests of both, and the release key signs that list
//! (docs/release.md, "The update archive").

use std::cmp::Ordering;
use std::fmt;

use serde::Deserialize;

use crate::openpgp::{self, PublicKey, SignatureError};

/// The archive the macOS release ships for the updater.
pub const ARCHIVE: &str = "tern-macos-arm64.zip";
pub const MANIFEST: &str = "latest-macos.json";
pub const CHECKSUMS: &str = "SHA256SUMS-macos";
pub const SIGNATURE: &str = "SHA256SUMS-macos.sig";

/// A release version, `1.YYYYMMDD.N` (CLAUDE.md, "Versions and releases").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Version {
    pub major: u64,
    pub date: u64,
    pub count: u64,
}

impl Version {
    /// Reads a bare version such as `1.20261226.0`. Leading zeros and
    /// anything else are refused, so a version reads back as it was written.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.');
        let mut number = || {
            let part = parts.next()?;
            let canonical = !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'));
            canonical.then(|| part.parse().ok()).flatten()
        };
        let version = Self {
            major: number()?,
            date: number()?,
            count: number()?,
        };
        parts.next().is_none().then_some(version)
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.date, self.count).cmp(&(other.major, other.date, other.count))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.date, self.count)
    }
}

/// Only assets in the platform contract can become download URLs or paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asset {
    Mac,
    Deb,
    Arch,
    Windows,
}

impl Asset {
    pub fn name(self, version: Version) -> String {
        match self {
            Self::Mac => ARCHIVE.into(),
            Self::Deb => format!("tern-desktop_{version}_amd64.deb"),
            Self::Arch => format!("tern-desktop-{version}-1-x86_64.pkg.tar.zst"),
            Self::Windows => "tern-windows-x86_64.exe".into(),
        }
    }

    pub fn checksums(self) -> &'static str {
        match self {
            Self::Mac => CHECKSUMS,
            Self::Deb | Self::Arch => "SHA256SUMS-linux",
            Self::Windows => "SHA256SUMS-windows",
        }
    }

    pub fn cached_name(self, version: Version) -> String {
        match self {
            Self::Mac => format!("tern-{version}.zip"),
            Self::Windows => format!("tern-{version}.exe"),
            Self::Deb | Self::Arch => self.name(version),
        }
    }
}

/// A release newer than the running app, with what its archive must match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub asset: Asset,
    pub version: Version,
    /// The archive's SHA-256, in lowercase hex.
    pub sha256: String,
    pub size: u64,
}

impl Release {
    pub fn tag(&self) -> String {
        format!("v{}", self.version)
    }
}

/// Why a release cannot be trusted or read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReleaseError {
    #[error("the release checksum list is not signed by the release key: {0}")]
    Signature(#[from] SignatureError),
    #[error("the release checksum list is malformed")]
    Checksums,
    #[error("expected exactly one signed checksum for {0}")]
    NotListed(String),
    #[error("{0} does not match its signed checksum")]
    Digest(&'static str),
    #[error("{MANIFEST} is malformed: {0}")]
    Manifest(String),
    #[error("{MANIFEST} names version {found}, not the {expected} the latest release has")]
    Changed { expected: Version, found: Version },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    version: String,
    archive: String,
    sha256: String,
    size: u64,
}

/// The one digest `checksums` lists for `name`, as `sha256sum` writes it.
pub fn listed_digest(checksums: &str, name: &str) -> Result<String, ReleaseError> {
    let mut found = None;
    for line in checksums.lines() {
        let (digest, file) = line.split_once(' ').ok_or(ReleaseError::Checksums)?;
        let file = file
            .strip_prefix([' ', '*'])
            .ok_or(ReleaseError::Checksums)?;
        let hex = digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if !hex {
            return Err(ReleaseError::Checksums);
        }
        if file == name {
            if found.is_some() {
                return Err(ReleaseError::NotListed(name.to_owned()));
            }
            found = Some(digest.to_owned());
        }
    }
    found.ok_or_else(|| ReleaseError::NotListed(name.to_owned()))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, bytes).as_ref())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The version `latest-macos.json` names, read before anything is trusted,
/// only to know which tag to fetch the signed files from.
pub fn manifest_version(manifest: &[u8]) -> Result<Version, ReleaseError> {
    let manifest = parse_manifest(manifest)?;
    Version::parse(&manifest.version)
        .ok_or_else(|| ReleaseError::Manifest(format!("invalid version {:?}", manifest.version)))
}

fn parse_manifest(bytes: &[u8]) -> Result<Manifest, ReleaseError> {
    let manifest: Manifest =
        serde_json::from_slice(bytes).map_err(|error| ReleaseError::Manifest(error.to_string()))?;
    if manifest.schema != 1 {
        return Err(ReleaseError::Manifest(format!(
            "schema {} is newer than this tern reads",
            manifest.schema
        )));
    }
    Ok(manifest)
}

/// The files of one release tag, as downloaded.
pub struct Signed<'a> {
    pub checksums: &'a [u8],
    pub signature: &'a [u8],
    pub manifest: &'a [u8],
}

/// Checks a release's files and returns what its archive must match.
/// `expected` is the version the latest release's manifest named, `now` is
/// seconds since the Unix epoch.
pub fn trust(
    key: &PublicKey,
    files: Signed<'_>,
    expected: Version,
    now: u64,
) -> Result<Release, ReleaseError> {
    openpgp::verify(key, files.checksums, files.signature, now)?;
    let checksums = std::str::from_utf8(files.checksums).map_err(|_| ReleaseError::Checksums)?;
    if listed_digest(checksums, MANIFEST)? != sha256_hex(files.manifest) {
        return Err(ReleaseError::Digest(MANIFEST));
    }
    let manifest = parse_manifest(files.manifest)?;
    let version = Version::parse(&manifest.version)
        .ok_or_else(|| ReleaseError::Manifest(format!("invalid version {:?}", manifest.version)))?;
    if version != expected {
        return Err(ReleaseError::Changed {
            expected,
            found: version,
        });
    }
    if manifest.archive != ARCHIVE {
        return Err(ReleaseError::Manifest(format!(
            "it names the archive {:?}, not {ARCHIVE}",
            manifest.archive
        )));
    }
    let listed = listed_digest(checksums, ARCHIVE)?;
    if manifest.sha256 != listed {
        return Err(ReleaseError::Digest(ARCHIVE));
    }
    if manifest.size == 0 {
        return Err(ReleaseError::Manifest("the archive's size is 0".into()));
    }
    Ok(Release {
        asset: Asset::Mac,
        version,
        sha256: listed,
        size: manifest.size,
    })
}

#[cfg(test)]
mod tests;
