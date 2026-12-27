//! Node, which runs the provider bridge of tern's server
//! (`docs/server-orchestration.md`, "Provider bridge"). tern finds it
//! as it finds other tools (`docs/integrations.md`): the path the user chose,
//! then `PATH`, then where installers and version managers put it.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tern_core::cli::{self, CheckError, error_text, is_executable};
use tern_core::dirs;

/// How long `node --version` may take.
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// The places to look for Node besides `PATH`.
struct Places {
    /// Where installers put it.
    binaries: Vec<PathBuf>,
    /// The version managers' folders of installed versions, each holding
    /// [`platform::IN_VERSION`] in a folder per version.
    versions: Vec<PathBuf>,
}

#[cfg(unix)]
mod platform {
    use std::path::{Path, PathBuf};

    use super::Places;

    /// Node in a version's folder.
    pub(super) const IN_VERSION: &str = "bin/node";

    pub(super) fn places(home: Option<&Path>) -> Places {
        let managers = [
            ".local/share/mise/installs/node",
            ".nvm/versions/node",
            ".volta/tools/image/node",
        ];
        Places {
            binaries: ["/opt/homebrew/bin/node", "/usr/local/bin/node"]
                .map(PathBuf::from)
                .into(),
            versions: home
                .into_iter()
                .flat_map(|home| managers.map(|folder| home.join(folder)))
                .collect(),
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::path::{Path, PathBuf};

    use tern_core::dirs::{self, variable};

    use super::Places;

    /// Node in a version's folder.
    pub(super) const IN_VERSION: &str = "node.exe";

    /// Node's own installer, then mise, nvm-windows and Volta. nvm-windows
    /// says where it is in `NVM_HOME`, and links the version in use at
    /// `NVM_SYMLINK`.
    pub(super) fn places(home: Option<&Path>) -> Places {
        let local = dirs::local_app_data();
        let roaming = variable("APPDATA").or_else(|| Some(home?.join("AppData").join("Roaming")));
        let under = |base: &Option<PathBuf>, folder: &str| Some(base.as_ref()?.join(folder));
        Places {
            binaries: [
                variable("NVM_SYMLINK"),
                Some(dirs::program_files().join("nodejs")),
            ]
            .into_iter()
            .flatten()
            .map(|folder| folder.join("node.exe"))
            .collect(),
            versions: [
                under(&local, r"mise\installs\node"),
                variable("NVM_HOME"),
                under(&local, "nvm"),
                under(&roaming, "nvm"),
                under(&local, r"Volta\tools\image\node"),
            ]
            .into_iter()
            .flatten()
            .collect(),
        }
    }
}

/// The places to look for Node, in the order to try them: the path the user
/// chose, each folder on `PATH`, where installers put it, then the newest
/// version each version manager holds. `versions` lists a version folder's
/// entries. A place named twice is tried once.
fn candidates(
    chosen: Option<&str>,
    path: Option<&str>,
    home: Option<&Path>,
    places: Places,
    versions: impl Fn(&Path) -> Vec<String>,
) -> Vec<PathBuf> {
    let newest = places.versions.into_iter().filter_map(|folder| {
        let (_, newest) = versions(&folder)
            .into_iter()
            .filter_map(|name| Some((parse_version(&name)?, name)))
            .max()?;
        Some(folder.join(newest).join(platform::IN_VERSION))
    });
    cli::candidates(
        "node",
        chosen,
        path,
        home,
        places.binaries.into_iter().chain(newest),
    )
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

/// The oldest Node the bridge runs on: the Claude Agent SDK's floor
/// (`engines`: `>=18.14.0`), which tern's Claude adapter keeps (`bridge/`).
const BRIDGE_FLOOR: Version = (18, 14, 0);

/// Whether the bridge runs on `version`.
pub fn runs_bridge(version: Version) -> bool {
    version >= BRIDGE_FLOOR
}

/// The Node to run: the `chosen` path when it can run, else the first found.
pub fn locate(chosen: Option<&str>) -> Option<PathBuf> {
    let path = std::env::var("PATH").ok();
    let home = dirs::home();
    let places = platform::places(home.as_deref());
    candidates(chosen, path.as_deref(), home.as_deref(), places, list)
        .into_iter()
        .find(|candidate| is_executable(candidate))
}

/// The path the user chose, as tern reads it, `~/` included.
pub fn chosen_path(chosen: &str) -> Option<PathBuf> {
    cli::chosen_path(chosen, dirs::home().as_deref())
}

/// Why a Node cannot run the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeError {
    Check(CheckError),
    /// It runs, but its version is too old for the bridge.
    TooOld(String),
}

/// A Node that runs tern's server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    /// As `node --version` prints it.
    pub version: String,
}

/// Why there is no Node to run tern's server with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoNode {
    /// The user chose none, and there is none where tern looks.
    NotFound,
    /// The one at this path does not do.
    Unfit(PathBuf, NodeError),
}

