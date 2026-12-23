//! Editors and the file manager on Windows: where installers put an editor
//! that is not on `PATH`, and how Explorer opens a folder and shows a file.

use std::path::PathBuf;

use tern_protocol::editor::{Editor, FILE_MANAGER, LaunchStyle};

use super::{Host, Launch, Toolbox, entries, install_names};

/// The commands an editor's installers leave on Windows, and Toolbox's
/// scripts for a JetBrains IDE.
pub(super) fn installed(
    editor: &'static Editor,
    command: &str,
    host: &Host,
) -> (Vec<PathBuf>, Option<Toolbox>) {
    let local = host.var("LOCALAPPDATA").map(PathBuf::from);
    let roots: Vec<PathBuf> = local
        .iter()
        .map(|local| local.join("Programs"))
        .chain(
            ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
                .into_iter()
                .filter_map(|name| host.var(name))
                .map(PathBuf::from),
        )
        .collect();
    let mut candidates = Vec::new();
    if editor.launch_style == LaunchStyle::LineColumn {
        let toolbox = local.map(|local| Toolbox {
            scripts: local.join("JetBrains").join("Toolbox").join("scripts"),
            suffix: ".cmd",
        });
        candidates.extend(
            toolbox
                .iter()
                .map(|toolbox| toolbox.scripts.join(format!("{command}.cmd"))),
        );
        let names = install_names(editor);
        for folder in roots
            .iter()
            .flat_map(|root| [root.clone(), root.join("JetBrains")])
        {
            for entry in entries(&folder) {
                // An installer puts the version after the name.
                let named = names.iter().any(|name| {
                    entry
                        .strip_prefix(name)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
                });
                if named {
                    let bin = folder.join(entry).join("bin");
                    candidates.push(bin.join(format!("{command}64.exe")));
                    candidates.push(bin.join(format!("{command}.exe")));
                }
            }
        }
        return (candidates, toolbox);
    }
    let name = match editor.id {
        "vscode" => "Microsoft VS Code",
        "vscode-insiders" => "Microsoft VS Code Insiders",
        _ => editor.label,
    };
    for install in roots.iter().map(|root| root.join(name)) {
        for bin in [
            install.join("resources").join("app").join("bin"),
            install.join("bin"),
        ] {
            candidates.push(bin.join(format!("{command}.cmd")));
            candidates.push(bin.join("code.cmd"));
        }
        if editor.id == "zed" {
            candidates.push(install.join("bin").join("zed.exe"));
            candidates.push(install.join("zed.exe"));
        }
    }
    (candidates, None)
}

