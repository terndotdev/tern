//! Programs on Windows, which knows one by its extension: `codex` names
//! `codex.exe`, or npm's `codex.cmd`.
//!
//! Compiled for the tests on every OS.

use std::collections::HashMap;
#[cfg(windows)]
use std::path::{Path, PathBuf};

use super::path_value;
use crate::win32;

/// The extensions a process can be started from. `PATHEXT` lists scripts for
/// the Windows Script Host as well, which only a shell opens.
const STARTED: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];

/// See [`super::find`].
#[cfg(windows)]
pub fn find(command: &str, environment: &HashMap<String, String>) -> Option<PathBuf> {
    find_with(command, environment, |path| {
        is_program_file(Path::new(path))
    })
    .map(PathBuf::from)
}

/// Whether `path` is a file to start. A program from the Microsoft Store, such
/// as PowerShell, is on `PATH` as an alias that starts it but cannot be opened
/// as a file, so [`Path::is_file`] finds none there.
#[cfg(windows)]
fn is_program_file(path: &Path) -> bool {
    path.is_file() || std::fs::symlink_metadata(path).is_ok_and(|entry| entry.is_file())
}

/// Whether `path` is a file a process can be started from.
#[cfg(windows)]
pub fn runnable(path: &Path) -> bool {
    is_program_file(path)
        && path
            .to_str()
            .is_some_and(|path| has_extension(path, &extensions(std::env::var("PATHEXT").ok())))
}

/// The files a program called `name` can be.
#[cfg(windows)]
pub fn file_names(name: &str) -> Vec<String> {
    names(name, &extensions(std::env::var("PATHEXT").ok()))
}

/// What `PATHEXT` lists of [`STARTED`], in its order.
fn extensions(pathext: Option<String>) -> Vec<&'static str> {
    let listed: Vec<&'static str> = pathext
        .iter()
        .flat_map(|list| list.split(';'))
        .filter_map(|entry| {
            let entry = entry.trim().trim_start_matches('.');
            STARTED
                .into_iter()
                .find(|known| known[1..].eq_ignore_ascii_case(entry))
        })
        .collect();
    if listed.is_empty() {
        STARTED.to_vec()
    } else {
        listed
    }
}

fn has_extension(name: &str, extensions: &[&str]) -> bool {
    let name = name.to_ascii_lowercase();
    extensions
        .iter()
        .any(|extension| name.ends_with(extension) && name.len() > extension.len())
}

fn names(command: &str, extensions: &[&str]) -> Vec<String> {
    if has_extension(command, extensions) {
        return vec![command.to_owned()];
    }
    extensions
        .iter()
        .map(|extension| format!("{command}{extension}"))
        .collect()
}

/// The folders `path` lists. One that is not absolute would be looked for in
/// the server's own folder, so it is left out.
fn folders(path: &str) -> impl Iterator<Item = &str> {
    path.split(';')
        .map(|entry| entry.trim().trim_matches('"'))
        .filter(|entry| win32::is_absolute(entry))
}

fn find_with(
    command: &str,
    environment: &HashMap<String, String>,
    is_file: impl Fn(&str) -> bool,
) -> Option<String> {
    let names = names(command, &extensions(environment.get("PATHEXT").cloned()));
    if command.contains(['/', '\\']) {
        return names.into_iter().find(|name| is_file(name));
    }
    folders(path_value(environment))
        .flat_map(|folder| names.iter().map(move |name| win32::join(&[folder, name])))
        .find(|path| is_file(path))
}

/// `mergePathValues`: the folders of both, in order, each once in whatever
/// case.
fn merge_paths(preferred: Option<&str>, inherited: Option<&str>) -> Option<String> {
    let mut merged: Vec<String> = Vec::new();
    for entry in [preferred, inherited]
        .into_iter()
        .flatten()
        .flat_map(|path| path.split(';'))
    {
        let entry = entry.replace('"', "");
        let entry = entry.trim();
        if !entry.is_empty() && !merged.iter().any(|known| known.eq_ignore_ascii_case(entry)) {
            merged.push(entry.to_owned());
        }
    }
    (!merged.is_empty()).then(|| merged.join(";"))
}

/// `setWindowsPath`: `path` as the only spelling of `PATH`.
fn set_path(environment: &mut HashMap<String, String>, path: String) {
    environment.retain(|name, _| !name.eq_ignore_ascii_case("PATH"));
    if !path.is_empty() {
        environment.insert("PATH".to_owned(), path);
    }
}