/// The Node to run tern's server with: the `chosen` path, else the first one
/// found. A chosen path that does not do is never passed over for another.
/// Blocks.
pub fn find(chosen: Option<&str>) -> Result<Found, NoNode> {
    let path = match chosen {
        Some(chosen) => chosen_path(chosen),
        None => locate(None),
    }
    .ok_or(NoNode::NotFound)?;
    match check(&path) {
        Ok(version) => Ok(Found { path, version }),
        Err(error) => Err(NoNode::Unfit(path, error)),
    }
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
pub(crate) fn run(mut command: Command, timeout: Duration) -> Result<std::process::Output, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        command.creation_flags(CREATE_NO_WINDOW);
    }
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

    #[cfg(unix)]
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
                platform::places(Some(home)),
                versions,
            ),
            [
                "/Users/me/bin/node",
                "/opt/homebrew/bin/node",
                "/usr/bin/node",
                "/usr/local/bin/node",
                "/Users/me/.local/share/mise/installs/node/26.13.1/bin/node",
                "/Users/me/.nvm/versions/node/v22.16.0/bin/node",
            ]
            .map(PathBuf::from)
        );
    }

    #[cfg(windows)]
    #[test]
    fn node_is_looked_for_where_it_is_usually_installed() {
        let home = Path::new(r"C:\Users\Jo");
        let nvm = dirs::local_app_data().unwrap().join("nvm");
        let found = candidates(
            Some(r"~\bin\node.exe"),
            Some(r"D:\Tools\node;relative"),
            Some(home),
            platform::places(Some(home)),
            |folder| match folder == nvm {
                true => vec!["v9.0.0".into(), "v22.16.0".into(), "settings.txt".into()],
                false => Vec::new(),
            },
        );
        let place = |path: &Path| found.iter().position(|found| found == path);
        let places = [
            place(Path::new(r"C:\Users\Jo\bin\node.exe")),
            place(Path::new(r"D:\Tools\node\node.exe")),
            place(&dirs::program_files().join(r"nodejs\node.exe")),
            place(&nvm.join(r"v22.16.0\node.exe")),
        ];
        assert!(
            places.iter().all(Option::is_some) && places.is_sorted(),
            "{places:?} in {found:?}"
        );
        assert_eq!(places[0], Some(0));
        assert_eq!(place(&nvm.join(r"v9.0.0\node.exe")), None);
    }

    #[test]
    fn a_chosen_node_that_does_not_do_is_not_passed_over_for_another() {
        let chosen = std::env::temp_dir().join("tern-no-such-node");
        assert_eq!(
            find(chosen.to_str()),
            Err(NoNode::Unfit(chosen, NodeError::Check(CheckError::Missing)))
        );
    }

    #[test]
    fn the_bridge_runs_on_the_versions_the_claude_sdk_takes() {
        assert_eq!(parse_version("v26.13.1\n"), Some((26, 13, 1)));
        assert_eq!(parse_version("22.16.0-nightly"), Some((22, 16, 0)));
        assert_eq!(parse_version("latest"), None);
        assert!(runs_bridge((26, 13, 1)));
        assert!(runs_bridge((20, 0, 0)));
        assert!(runs_bridge((18, 14, 0)));
        assert!(!runs_bridge((18, 13, 9)));
        assert!(!runs_bridge((16, 20, 2)));
    }
}
