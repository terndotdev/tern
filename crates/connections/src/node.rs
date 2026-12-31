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
    /// The folders fnm can keep its versions in ([`fnm_nodes`]).
    fnm: Vec<PathBuf>,
}

/// Reads a variable that names a folder, as [`dirs::variable`] does.
type Variable<'a> = &'a dyn Fn(&str) -> Option<PathBuf>;

/// The folder the user gave fnm in `FNM_DIR`, else its `usual` ones, in the
/// order fnm tries them (`default_base_dir` in its `src/directories.rs`).
fn fnm_folders(
    variable: Variable,
    usual: impl IntoIterator<Item = Option<PathBuf>>,
) -> Vec<PathBuf> {
    // fnm reads a relative one from the working folder, which is no place to
    // look for a tool.
    match variable("FNM_DIR").filter(|folder| folder.is_absolute()) {
        Some(chosen) => vec![chosen],
        None => usual.into_iter().flatten().collect(),
    }
}

#[cfg(unix)]
mod platform {
    use std::path::{Path, PathBuf};

    use super::{Places, Variable, fnm_folders};

    /// Node in a version's folder.
    pub(super) const IN_VERSION: &str = "bin/node";

    /// Homebrew and Node's own installer, then mise, nvm, Volta and fnm. fnm
    /// keeps to the XDG folders on macOS too, where an older one used
    /// Application Support.
    pub(super) fn places(home: Option<&Path>, variable: Variable) -> Places {
        let under = |folder: &str| Some(home?.join(folder));
        let data = variable("XDG_DATA_HOME")
            .filter(|folder| folder.is_absolute())
            .or_else(|| under(".local/share"));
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
            fnm: fnm_folders(
                variable,
                [
                    data.map(|data| data.join("fnm")),
                    under(".fnm"),
                    under("Library/Application Support/fnm").filter(|_| cfg!(target_os = "macos")),
                ],
            ),
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::path::{Path, PathBuf};

    use tern_core::dirs;

    use super::{Places, Variable, fnm_folders};

    /// Node in a version's folder.
    pub(super) const IN_VERSION: &str = "node.exe";

    /// Node's own installer, then mise, nvm-windows, Volta and fnm.
    /// nvm-windows says where it is in `NVM_HOME`, and links the version in
    /// use at `NVM_SYMLINK`.
    pub(super) fn places(home: Option<&Path>, variable: Variable) -> Places {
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
            fnm: fnm_folders(
                variable,
                [under(&roaming, "fnm"), home.map(|home| home.join(".fnm"))],
            ),
        }
    }
}

/// The places to look for Node, in the order to try them: the path the user
/// chose, each folder on `PATH`, where installers put it, then the newest
/// version each version manager holds, fnm's default before its newest.
/// `versions` lists a version folder's entries, and `real` gives where a link
/// ends. A place named twice is tried once.
fn candidates(
    chosen: Option<&str>,
    path: Option<&str>,
    home: Option<&Path>,
    places: Places,
    versions: impl Fn(&Path) -> Vec<String>,
    real: impl Fn(&Path) -> Option<PathBuf>,
) -> Vec<PathBuf> {
    let managed = places
        .versions
        .iter()
        .filter_map(|folder| Some(newest(folder, &versions)?.join(platform::IN_VERSION)));
    let fnm = places
        .fnm
        .iter()
        .flat_map(|folder| fnm_nodes(folder, &versions, &real));
    cli::candidates(
        "node",
        chosen,
        path,
        home,
        places.binaries.into_iter().chain(managed).chain(fnm),
    )
}

/// The folder of the newest version in `folder`, which `versions` lists.
fn newest(folder: &Path, versions: impl Fn(&Path) -> Vec<String>) -> Option<PathBuf> {
    let (_, newest) = versions(folder)
        .into_iter()
        .filter_map(|name| Some((parse_version(&name)?, name)))
        .max()?;
    Some(folder.join(newest))
}

/// fnm's Node in `folder`: the version it has as its default, then the newest.
/// fnm keeps a version in `node-versions/<version>/installation`, and its
/// default is a link at `aliases/default` to that folder or to another alias.
///
/// The link's own path is the one to use, so tern follows a default the user
/// changes. A default too old for the bridge is left out, or it would hide a
/// newer version that runs it.
fn fnm_nodes(
    folder: &Path,
    versions: impl Fn(&Path) -> Vec<String>,
    real: impl Fn(&Path) -> Option<PathBuf>,
) -> impl Iterator<Item = PathBuf> {
    let default = folder.join("aliases").join("default");
    let too_old = real(&default)
        .and_then(|installation| parse_version(installation.parent()?.file_name()?.to_str()?))
        .is_some_and(|version| !runs_bridge(version));
    let newest =
        newest(&folder.join("node-versions"), versions).map(|version| version.join("installation"));
    (!too_old)
        .then_some(default)
        .into_iter()
        .chain(newest)
        .map(|installation| installation.join(platform::IN_VERSION))
}

