//! Where tern keeps its files on this computer, and the home folder.
//!
//! Each OS has its own place for an app's files, and tern follows it:
//!
//! | | what the user chose ([`config`]) | the rest ([`data`]) |
//! | --- | --- | --- |
//! | macOS | `~/Library/Application Support/tern` | the same |
//! | Windows | `%LOCALAPPDATA%\tern` | the same |
//! | Linux | `$XDG_CONFIG_HOME/tern`, else `~/.config/tern` | `$XDG_DATA_HOME/tern`, else `~/.local/share/tern` |
//!
//! Until 1.20261226 Linux kept everything in macOS's folder. A computer that
//! has that folder keeps using it: tern's database and settings hold absolute
//! paths into it, such as the Claude accounts' folders, so moving it would
//! break them.

use std::path::{Path, PathBuf};

/// Why tern could not read or keep a file of its own, when neither folder can
/// be worked out.
pub const UNKNOWN: &str = "The home folder is unknown";

/// The user's home folder: `HOME`, else `USERPROFILE` on Windows, which sets
/// no `HOME` of its own.
pub fn home() -> Option<PathBuf> {
    home_from(Os::HERE, &variable)
}

/// The folder of what the user chose: the settings, the servers and the
/// muted threads.
pub fn config() -> Option<PathBuf> {
    Some(here()?.config)
}

/// The folder of everything else: this computer's server, its log, the
/// accounts' folders and the window's place.
pub fn data() -> Option<PathBuf> {
    Some(here()?.data)
}

