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

use serde_json::Value;

/// The variable that names the installed SDK's package folder to the Node program.
pub const FOLDER_VARIABLE: &str = "TERN_CLAUDE_SDK";

/// The SDK's package on npm.
pub use pin_metadata::PACKAGE;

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

mod pin_metadata;

/// The pin in `lockfile`: the version and `sha512-` integrity of the SDK's entry.
pub fn pin_in(lockfile: &str) -> Result<Pin, String> {
    let (version, sha512) = pin_metadata::parse(lockfile)?;
    Ok(Pin { version, sha512 })
}

/// The SDK tern runs. Its pin is validated and generated at build time.
pub fn pin() -> &'static Pin {
    const METADATA: (&str, &[u8]) = include!(concat!(env!("OUT_DIR"), "/sdk-pin.rs"));
    static PIN: LazyLock<Pin> = LazyLock::new(|| Pin {
        version: METADATA.0.to_owned(),
        sha512: METADATA.1.to_vec(),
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
        assert_eq!(
            pin_in(include_str!("../../../bridge/package-lock.json")).as_ref(),
            Ok(pin),
        );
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
        assert!(pin_in("{").unwrap_err().contains("unreadable lockfile"));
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
