//! The Claude Agent SDK the adapter's Node program runs, and where tern-server installs it.
//!
//! tern does not ship `@anthropic-ai/claude-agent-sdk`. Its license reserves every right and
//! refers to Anthropic's legal agreements, which allow using it in a product but grant no right
//! to pass the package on. So the person installs it: tern-server downloads the version
//! `bridge/package-lock.json` pins from the npm registry, checks it against the lockfile's
//! SHA-512, and unpacks it into [`package_folder`]. The Node program is told that folder in
//! [`FOLDER_VARIABLE`] and loads the SDK from it on first use (`bridge/src/claude/sdk.ts`).

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use base64::Engine as _;
use serde_json::Value;

/// The variable that names the installed SDK's package folder to the Node program.
pub const FOLDER_VARIABLE: &str = "TERN_CLAUDE_SDK";

/// The SDK's package on npm.
pub const PACKAGE: &str = "@anthropic-ai/claude-agent-sdk";

/// The SDK version tern runs, and the SHA-512 of its npm tarball.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub version: String,
    pub sha512: Vec<u8>,
}

impl Pin {
    /// The tarball's address under the registry at `registry`, such as
    /// `https://registry.npmjs.org`.
    pub fn tarball_url(&self, registry: &str) -> String {
        let name = PACKAGE.rsplit('/').next().unwrap_or(PACKAGE);
        format!(
            "{}/{PACKAGE}/-/{name}-{}.tgz",
            registry.trim_end_matches('/'),
            self.version
        )
    }
}

/// The lockfile the adapter's packages are installed from, which Dependabot keeps current.
const LOCKFILE: &str = include_str!("../../../bridge/package-lock.json");

/// The pin in `lockfile`: the version and `sha512-` integrity of the SDK's entry.
pub fn pin_in(lockfile: &str) -> Result<Pin, String> {
    let lock: Value =
        serde_json::from_str(lockfile).map_err(|error| format!("unreadable lockfile: {error}"))?;
    let entry = &lock["packages"][format!("node_modules/{PACKAGE}")];
    let version = entry["version"]
        .as_str()
        .filter(|version| !version.is_empty())
        .ok_or_else(|| format!("the lockfile pins no version of {PACKAGE}"))?;
    let sha512 = entry["integrity"]
        .as_str()
        .and_then(|integrity| integrity.strip_prefix("sha512-"))
        .and_then(|digest| {
            base64::engine::general_purpose::STANDARD
                .decode(digest)
                .ok()
        })
        .filter(|digest| digest.len() == 64)
        .ok_or_else(|| format!("the lockfile has no sha512 integrity for {PACKAGE}"))?;
    Ok(Pin {
        version: version.to_owned(),
        sha512,
    })
}

/// The SDK tern runs. The lockfile is part of the build and a test reads it, so it is always
/// there.
pub fn pin() -> &'static Pin {
    static PIN: LazyLock<Pin> = LazyLock::new(|| {
        pin_in(LOCKFILE).unwrap_or_else(|error| panic!("bridge/package-lock.json: {error}"))
    });
    &PIN
}

/// The folder every installed SDK version lives in, under the server's base folder.
pub fn root(base_dir: &Path) -> PathBuf {
    base_dir.join("tools").join("claude-agent-sdk")
}

/// The installed package folder of the pinned version.
pub fn package_folder(base_dir: &Path) -> PathBuf {
    root(base_dir).join(&pin().version)
}

/// The version of the SDK in package folder `folder`, when it holds one whole: a manifest with
/// its version and the entry it names.
pub fn version_in(folder: &Path) -> Option<String> {
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(folder.join("package.json")).ok()?).ok()?;
    if manifest["name"] != PACKAGE {
        return None;
    }
    let entry = manifest["main"].as_str().unwrap_or("sdk.mjs");
    folder
        .join(entry)
        .is_file()
        .then(|| manifest["version"].as_str().map(str::to_owned))
        .flatten()
}

/// Whether the pinned version is installed under `base_dir`.
pub fn installed(base_dir: &Path) -> bool {
    version_in(&package_folder(base_dir)).as_deref() == Some(pin().version.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lockfile_pins_the_sdk() {
        let pin = pin();
        assert!(!pin.version.is_empty());
        assert_eq!(pin.sha512.len(), 64);
        assert_eq!(
            pin.tarball_url("https://registry.npmjs.org/"),
            format!(
                "https://registry.npmjs.org/@anthropic-ai/claude-agent-sdk/-/claude-agent-sdk-{}.tgz",
                pin.version
            )
        );
    }

    #[test]
    fn a_lockfile_without_a_sha512_pins_nothing() {
        let lockfile = |integrity: &str| {
            serde_json::json!({ "packages": { "node_modules/@anthropic-ai/claude-agent-sdk": {
                "version": "1.2.3", "integrity": integrity,
            } } })
            .to_string()
        };
        assert!(pin_in(&lockfile("sha1-AAAA")).is_err());
        assert!(pin_in(&lockfile("sha512-c2hvcnQ=")).is_err());
        assert!(pin_in("{}").is_err());
    }

    #[test]
    fn only_a_whole_package_counts_as_installed() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        let manifest = |name: &str| {
            serde_json::json!({ "name": name, "version": "1.2.3", "main": "sdk.mjs" }).to_string()
        };
        std::fs::write(folder.join("package.json"), manifest(PACKAGE)).unwrap();
        assert_eq!(version_in(folder), None, "the entry is missing");
        std::fs::write(folder.join("sdk.mjs"), "").unwrap();
        assert_eq!(version_in(folder).as_deref(), Some("1.2.3"));
        std::fs::write(folder.join("package.json"), manifest("another")).unwrap();
        assert_eq!(version_in(folder), None, "another package");
    }
}
