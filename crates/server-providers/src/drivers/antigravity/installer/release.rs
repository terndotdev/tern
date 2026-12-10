//! Google's native agy releases (`antigravityCliRelease.ts`): the manifest of the latest release
//! for this platform, and the one download URL shape it may name.

use std::io::Read;
use std::time::Duration;

use serde_json::Value;

const MANIFEST_TIMEOUT: Duration = Duration::from_secs(10);
const MANIFEST_MAX_BYTES: u64 = 64 * 1024;

/// Where releases come from. Tests point them at a local host.
#[derive(Debug, Clone)]
pub(crate) struct Releases {
    /// `ANTIGRAVITY_CLI_MANIFEST_BASE`, with `/<target>.json` after it.
    pub manifest_base: String,
    /// The download URLs' start, before `<version>-<build>/`.
    pub download_base: String,
    /// Only HTTPS, as Google serves them.
    pub https_only: bool,
}

impl Default for Releases {
    fn default() -> Self {
        Self {
            manifest_base:
                "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests"
                    .into(),
            download_base: "https://storage.googleapis.com/antigravity-public/antigravity-cli/"
                .into(),
            https_only: true,
        }
    }
}

/// How a release's download holds the executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    TarGz,
    Executable,
}

/// `AntigravityCliReleaseAsset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asset {
    pub version: String,
    pub url: String,
    /// Lower-case hex.
    pub sha512: String,
    pub executable_name: &'static str,
    pub format: Format,
}

impl Asset {
    /// A release is named by its SHA-512's first 64 hex digits.
    pub(crate) fn release_id(&self) -> &str {
        &self.sha512[..64]
    }
}

/// The platform a release is built for, in Node's names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Platform {
    pub os: &'static str,
    pub arch: &'static str,
    /// A Linux on musl, which Google builds for apart.
    pub musl: bool,
}

impl Platform {
    /// `antigravityCliTarget`.
    pub(crate) fn target(&self) -> Option<String> {
        if !matches!(self.os, "darwin" | "linux" | "win32") || !matches!(self.arch, "x64" | "arm64")
        {
            return None;
        }
        let os = if self.os == "win32" {
            "windows"
        } else {
            self.os
        };
        let arch = if self.arch == "x64" {
            "amd64"
        } else {
            self.arch
        };
        let musl = if self.os == "linux" && self.musl {
            "_musl"
        } else {
            ""
        };
        Some(format!("{os}_{arch}{musl}"))
    }
}

/// `parseAntigravityCliRelease`: the manifest's release, when its URL is the one Google's
/// layout gives this platform.
pub(crate) fn parse_release(
    value: &Value,
    platform: Platform,
    download_base: &str,
) -> Option<Asset> {
    platform.target()?;
    let version = value["version"].as_str()?;
    let url = value["url"].as_str()?;
    let sha512 = value["sha512"].as_str()?;
    let numeric = version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
    if !numeric || sha512.len() != 128 || !sha512.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let windows = platform.os == "win32";
    let rest = url.strip_prefix(&format!("{download_base}{version}-"))?;
    let (build, path) = rest.split_once('/')?;
    if build.is_empty()
        || !build.bytes().all(|byte| byte.is_ascii_digit())
        || path != download_path(platform)
    {
        return None;
    }
    Some(Asset {
        version: version.to_owned(),
        url: url.to_owned(),
        sha512: sha512.to_lowercase(),
        executable_name: if windows { "agy.exe" } else { "antigravity" },
        format: if windows {
            Format::Executable
        } else {
            Format::TarGz
        },
    })
}

/// The file a release of `platform` is, after `<version>-<build>/`.
pub(crate) fn download_path(platform: Platform) -> String {
    let windows = platform.os == "win32";
    let os = match platform.os {
        "darwin" => "mac",
        "win32" => "windows",
        _ => "linux",
    };
    let cpu = if platform.arch == "x64" {
        "x64"
    } else {
        "arm64"
    };
    let musl = platform.os == "linux" && platform.musl;
    let suffix = if musl { "_musl" } else { "" };
    let extension = if windows { "exe" } else { "tar.gz" };
    let folder = format!(
        "{}-{}{}",
        if windows { "windows" } else { platform.os },
        if platform.arch == "arm64" {
            "arm"
        } else {
            "x64"
        },
        if musl { "-musl" } else { "" },
    );
    format!("{folder}/cli_{os}_{cpu}{suffix}.{extension}")
}

/// A blocking HTTP agent for `releases`, timed out after `timeout`.
pub(crate) fn agent(releases: &Releases, timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(releases.https_only)
        .max_redirects(5)
        .timeout_global(Some(timeout))
        .timeout_connect(Some(Duration::from_secs(15)))
        .build()
        .into()
}

/// The latest release's manifest for `target`; none on any failure.
pub(crate) async fn fetch_manifest(releases: &Releases, target: &str) -> Option<Value> {
    let url = format!("{}/{target}.json", releases.manifest_base);
    let agent = agent(releases, MANIFEST_TIMEOUT);
    tokio::task::spawn_blocking(move || {
        let response = agent.get(&url).call().ok()?;
        let mut text = String::new();
        response
            .into_body()
            .into_reader()
            .take(MANIFEST_MAX_BYTES + 1)
            .read_to_string(&mut text)
            .ok()?;
        if text.len() as u64 > MANIFEST_MAX_BYTES {
            return None;
        }
        serde_json::from_str(&text).ok()
    })
    .await
    .ok()
    .flatten()
}