/// The folder in which fnm makes a link for each shell. The shell has the
/// link on its `PATH`, and nothing keeps it once the shell is gone.
const FNM_SHELLS: &str = "fnm_multishells";

/// `path` by a way that stays: through a shell's link ([`FNM_SHELLS`]), it is
/// the path where the link leads, which is fnm's default or one of its
/// versions. `None` when that link cannot be read, as after its shell.
fn lasting(path: &Path) -> Option<PathBuf> {
    let mut parts = path.components();
    let mut shells = PathBuf::new();
    for part in parts.by_ref() {
        shells.push(part);
        if part.as_os_str().eq_ignore_ascii_case(FNM_SHELLS) {
            let target = std::fs::read_link(shells.join(parts.next()?)).ok()?;
            return Some(shells.join(target).join(parts));
        }
    }
    Some(path.to_owned())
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
    let places = platform::places(home.as_deref(), &dirs::variable);
    let real = |link: &Path| link.canonicalize().ok();
    first_executable(candidates(
        chosen,
        path.as_deref(),
        home.as_deref(),
        places,
        list,
        real,
    ))
}

/// The first of `candidates` that can run, by a way that stays ([`lasting`]).
fn first_executable(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    candidates
        .iter()
        .filter_map(|candidate| lasting(candidate))
        .find(|candidate| is_executable(candidate))
}

/// The path the user chose, as tern reads it, `~/` included.
pub fn chosen_path(chosen: &str) -> Option<PathBuf> {
    cli::chosen_path(chosen, dirs::home().as_deref())
}

