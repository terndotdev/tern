//! The shells a terminal starts on Windows, as upstream picks them:
//! PowerShell 7 where it is installed, else the PowerShell that comes with
//! Windows.
//!
//! Compiled for the tests on every OS.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use tern_server_paths::programs;

use super::{SHELL_LOOKUP_TIMEOUT, ShellCandidate};

/// PowerShell reads what a program prints in the console's code page, which
/// garbles UTF-8.
const POWERSHELL_UTF8: &str =
    "[Console]::OutputEncoding = $OutputEncoding = [System.Text.UTF8Encoding]::new()";

/// Keeps what is typed in the home the environment names.
const POWERSHELL_HISTORY: &str =
    "Set-PSReadLineOption -HistorySavePath (Join-Path $env:USERPROFILE '.powershell_history')";

/// `configured` as the user set it, then the shells there may be. With `moved_home`, `env` names
/// another home than the account's.
pub(super) fn candidates(
    configured: Option<String>,
    env: &BTreeMap<String, String>,
    moved_home: bool,
) -> Vec<ShellCandidate> {
    let system = |program: &str| {
        let root = variable(env, "SystemRoot")
            .or_else(|| variable(env, "windir"))
            .unwrap_or(r"C:\Windows");
        format!(r"{}\System32\{program}", root.trim_end_matches('\\'))
    };
    [
        configured,
        Some("pwsh.exe".to_owned()),
        Some(system(r"WindowsPowerShell\v1.0\powershell.exe")),
        Some("powershell.exe".to_owned()),
        variable(env, "ComSpec").map(str::to_owned),
        Some(system("cmd.exe")),
        Some("cmd.exe".to_owned()),
    ]
    .into_iter()
    .flatten()
    .map(|shell| ShellCandidate {
        args: args(&shell, moved_home),
        shell,
    })
    .collect()
}

/// A variable of `env` that is not blank. Windows reads a name in any case.
fn variable<'a>(env: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    env.iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
}

fn args(shell: &str, moved_home: bool) -> Vec<String> {
    let name = shell
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(shell)
        .to_ascii_lowercase();
    let args: &[&str] = match name.strip_suffix(".exe").unwrap_or(&name) {
        "pwsh" | "powershell" => return powershell_args(moved_home),
        // As Git Bash's own shortcut starts it.
        "bash" => &["--login", "-i"],
        _ => &[],
    };
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

/// PowerShell takes its profile and history from the account's folders, whatever home the
/// environment names, so with `moved_home` it is told to leave both alone.
fn powershell_args(moved_home: bool) -> Vec<String> {
    let mut args = vec!["-NoLogo"];
    let mut command = POWERSHELL_UTF8.to_owned();
    if moved_home {
        args.push("-NoProfile");
        command = format!("{command}; {POWERSHELL_HISTORY}");
    }
    args.extend(["-NoExit", "-Command", &command]);
    args.into_iter().map(str::to_owned).collect()
}

/// The program `shell` names: a path, in `cwd` when it is a relative one, or
/// a name on `path`. A drive that does not answer must not hold the terminal
/// up, so this gives up on it in time.
pub(super) async fn probe(shell: &str, cwd: &Path, path: Option<&str>) -> Option<PathBuf> {
    let command = if shell.contains(['/', '\\']) {
        cwd.join(shell).to_string_lossy().into_owned()
    } else {
        shell.to_owned()
    };
    let environment = HashMap::from([("PATH".to_owned(), path.unwrap_or_default().to_owned())]);
    let find = tokio::task::spawn_blocking(move || programs::find(&command, &environment));
    tokio::time::timeout(SHELL_LOOKUP_TIMEOUT, find)
        .await
        .ok()?
        .ok()?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powershell_comes_first_and_the_users_shell_before_it() {
        let env = BTreeMap::from([
            ("SYSTEMROOT".to_owned(), r"D:\Windows\".to_owned()),
            ("ComSpec".to_owned(), " ".to_owned()),
        ]);
        let shells = |configured: Option<&str>| {
            candidates(configured.map(str::to_owned), &env, false)
                .into_iter()
                .map(|candidate| candidate.shell)
                .collect::<Vec<_>>()
        };
        let own = [
            "pwsh.exe",
            r"D:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            "powershell.exe",
            r"D:\Windows\System32\cmd.exe",
            "cmd.exe",
        ];
        assert_eq!(shells(None), own);
        let git = r"C:\Program Files\Git\bin\bash.exe";
        assert_eq!(shells(Some(git))[0], git);
        assert_eq!(shells(Some(git))[1..], own);
        assert_eq!(
            candidates(None, &BTreeMap::new(), false)[1].shell,
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
        );
    }

    #[test]
    fn powershell_reads_utf8_and_git_bash_logs_in() {
        for shell in ["pwsh", "PowerShell.EXE", r"C:\tools\pwsh.exe"] {
            assert_eq!(
                args(shell, false),
                ["-NoLogo", "-NoExit", "-Command", POWERSHELL_UTF8],
                "{shell}"
            );
        }
        assert_eq!(
            args(r"C:\Program Files\Git\bin\bash.exe", false),
            ["--login", "-i"]
        );
        assert!(args("cmd.exe", false).is_empty());
    }

    #[test]
    fn powershell_in_another_home_leaves_the_accounts_profile_and_history_alone() {
        let command = format!("{POWERSHELL_UTF8}; {POWERSHELL_HISTORY}");
        assert_eq!(
            args("pwsh.exe", true),
            ["-NoLogo", "-NoProfile", "-NoExit", "-Command", &command]
        );
    }
}
