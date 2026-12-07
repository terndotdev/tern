//! Node, which runs the provider bridge of tern's server
//! (`docs/server-orchestration.md`, "Provider bridge"). tern finds it
//! as it finds other tools (`docs/integrations.md`): the path the user chose,
//! then `PATH`, then where installers and version managers put it.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tern_core::cli::{CheckError, error_text, is_executable};

/// How long `node --version` may take.
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// Where installers put Node.
#[cfg(not(target_os = "linux"))]
const KNOWN_BINARIES: [&str; 2] = ["/opt/homebrew/bin/node", "/usr/local/bin/node"];

#[cfg(target_os = "linux")]
const KNOWN_BINARIES: [&str; 2] = ["/usr/local/bin/node", "/usr/bin/node"];

/// The version managers' folders of installed versions, under the home
/// folder, each holding `<version>/bin/node`.
const VERSION_FOLDERS: [&str; 3] = [
    ".local/share/mise/installs/node",
    ".nvm/versions/node",
    ".volta/tools/image/node",
];

/// The places to look for Node, in the order to try them: the path the user
/// chose, each folder on `PATH`, where installers put it, then the newest
/// version each version manager holds. `versions` lists a version folder's
/// entries. A place named twice is tried once.
pub fn candidates(
    chosen: Option<&str>,
    path: Option<&str>,
    home: Option<&Path>,
    versions: impl Fn(&Path) -> Vec<String>,
) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut add = |candidate: PathBuf| {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    };
    if let Some(chosen) = chosen.map(str::trim).filter(|chosen| !chosen.is_empty()) {
        match (chosen.strip_prefix("~/"), home) {
            (Some(rest), Some(home)) => add(home.join(rest)),
            _ => add(PathBuf::from(chosen)),
        }
    }
    for folder in path.unwrap_or_default().split(':') {
        if folder.starts_with('/') {
            add(Path::new(folder).join("node"));
        }
    }
    for known in KNOWN_BINARIES {
        add(PathBuf::from(known));
    }
    let Some(home) = home else {
        return candidates;
    };
    #[cfg(target_os = "linux")]
    add(home.join(".local/bin/node"));
    for folder in VERSION_FOLDERS {
        let folder = home.join(folder);
        let mut found: Vec<(Version, String)> = versions(&folder)
            .into_iter()
            .filter_map(|name| Some((parse_version(&name)?, name)))
            .collect();
        found.sort();
        if let Some((_, newest)) = found.last() {
            add(folder.join(newest).join("bin/node"));
        }
    }
    candidates
}

/// A Node version, as `node --version` prints it or a version folder is named.
pub type Version = (u32, u32, u32);

/// Reads `v26.13.1` or `26.13.1`.
pub fn parse_version(text: &str) -> Option<Version> {
    let text = text.trim();
    let text = text.strip_prefix('v').unwrap_or(text);
    let mut parts = text.splitn(3, '.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts
        .next()?
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    Some((major, minor, patch))
}

/// Whether the bridge runs on `version`: the versions upstream's server
/// package takes (`engines`: `^22.16 || ^23.11 || >=24.10`).
pub fn runs_bridge(version: Version) -> bool {
    match version {
        (22, minor, _) => minor >= 16,
        (23, minor, _) => minor >= 11,
        (24, minor, _) => minor >= 10,
        (major, _, _) => major > 24,
    }
}

/// The Node to run: the `chosen` path when it can run, else the first found.
pub fn locate(chosen: Option<&str>) -> Option<PathBuf> {
    let path = std::env::var("PATH").ok();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    candidates(chosen, path.as_deref(), home.as_deref(), list)
        .into_iter()
        .find(|candidate| is_executable(candidate))
}

/// The path the user chose, as tern reads it, `~/` included.
pub fn chosen_path(chosen: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    candidates(Some(chosen), None, home.as_deref(), |_| Vec::new())
        .into_iter()
        .next()
}

/// Why a Node cannot run the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeError {
    Check(CheckError),
    /// It runs, but its version is too old for the bridge.
    TooOld(String),
}

/// Checks the Node at `path` with `node --version`, and returns its version.
pub fn check(path: &Path) -> Result<String, NodeError> {
    if !is_executable(path) {
        return Err(NodeError::Check(if path.exists() {
            CheckError::NotExecutable
        } else {
            CheckError::Missing
        }));
    }
    let mut command = Command::new(path);
    command.arg("--version");
    let output =
        run(command, CHECK_TIMEOUT).map_err(|error| NodeError::Check(CheckError::Failed(error)))?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let Some(version) = parse_version(&text) else {
        return Err(NodeError::Check(CheckError::Failed(error_text(
            &output.stderr,
            &output.stdout,
        ))));
    };
    if runs_bridge(version) {
        Ok(text)
    } else {
        Err(NodeError::TooOld(text))
    }
}

/// Runs `command` to its end, or kills it after `timeout`.
fn run(mut command: Command, timeout: Duration) -> Result<std::process::Output, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    // Read as it goes, so a full pipe cannot stall the CLI.
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("timed out".to_owned());
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    Ok(std::process::Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// The entries of `folder`, or none.
fn list(folder: &Path) -> Vec<String> {
    std::fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_is_looked_for_where_it_is_usually_installed() {
        let home = Path::new("/Users/me");
        let versions = |folder: &Path| match folder.to_str() {
            Some("/Users/me/.local/share/mise/installs/node") => {
                vec!["24.22.0".into(), "26.13.1".into(), "latest".into()]
            }
            Some("/Users/me/.nvm/versions/node") => vec!["v22.16.0".into()],
            _ => Vec::new(),
        };
        assert_eq!(
            candidates(
                Some("~/bin/node"),
                Some("/opt/homebrew/bin::relative:/usr/bin"),
                Some(home),
                versions,
            ),
            vec![
                "/Users/me/bin/node",
                "/opt/homebrew/bin/node",
                "/usr/bin/node",
                "/usr/local/bin/node",
                #[cfg(target_os = "linux")]
                "/Users/me/.local/bin/node",
                "/Users/me/.local/share/mise/installs/node/26.13.1/bin/node",
                "/Users/me/.nvm/versions/node/v22.16.0/bin/node",
            ]
            .into_iter()
            .map(PathBuf::from)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_bridge_runs_on_the_versions_upstream_takes() {
        assert_eq!(parse_version("v26.13.1\n"), Some((26, 13, 1)));
        assert_eq!(parse_version("22.16.0-nightly"), Some((22, 16, 0)));
        assert_eq!(parse_version("latest"), None);
        assert!(runs_bridge((26, 13, 1)));
        assert!(runs_bridge((24, 10, 0)));
        assert!(!runs_bridge((24, 9, 0)));
        assert!(runs_bridge((22, 16, 0)));
        assert!(!runs_bridge((22, 15, 9)));
        assert!(!runs_bridge((20, 19, 0)));
    }
}