/// `environment` with the folders of `installed`, the `PATH` values the
/// registry keeps for the machine and the user, and those the usual
/// installers use (`resolveWindowsEnvironment`), after its own.
pub fn with_installed(
    mut environment: HashMap<String, String>,
    installed: &[String],
) -> HashMap<String, String> {
    let mut path = Some(path_value(&environment).to_owned());
    for folders in installed {
        path = merge_paths(path.as_deref(), Some(&expand(folders, &environment)));
    }
    path = merge_paths(path.as_deref(), Some(&installers_folders(&environment)));
    set_path(&mut environment, path.unwrap_or_default());
    environment
}

/// `resolveKnownWindowsCliDirs`: where npm, Node, Volta, pnpm, Bun, Scoop and
/// Anthropic's installer put programs.
fn installers_folders(environment: &HashMap<String, String>) -> String {
    let under = |variable: &str, folders: &[&str]| {
        value(environment, variable)
            .map(str::trim)
            .filter(|root| !root.is_empty())
            .into_iter()
            .flat_map(|root| {
                folders
                    .iter()
                    .map(move |folder| format!(r"{root}\{folder}"))
            })
            .collect::<Vec<_>>()
    };
    [
        under("APPDATA", &["npm"]),
        under("LOCALAPPDATA", &[r"Programs\nodejs", r"Volta\bin", "pnpm"]),
        under("USERPROFILE", &[r".local\bin", r".bun\bin", r"scoop\shims"]),
    ]
    .concat()
    .join(";")
}

/// The variable `name` of `environment`, in whatever case it is written.
fn value<'a>(environment: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    environment
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// `text` with each `%NAME%` that `environment` holds as its value, as the
/// registry keeps a `PATH` unread.
fn expand(text: &str, environment: &HashMap<String, String>) -> String {
    let mut expanded = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        expanded.push_str(before);
        match after
            .split_once('%')
            .and_then(|(name, left)| Some((value(environment, name)?, left)))
        {
            Some((value, left)) => {
                expanded.push_str(value);
                rest = left;
            }
            // A lone `%` is one, and the next may still open a name.
            None => {
                expanded.push('%');
                rest = after;
            }
        }
    }
    expanded + rest
}