/// What to save for the path the user `typed`: the same text, or for a path
/// through a link fnm made for one shell, the one that stays ([`lasting`]).
pub fn path_to_save(typed: String) -> String {
    let stays = chosen_path(&typed)
        .and_then(|path| lasting(&path).filter(|stays| *stays != path))
        .map(|stays| stays.to_string_lossy().into_owned());
    stays.unwrap_or(typed)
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
        // One whose shell is gone stays as chosen, so the user reads which
        // path is missing.
        Some(chosen) => chosen_path(chosen).map(|path| lasting(&path).unwrap_or(path)),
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

    // Not on Windows: the `node_is_looked_for_where_it_is_usually_installed` below covers it.
    #[cfg(unix)]
    #[test]
    fn node_is_looked_for_where_it_is_usually_installed() {
        let home = Path::new("/Users/me");
        let versions = |folder: &Path| match folder.to_str() {
            Some("/Users/me/.local/share/mise/installs/node") => {
                vec!["24.22.0".into(), "26.13.1".into(), "latest".into()]
            }
            Some("/Users/me/.nvm/versions/node") => vec!["v22.16.0".into()],
            Some("/Users/me/.fnm/node-versions") => {
                vec![".downloads".into(), "v9.0.0".into(), "v24.1.0".into()]
            }
            _ => Vec::new(),
        };
        let found = candidates(
            Some("~/bin/node"),
            Some("/opt/homebrew/bin::relative:/usr/bin"),
            Some(home),
            platform::places(Some(home), &|_| None),
            versions,
            |_| None,
        );
        let mut places = [
            "/Users/me/bin/node",
            "/opt/homebrew/bin/node",
            "/usr/bin/node",
            "/usr/local/bin/node",
            "/Users/me/.local/share/mise/installs/node/26.13.1/bin/node",
            "/Users/me/.nvm/versions/node/v22.16.0/bin/node",
            "/Users/me/.local/share/fnm/aliases/default/bin/node",
            "/Users/me/.fnm/aliases/default/bin/node",
            "/Users/me/.fnm/node-versions/v24.1.0/installation/bin/node",
        ]
        .map(PathBuf::from)
        .to_vec();
        if cfg!(target_os = "macos") {
            let older = "/Users/me/Library/Application Support/fnm/aliases/default/bin/node";
            places.push(older.into());
        }
        assert_eq!(found, places);
    }

    // Not on macOS, Linux: the `node_is_looked_for_where_it_is_usually_installed` above covers it.
    #[cfg(windows)]
    #[test]
    fn node_is_looked_for_where_it_is_usually_installed() {
        let home = Path::new(r"C:\Users\Jo");
        let nvm = dirs::local_app_data().unwrap().join("nvm");
        let volta = dirs::local_app_data()
            .unwrap()
            .join(r"Volta\tools\image\node");
        let fnm = home.join(r"AppData\Roaming\fnm");
        let found = candidates(
            Some(r"~\bin\node.exe"),
            Some(r"D:\Tools\node;relative"),
            Some(home),
            platform::places(Some(home), &|_| None),
            |folder| {
                if folder == nvm {
                    vec!["v9.0.0".into(), "v22.16.0".into(), "settings.txt".into()]
                } else if folder == volta {
                    vec!["20.18.0".into()]
                } else if folder == fnm.join("node-versions") {
                    vec![".downloads".into(), "v9.0.0".into(), "v24.1.0".into()]
                } else {
                    Vec::new()
                }
            },
            |_| None,
        );
        let place = |path: &Path| found.iter().position(|found| found == path);
        let places = [
            place(Path::new(r"C:\Users\Jo\bin\node.exe")),
            place(Path::new(r"D:\Tools\node\node.exe")),
            place(&dirs::program_files().join(r"nodejs\node.exe")),
            place(&nvm.join(r"v22.16.0\node.exe")),
            place(&volta.join(r"20.18.0\node.exe")),
            place(&fnm.join(r"aliases\default\node.exe")),
            place(&fnm.join(r"node-versions\v24.1.0\installation\node.exe")),
            place(Path::new(r"C:\Users\Jo\.fnm\aliases\default\node.exe")),
        ];
        assert!(
            places.iter().all(Option::is_some) && places.is_sorted(),
            "{places:?} in {found:?}"
        );
        assert_eq!(places[0], Some(0));
        assert_eq!(place(&nvm.join(r"v9.0.0\node.exe")), None);
    }

    /// fnm's folder with what fnm makes in it, removed when dropped.
    struct Fnm(PathBuf);

    impl Fnm {
        fn new(name: &str, versions: &[&str]) -> Self {
            // A space and Hangul, as a home folder can have.
            let folder =
                std::env::temp_dir().join(format!("tern fnm 폴더 {name} {}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let fnm = Self(folder);
            for made in ["aliases", "node-versions/.downloads"] {
                std::fs::create_dir_all(fnm.0.join(made)).unwrap();
            }
            for version in versions {
                let node = fnm.installed(version);
                std::fs::create_dir_all(node.parent().unwrap()).unwrap();
                std::fs::write(&node, "").unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755))
                        .unwrap();
                }
            }
            fnm
        }

        fn installation(&self, version: &str) -> PathBuf {
            let versions = self.0.join("node-versions");
            versions.join(version).join("installation")
        }

        fn installed(&self, version: &str) -> PathBuf {
            self.installation(version).join(platform::IN_VERSION)
        }

        fn alias(&self, name: &str) -> PathBuf {
            self.0.join("aliases").join(name)
        }

        /// The Node of the default version, by fnm's link to it.
        fn default_node(&self) -> PathBuf {
            self.alias("default").join(platform::IN_VERSION)
        }

        /// The link fnm made for a shell.
        fn shell(&self) -> PathBuf {
            let shells = self.0.join("run").join(FNM_SHELLS);
            std::fs::create_dir_all(&shells).unwrap();
            shells.join("37328_1798697180166")
        }

        /// The Node tern takes when only `FNM_DIR` leads to one.
        fn found(&self) -> Option<PathBuf> {
            let variable = |name: &str| (name == "FNM_DIR").then(|| self.0.clone());
            let places = Places {
                binaries: Vec::new(),
                versions: Vec::new(),
                ..platform::places(None, &variable)
            };
            let real = |link: &Path| link.canonicalize().ok();
            first_executable(candidates(None, None, None, places, list, real))
        }
    }

    impl Drop for Fnm {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Links a folder as fnm does (`symlink_dir` in its `src/fs.rs`): a
    /// symlink, or on Windows a junction.
    fn link_folder(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let mut command = Command::new("cmd");
            command
                .args(["/d", "/c", "mklink", "/J"])
                .args([link, target]);
            let made = run(command, CHECK_TIMEOUT).unwrap();
            assert!(made.status.success(), "{made:?}");
        }
    }

    // tern started from the Start menu or the Dock found no Node when fnm was
    // the only one to have installed one.
    #[test]
    fn fnms_default_version_comes_before_its_newest() {
        let fnm = Fnm::new("default", &["v20.18.0", "v22.12.0"]);
        assert_eq!(fnm.found(), Some(fnm.installed("v22.12.0")));

        link_folder(&fnm.installation("v20.18.0"), &fnm.alias("default"));
        assert_eq!(fnm.found(), Some(fnm.default_node()));
    }

    #[test]
    fn a_default_of_fnms_too_old_for_the_bridge_is_passed_over() {
        let fnm = Fnm::new("old", &["v16.20.2", "v22.12.0"]);
        // `fnm default work` links the default to the alias `work`.
        link_folder(&fnm.installation("v16.20.2"), &fnm.alias("work"));
        link_folder(&fnm.alias("work"), &fnm.alias("default"));
        assert_eq!(fnm.found(), Some(fnm.installed("v22.12.0")));

        // With nothing newer, tern still says which one is too old.
        std::fs::remove_dir_all(fnm.installation("v22.12.0").parent().unwrap()).unwrap();
        assert_eq!(fnm.found(), Some(fnm.installed("v16.20.2")));
    }

    #[test]
    fn a_default_of_fnms_that_is_gone_is_passed_over() {
        let fnm = Fnm::new("gone", &["v20.18.0", "v22.12.0"]);
        link_folder(&fnm.installation("v20.18.0"), &fnm.alias("default"));
        std::fs::remove_dir_all(fnm.installation("v20.18.0")).unwrap();
        assert_eq!(fnm.found(), Some(fnm.installed("v22.12.0")));
    }

    #[test]
    fn fnm_dir_is_looked_in_instead_of_fnms_usual_folders() {
        let home = std::env::temp_dir();
        let usual = platform::places(Some(&home), &|_| None).fnm;
        assert!(usual.contains(&home.join(".fnm")), "{usual:?}");

        let chosen = home.join("chosen");
        let fnm = |folder: &Path| {
            let variable = |name: &str| (name == "FNM_DIR").then(|| folder.to_owned());
            platform::places(Some(&home), &variable).fnm
        };
        assert_eq!(fnm(&chosen), [chosen]);
        assert_eq!(fnm(Path::new("relative")), usual);
    }

    // Not on Windows: it has no XDG folders.
    #[cfg(unix)]
    #[test]
    fn fnm_is_looked_for_in_the_xdg_data_folder() {
        let fnm = |data: &str| {
            let variable = |name: &str| (name == "XDG_DATA_HOME").then(|| PathBuf::from(data));
            platform::places(Some(Path::new("/home/jo")), &variable).fnm[0].clone()
        };
        assert_eq!(fnm("/data"), Path::new("/data/fnm"));
        assert_eq!(fnm("relative"), Path::new("/home/jo/.local/share/fnm"));
    }

    fn remove_link(link: &Path) {
        #[cfg(unix)]
        std::fs::remove_file(link).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(link).unwrap();
    }

    // fnm's Node is on a shell's `PATH` through a link that goes with the
    // shell, and tern may outlive it.
    #[test]
    fn a_link_fnm_made_for_a_shell_is_never_kept_as_the_place() {
        let fnm = Fnm::new("shell", &["v20.18.0", "v22.12.0"]);
        link_folder(&fnm.installation("v20.18.0"), &fnm.alias("default"));
        let link = fnm.shell();
        let node = link.join(platform::IN_VERSION);
        link_folder(&fnm.alias("default"), &link);
        let typed = node.to_str().unwrap().to_owned();
        assert_eq!(
            first_executable(vec![node.clone()]),
            Some(fnm.default_node())
        );
        assert_eq!(Path::new(&path_to_save(typed.clone())), fnm.default_node());

        // `fnm use` leads the shell's link to a version.
        remove_link(&link);
        link_folder(&fnm.installation("v22.12.0"), &link);
        let installed = fnm.installed("v22.12.0");
        assert_eq!(first_executable(vec![node.clone()]), Some(installed));

        // Without its link the shell's folder is no place, even with a Node.
        remove_link(&link);
        std::fs::create_dir_all(node.parent().unwrap()).unwrap();
        std::fs::copy(fnm.installed("v22.12.0"), &node).unwrap();
        assert_eq!(first_executable(vec![node]), None);
        assert_eq!(path_to_save(typed.clone()), typed);
    }

    #[test]
    fn any_other_path_is_saved_as_typed() {
        for typed in ["~/bin/node", "", " /opt/node/bin/node "] {
            assert_eq!(path_to_save(typed.to_owned()), typed);
        }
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