/// `path` as tern shows it: under the home folder it starts with `~` on macOS
/// and Linux, where a shell and the file manager read that. Windows has no
/// such form, so it shows the whole path.
pub fn shown(path: &Path) -> String {
    let home = if cfg!(windows) { None } else { home() };
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// A variable that names a folder, `None` when it is unset or empty.
pub fn variable(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The folder programs for every user are installed in.
#[cfg(windows)]
pub fn program_files() -> PathBuf {
    variable("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into())
}

/// `%LOCALAPPDATA%`, the user's app files that stay on this computer.
#[cfg(windows)]
pub fn local_app_data() -> Option<PathBuf> {
    local_app_data_from(home(), &variable)
}

/// Whose rules say where an app keeps its files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Os {
    Mac,
    Windows,
    /// Linux and the other Unixes, by the XDG Base Directory Specification.
    Xdg,
}

impl Os {
    const HERE: Self = if cfg!(target_os = "macos") {
        Self::Mac
    } else if cfg!(windows) {
        Self::Windows
    } else {
        Self::Xdg
    };
}

#[derive(Debug, PartialEq, Eq)]
struct Folders {
    config: PathBuf,
    data: PathBuf,
}

impl Folders {
    fn same(folder: PathBuf) -> Self {
        Self {
            config: folder.clone(),
            data: folder,
        }
    }
}

type Variable<'a> = &'a dyn Fn(&str) -> Option<PathBuf>;

fn here() -> Option<Folders> {
    folders(Os::HERE, &variable, &|path| path.exists())
}

fn home_from(os: Os, variable: Variable) -> Option<PathBuf> {
    variable("HOME").or_else(|| {
        (os == Os::Windows)
            .then(|| variable("USERPROFILE"))
            .flatten()
    })
}

/// `LOCALAPPDATA`, else where Windows keeps it.
fn local_app_data_from(home: Option<PathBuf>, variable: Variable) -> Option<PathBuf> {
    variable("LOCALAPPDATA").or_else(|| Some(home?.join("AppData").join("Local")))
}

fn folders(os: Os, variable: Variable, exists: &dyn Fn(&Path) -> bool) -> Option<Folders> {
    let home = home_from(os, variable);
    let in_mac_library = |home: &Path| home.join("Library/Application Support/tern");
    match os {
        Os::Mac => Some(Folders::same(in_mac_library(&home?))),
        Os::Windows => {
            let local = local_app_data_from(home, variable)?;
            Some(Folders::same(local.join("tern")))
        }
        Os::Xdg => {
            // The specification has a relative path in these ignored.
            let base = |name: &str, usual: &str| {
                variable(name)
                    .filter(|folder| folder.is_absolute())
                    .or_else(|| Some(home.as_ref()?.join(usual)))
                    .map(|folder| folder.join("tern"))
            };
            let folders = Folders {
                config: base("XDG_CONFIG_HOME", ".config")?,
                data: base("XDG_DATA_HOME", ".local/share")?,
            };
            let former = home.as_deref().map(in_mac_library);
            match former {
                Some(former) if exists(&former) && !in_use(&folders, exists) => {
                    Some(Folders::same(former))
                }
                _ => Some(folders),
            }
        }
    }
}

/// Whether tern already keeps its files in `folders`, so an older tern run
/// since then, which makes its former folder again, does not hide them. The
/// folders themselves say nothing: the browser preview kept its cookies in
/// `~/.local/share/tern/preview` before the rest moved there.
fn in_use(folders: &Folders, exists: &dyn Fn(&Path) -> bool) -> bool {
    [
        folders.config.join("settings.json"),
        folders.config.join("server.json"),
        folders.data.join("server"),
    ]
    .iter()
    .any(|path| exists(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMER: &str = "/home/jo/Library/Application Support/tern";

    fn variables<'a>(set: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<PathBuf> + use<'a> {
        move |name| {
            set.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| PathBuf::from(value))
        }
    }

    fn pair(config: &str, data: &str) -> Option<Folders> {
        Some(Folders {
            config: config.into(),
            data: data.into(),
        })
    }

    #[test]
    fn macos_keeps_everything_in_application_support() {
        let set = [("HOME", "/Users/jo"), ("XDG_DATA_HOME", "/elsewhere")];
        let folder = "/Users/jo/Library/Application Support/tern";
        assert_eq!(
            folders(Os::Mac, &variables(&set), &|_| true),
            pair(folder, folder)
        );
        assert_eq!(folders(Os::Mac, &variables(&[]), &|_| true), None);
    }

    // Not on Windows: `/xdg` is not absolute there, and it has no XDG folders.
    #[cfg(unix)]
    #[test]
    fn linux_follows_the_xdg_folders_and_ignores_relative_ones() {
        let home = ("HOME", "/home/jo");
        assert_eq!(
            folders(Os::Xdg, &variables(&[home]), &|_| false),
            pair("/home/jo/.config/tern", "/home/jo/.local/share/tern")
        );
        let set = [
            home,
            ("XDG_CONFIG_HOME", "/xdg/config"),
            ("XDG_DATA_HOME", "data"),
        ];
        assert_eq!(
            folders(Os::Xdg, &variables(&set), &|_| false),
            pair("/xdg/config/tern", "/home/jo/.local/share/tern")
        );
    }

    #[test]
    fn linux_stays_in_the_former_folder_until_the_new_ones_are_in_use() {
        let variables = variables(&[("HOME", "/home/jo")]);
        let with = |there: &'static [&'static str]| {
            folders(Os::Xdg, &variables, &move |path| {
                there.iter().any(|known| Path::new(known) == path)
            })
        };
        let new = pair("/home/jo/.config/tern", "/home/jo/.local/share/tern");
        assert_eq!(with(&[FORMER]), pair(FORMER, FORMER));
        // The preview's cookies were there before the rest.
        assert_eq!(
            with(&[
                FORMER,
                "/home/jo/.local/share/tern",
                "/home/jo/.local/share/tern/preview",
            ]),
            pair(FORMER, FORMER)
        );
        // An older tern made its folder again.
        assert_eq!(with(&[FORMER, "/home/jo/.local/share/tern/server"]), new);
        assert_eq!(with(&[FORMER, "/home/jo/.config/tern/settings.json"]), new);
    }

    #[test]
    fn windows_keeps_everything_in_local_app_data() {
        let profile = ("USERPROFILE", r"C:\Users\김 조");
        let local = r"D:\Local Data\김 조";
        let folder = Path::new(local).join("tern");
        assert_eq!(
            folders(
                Os::Windows,
                &variables(&[profile, ("LOCALAPPDATA", local)]),
                &|_| false
            ),
            Some(Folders::same(folder))
        );
        let usual = Path::new(profile.1)
            .join("AppData")
            .join("Local")
            .join("tern");
        assert_eq!(
            folders(Os::Windows, &variables(&[profile]), &|_| false),
            Some(Folders::same(usual))
        );
        assert_eq!(folders(Os::Windows, &variables(&[]), &|_| false), None);
    }

    #[test]
    fn only_windows_takes_the_home_folder_from_userprofile() {
        let profile = [("USERPROFILE", r"C:\Users\Jo")];
        assert_eq!(
            home_from(Os::Windows, &variables(&profile)),
            Some(PathBuf::from(r"C:\Users\Jo"))
        );
        assert_eq!(home_from(Os::Xdg, &variables(&profile)), None);
        let both = [("HOME", r"D:\Home"), profile[0]];
        assert_eq!(
            home_from(Os::Windows, &variables(&both)),
            Some(PathBuf::from(r"D:\Home"))
        );
    }
}