/// The `PATH` the registry keeps for the machine, then for the user, which an
/// installer adds to while programs that already run keep their own.
#[cfg(windows)]
pub fn installed_paths() -> Vec<String> {
    use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

    [
        LOCAL_MACHINE.open(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"),
        CURRENT_USER.open("Environment"),
    ]
    .into_iter()
    .filter_map(|key| key.and_then(|key| key.get_string("Path")).ok())
    .collect()
}

/// `environment` with `PATH` under that name. Windows reads a name in any
/// case, so its other spellings go.
pub fn named(mut environment: HashMap<String, String>) -> HashMap<String, String> {
    let path = path_value(&environment).to_owned();
    set_path(&mut environment, path);
    environment
}

/// See [`super::home`]. `HOME` is what a Unix tool may have set, and only
/// stands in for a missing `USERPROFILE`.
pub fn home(environment: &HashMap<String, String>) -> Option<&str> {
    ["USERPROFILE", "HOME"]
        .into_iter()
        .filter_map(|name| value(environment, name))
        .find(|home| !home.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(variables: &[(&str, &str)]) -> HashMap<String, String> {
        variables
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_program_is_found_by_the_extension_it_leaves_out() {
        let files = [
            r"C:\npm\codex",
            r"C:\npm\codex.cmd",
            r"C:\npm\notes.js",
            r"C:\tools\codex.exe",
            r"C:\tools\agy.EXE",
            r"bin\codex.exe",
        ];
        let is_file = |path: &str| files.iter().any(|file| file.eq_ignore_ascii_case(path));
        let env = environment(&[
            ("Path", r#"bin;"C:\npm" ; C:\tools\"#),
            ("PATHEXT", ".COM;.EXE;.BAT;.CMD;.JS"),
        ]);
        let find = |command: &str| find_with(command, &env, is_file);
        // The first folder wins, and npm's extensionless shell script is no
        // program.
        assert_eq!(find("codex").as_deref(), Some(r"C:\npm\codex.cmd"));
        assert_eq!(find("codex.exe").as_deref(), Some(r"C:\tools\codex.exe"));
        assert_eq!(find("agy").as_deref(), Some(r"C:\tools\agy.exe"));
        assert_eq!(find("notes.js"), None);
        assert_eq!(
            find(r"C:\tools\codex").as_deref(),
            Some(r"C:\tools\codex.exe")
        );
        assert_eq!(find(r"C:\npm\missing"), None);
        assert_eq!(find_with("codex", &HashMap::new(), is_file), None);
    }

    /// npm puts a CLI on `PATH` as a script, which a bare name does not start.
    // Not on macOS, Linux: they run no `.cmd`.
    #[cfg(windows)]
    #[test]
    fn a_script_on_path_starts_by_its_bare_name() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("tool.cmd"), "@echo ran %1\r\n").unwrap();
        let mut env = super::super::process_environment();
        super::super::set(&mut env, "Path", folder.path().display().to_string());
        assert_eq!(
            env.keys()
                .filter(|name| name.eq_ignore_ascii_case("PATH"))
                .collect::<Vec<_>>(),
            ["PATH"]
        );
        let mut command = std::process::Command::new(super::super::executable("tool", &env));
        command.arg("a b").env_clear().envs(&env);
        assert_eq!(printed(command).trim(), r#"ran "a b""#);
    }

    /// What `command` prints. One that stalls is stopped, and fails the test.
    #[cfg(windows)]
    fn printed(mut command: std::process::Command) -> String {
        use std::io::{Read as _, Seek as _};
        use std::process::Stdio;
        use std::time::{Duration, Instant};

        // A file takes any amount, where a pipe no one reads would fill.
        let mut output = tempfile::tempfile().unwrap();
        let mut child = command
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let ended = child.try_wait();
            if matches!(ended, Ok(Some(_))) {
                break;
            }
            if ended.is_err() || Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("the program did not end within 60 seconds: {ended:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        output.rewind().unwrap();
        let mut text = String::new();
        output.read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn pathext_keeps_its_order_and_never_empties_the_list() {
        assert_eq!(
            extensions(Some(".CMD; exe;.VBS".to_owned())),
            [".cmd", ".exe"]
        );
        assert_eq!(extensions(Some(".PY".to_owned())), STARTED);
        assert_eq!(extensions(None), STARTED);
        assert!(!has_extension(".exe", &STARTED));
    }

    #[test]
    fn merged_folders_stay_once_in_any_case() {
        assert_eq!(
            merge_paths(
                Some(r#"C:\Windows;"C:\My Tools""#),
                Some(r"c:\windows;;C:\npm")
            )
            .as_deref(),
            Some(r"C:\Windows;C:\My Tools;C:\npm")
        );
        assert_eq!(merge_paths(None, Some(" ; ")), None);
    }

    #[test]
    fn folders_an_installer_added_since_are_looked_in_too() {
        let env = environment(&[
            ("PATH", r"C:\Windows"),
            ("SystemRoot", r"C:\Windows"),
            ("USERPROFILE", r"C:\Users\me"),
            ("LocalAppData", r"C:\Users\me\AppData\Local"),
        ]);
        let machine = r"%SystemRoot%\system32;%SYSTEMROOT%;C:\100%;C:\%missing%\x".to_owned();
        let user = r"%USERPROFILE%\go\bin".to_owned();
        assert_eq!(
            with_installed(env, &[machine, user])["PATH"],
            [
                r"C:\Windows",
                r"C:\Windows\system32",
                r"C:\100%",
                r"C:\%missing%\x",
                r"C:\Users\me\go\bin",
                r"C:\Users\me\AppData\Local\Programs\nodejs",
                r"C:\Users\me\AppData\Local\Volta\bin",
                r"C:\Users\me\AppData\Local\pnpm",
                r"C:\Users\me\.local\bin",
                r"C:\Users\me\.bun\bin",
                r"C:\Users\me\scoop\shims",
            ]
            .join(";")
        );
    }

    #[test]
    fn path_has_one_spelling_and_the_home_is_the_users_profile() {
        let read = named(environment(&[("Path", r"C:\a"), ("HOME", r"D:\home")]));
        assert_eq!(
            read,
            environment(&[("PATH", r"C:\a"), ("HOME", r"D:\home")])
        );
        assert_eq!(home(&read), Some(r"D:\home"));
        assert_eq!(
            home(&environment(&[
                ("UserProfile", r"C:\Users\me"),
                ("HOME", r"D:\home")
            ])),
            Some(r"C:\Users\me")
        );
        assert_eq!(home(&environment(&[("USERPROFILE", " ")])), None);
    }
}