/// How the file manager opens `target`, or shows it in its folder with
/// `reveal`. `replaced` says another program than Explorer opens folders,
/// which only the shell starts, and which has no way to select a file.
pub(super) fn file_manager(target: String, reveal: bool, replaced: bool, host: &Host) -> Launch {
    let path = target.replace('/', r"\");
    let (command, args, verbatim) = if replaced {
        let opened = if reveal { folder_of(&path) } else { &path };
        (
            powershell(host),
            vec![
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-Command".to_owned(),
                format!("Invoke-Item -LiteralPath {}", literal(opened)),
            ],
            false,
        )
    } else {
        // Explorer reads its command line itself and ends a path at a comma
        // outside quotes.
        let select = if reveal { "/select," } else { "" };
        (
            EXPLORER.to_owned(),
            vec![format!("{select}\"{path}\"")],
            true,
        )
    };
    Launch {
        editor: FILE_MANAGER,
        target,
        command,
        args,
        wait: false,
        verbatim,
    }
}

pub(super) const EXPLORER: &str = "explorer";

/// The folder `path` is in, or a drive's root itself.
fn folder_of(path: &str) -> &str {
    match path.trim_end_matches('\\').rfind('\\') {
        // `C:` alone is the folder the drive is in, not its root.
        Some(end) if path[..end].ends_with(':') => &path[..=end],
        Some(end) => &path[..end],
        None => path,
    }
}

fn powershell(host: &Host) -> String {
    let root = host.var("SystemRoot").unwrap_or(r"C:\Windows");
    format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe")
}

/// `text` as a PowerShell string, which any of its single quotes ends unless
/// doubled.
fn literal(text: &str) -> String {
    let mut literal = String::from("'");
    for letter in text.chars() {
        if matches!(
            letter,
            '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}'
        ) {
            literal.push(letter);
        }
        literal.push(letter);
    }
    literal.push('\'');
    literal
}

/// Whether the user gave folders to another program than Explorer, as file
/// managers that take its place do. What opens a folder is its class's
/// default verb, which may also be one of Explorer's own.
#[cfg(windows)]
pub(super) fn explorer_is_replaced() -> bool {
    let value = |key: &str, name: &str| {
        windows_registry::CLASSES_ROOT
            .open(key)
            .ok()?
            .get_string(name)
            .ok()
    };
    ["Directory", "Folder"].into_iter().any(|class| {
        let Some(verb) = value(&format!(r"{class}\shell"), "") else {
            return false;
        };
        if verb.is_empty() || verb.eq_ignore_ascii_case("none") {
            return false;
        }
        let command = format!(r"{class}\shell\{verb}\command");
        !starts_explorer(
            value(&command, "").as_deref(),
            value(&command, "DelegateExecute").as_deref(),
        )
    })
}

/// Only Windows has an Explorer to replace.
#[cfg(not(windows))]
pub(super) fn explorer_is_replaced() -> bool {
    false
}

/// Whether a folder verb with this command line or COM class is Explorer's.
#[cfg(any(windows, test))]
fn starts_explorer(command: Option<&str>, delegate: Option<&str>) -> bool {
    /// The class Explorer opens a folder by.
    const OPEN_FOLDER: &str = "{11dbb47c-a525-400b-9e80-a54615a090c0}";
    if delegate.is_some_and(|class| class.eq_ignore_ascii_case(OPEN_FOLDER)) {
        return true;
    }
    let command = command.unwrap_or_default().trim_start();
    let program = match command.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next(),
        None => command.split_whitespace().next(),
    };
    program
        .and_then(|program| program.rsplit(['\\', '/']).next())
        .is_some_and(|name| name.eq_ignore_ascii_case("explorer.exe"))
}

#[cfg(test)]
mod tests {
    use super::super::Os;
    use super::*;

    fn host() -> Host {
        Host {
            os: Os::Windows,
            env: [("SystemRoot".to_owned(), r"D:\Windows".to_owned())].into(),
            applications: PathBuf::new(),
        }
    }

    #[test]
    fn explorer_gets_a_path_whole_and_selects_a_file() {
        let launch = |target: &str, reveal| {
            let launch = file_manager(target.to_owned(), reveal, false, &host());
            assert!(launch.verbatim);
            (launch.command, launch.args)
        };
        assert_eq!(
            launch("C:/work/a, b", false),
            (EXPLORER.to_owned(), vec![r#""C:\work\a, b""#.to_owned()])
        );
        assert_eq!(
            launch(r"C:\work\a, b\notes.txt", true).1,
            [r#"/select,"C:\work\a, b\notes.txt""#]
        );
    }

    #[test]
    fn a_program_that_took_explorers_place_opens_the_folder() {
        let launch = |target: &str, reveal| {
            let launch = file_manager(target.to_owned(), reveal, true, &host());
            assert_eq!(
                launch.command,
                r"D:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
            );
            assert!(!launch.verbatim);
            launch.args.last().cloned().unwrap()
        };
        assert_eq!(
            launch(r"C:\it's\notes.txt", true),
            r"Invoke-Item -LiteralPath 'C:\it''s'"
        );
        assert_eq!(
            launch(r"C:\notes.txt", true),
            r"Invoke-Item -LiteralPath 'C:\'"
        );
        assert_eq!(
            launch("C:\\a\u{2019}b", false),
            "Invoke-Item -LiteralPath 'C:\\a\u{2019}\u{2019}b'"
        );
    }

    #[test]
    fn explorers_own_verbs_do_not_count_as_a_replacement() {
        assert!(starts_explorer(
            None,
            Some("{11DBB47C-A525-400B-9E80-A54615A090C0}")
        ));
        assert!(starts_explorer(
            Some(r#""C:\Windows\Explorer.exe" /idlist,%I,%L"#),
            None
        ));
        assert!(starts_explorer(Some(r"explorer.exe %1"), None));
        assert!(!starts_explorer(
            Some(r#""C:\Program Files\Opus\dopusrt.exe" /acmd Go "%1""#),
            None
        ));
        assert!(!starts_explorer(None, None));
    }
}
