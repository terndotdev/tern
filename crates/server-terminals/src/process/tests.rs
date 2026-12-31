use std::collections::BTreeMap;
use std::path::Path;

#[cfg(windows)]
use std::ffi::{OsStr, OsString};

#[cfg(unix)]
use nix::sys::signal::Signal;

use tern_server_paths::testing::local;

use super::inspect::windows_program_name;
use super::shell::shell_args;
use super::*;

#[test]
fn inspects_subprocesses_and_ignores_childless_shell_helpers() {
    let mut table = ProcessTable::default();
    table.command_by_pid.insert(100, "/bin/zsh".to_owned());
    table.command_by_pid.insert(101, "zsh".to_owned());
    table.children_by_parent.insert(100, vec![101]);

    let prompt_helper = derive_subprocess_inspect(&table, 100, Some("/bin/zsh"), None);
    assert!(!prompt_helper.has_running_subprocess);
    assert!(prompt_helper.process_ids.is_empty());

    table.command_by_pid.insert(102, "python3".to_owned());
    table.children_by_parent.get_mut(&100).unwrap().push(102);
    table.command_by_pid.insert(103, "node".to_owned());
    table.children_by_parent.insert(102, vec![103]);

    let active = derive_subprocess_inspect(&table, 100, Some("/bin/zsh"), None);
    assert!(active.has_running_subprocess);
    assert_eq!(active.child_command.as_deref(), Some("python3"));
    assert_eq!(active.process_ids, vec![100, 101, 102, 103]);
}

#[test]
fn a_windows_program_is_named_without_its_folder_and_extension() {
    for (command, name) in [
        (r"C:\Program Files\Git\cmd\git.exe", Some("git")),
        ("Node.EXE", Some("Node")),
        ("System Idle Process", Some("System Idle Process")),
        ("한글.exe", Some("한글")),
        (".exe", None),
        ("", None),
    ] {
        assert_eq!(windows_program_name(command).as_deref(), name, "{command}");
    }
}

// Not on Windows: it has no `exec`, so the shell stays with the command under it.
#[cfg(unix)]
#[test]
fn resolves_exec_replaced_root_as_active_command() {
    let mut table = ProcessTable::default();
    table.command_by_pid.insert(200, "vim".to_owned());
    let active = derive_subprocess_inspect(&table, 200, Some("/bin/zsh"), None);
    assert!(active.has_running_subprocess);
    assert_eq!(active.child_command.as_deref(), Some("vim"));
    assert_eq!(active.process_ids, vec![200]);
}

#[test]
fn builds_spawn_env_stripping_the_servers_own_and_preserving_explicit_colorterm() {
    let base = BTreeMap::from([
        ("PATH".to_owned(), "/usr/bin".to_owned()),
        ("T3CODE_SECRET".to_owned(), "hidden".to_owned()),
        ("TERN_TOKEN".to_owned(), "hidden".to_owned()),
        ("TERN_KEYCHAIN".to_owned(), "off".to_owned()),
        ("TMUX".to_owned(), "/tmp/tmux".to_owned()),
    ]);
    let runtime = BTreeMap::from([
        ("COLORTERM".to_owned(), String::new()),
        ("CODEX_HOME".to_owned(), "~/my-codex".to_owned()),
    ]);
    let env: BTreeMap<String, String> = create_spawn_env(
        &base,
        Some(&runtime),
        Path::new(&local("/Users/alice")),
        "t-1",
        "0.1.0",
        "ko_KR.UTF-8",
    )
    .into_iter()
    .map(|(k, v)| {
        (
            k.to_string_lossy().into_owned(),
            v.to_string_lossy().into_owned(),
        )
    })
    .collect();
    assert!(!env.contains_key("T3CODE_SECRET"));
    assert!(!env.contains_key("TERN_TOKEN"));
    assert_eq!(env.get("TERN_KEYCHAIN").map(String::as_str), Some("off"));
    assert!(!env.contains_key("TMUX"));
    assert_eq!(env.get("TERN_THREAD_ID").map(String::as_str), Some("t-1"));
    assert_eq!(env.get("TERM_PROGRAM").map(String::as_str), Some("tern"));
    assert_eq!(env.get("COLORTERM").map(String::as_str), Some(""));
    assert_eq!(env.get("CODEX_HOME"), Some(&local("/Users/alice/my-codex")));
    assert_eq!(
        env.get("fish_features").map(String::as_str),
        Some("no-query-term")
    );
}

// Not on macOS, Linux: `a_terminal_gets_a_utf8_locale_only_when_its_environment_names_none` covers it.
#[cfg(windows)]
#[test]
fn a_variable_has_one_spelling_and_no_locale_is_made_up() {
    let base = BTreeMap::from([
        ("Term_Program".to_owned(), "vscode".to_owned()),
        ("PATH".to_owned(), r"C:\Windows".to_owned()),
    ]);
    let runtime = BTreeMap::from([
        ("Path".to_owned(), r"C:\mine".to_owned()),
        ("codex_home".to_owned(), r"~\codex".to_owned()),
    ]);
    let env: BTreeMap<OsString, OsString> = create_spawn_env(
        &base,
        Some(&runtime),
        Path::new(r"C:\Users\me"),
        "t-1",
        "0.1.0",
        "C.UTF-8",
    )
    .into_iter()
    .collect();
    let value = |name: &str| env.get(OsStr::new(name)).and_then(|value| value.to_str());
    assert_eq!(value("Term_Program"), Some("tern"));
    assert_eq!(value("TERM_PROGRAM"), None);
    assert_eq!(value("PATH"), Some(r"C:\mine"));
    assert_eq!(value("Path"), None);
    assert_eq!(value("codex_home"), Some(r"C:\Users\me\codex"));
    assert_eq!(value("LANG"), None);
}

// Not on Windows: `a_variable_has_one_spelling_and_no_locale_is_made_up` covers it.
#[cfg(unix)]
#[test]
fn a_terminal_gets_a_utf8_locale_only_when_its_environment_names_none() {
    let lang = |base: &[(&str, &str)], runtime: &[(&str, &str)]| {
        let map = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        };
        let home = Path::new("/Users/alice");
        create_spawn_env(
            &map(base),
            Some(&map(runtime)),
            home,
            "t-1",
            "0.1.0",
            "ko_KR.UTF-8",
        )
        .into_iter()
        .find(|(key, _)| key == "LANG")
        .map(|(_, value)| value.to_string_lossy().into_owned())
    };
    let system = Some("ko_KR.UTF-8".to_owned());
    assert_eq!(lang(&[], &[]), system);
    assert_eq!(lang(&[("LANG", "")], &[]), system);
    // A locale for messages alone says nothing of how characters are read.
    assert_eq!(lang(&[("LC_MESSAGES", "C")], &[]), system);

    assert_eq!(lang(&[("LANG", "C")], &[]).as_deref(), Some("C"));
    assert_eq!(
        lang(&[], &[("LANG", "ja_JP.UTF-8")]).as_deref(),
        Some("ja_JP.UTF-8")
    );
    assert_eq!(lang(&[("LC_ALL", "en_US.UTF-8")], &[]), None);
    assert_eq!(lang(&[], &[("LC_CTYPE", "UTF-8")]), None);
}

// Not on Windows: `powershell_comes_first_and_the_users_shell_before_it` covers it.
#[cfg(unix)]
#[test]
fn resolves_shell_candidates_with_override_and_deduplication() {
    let base = BTreeMap::from([("SHELL".to_owned(), "/bin/zsh".to_owned())]);
    let candidates = resolve_shell_candidates(Some("/bin/bash"), &base, false);
    assert_eq!(candidates[0].shell, "/bin/bash");
    assert_eq!(candidates[1].shell, "/bin/zsh");
    let zsh_args: &[&str] = if cfg!(target_os = "macos") {
        &["-l", "-o", "nopromptsp"]
    } else {
        &["-o", "nopromptsp"]
    };
    assert_eq!(candidates[1].args, zsh_args);
}

#[test]
fn starts_zsh_and_bash_as_login_shells_only_on_macos() {
    assert_eq!(shell_args("zsh", true), ["-l", "-o", "nopromptsp"]);
    assert_eq!(shell_args("zsh", false), ["-o", "nopromptsp"]);
    assert_eq!(shell_args("bash", true), ["-l"]);
    assert!(shell_args("bash", false).is_empty());
    for other in ["sh", "fish", "nu", "pwsh"] {
        assert!(shell_args(other, true).is_empty(), "{other}");
        assert!(shell_args(other, false).is_empty(), "{other}");
    }
}

#[test]
fn parses_ps_tpgid_output_for_foreground_groups() {
    assert_eq!(parse_ps_tpgid_output("  4321\n"), Some(4321));
    assert_eq!(parse_ps_tpgid_output("0\n"), None);
    assert_eq!(parse_ps_tpgid_output("-1\n"), None);
    assert_eq!(parse_ps_tpgid_output(""), None);
    assert_eq!(parse_ps_tpgid_output("tpgid"), None);
}

// Not on Windows: a console has no foreground process group.
#[cfg(unix)]
#[tokio::test]
async fn reads_foreground_process_group_for_live_pty_child() {
    let cwd = std::env::current_dir().unwrap();
    let (pty, _rx) = crate::pty::PtyHandle::spawn(
        Path::new("/bin/sh"),
        &["-c".into(), "sleep 600".into()],
        &cwd,
        &[("PATH".into(), "/usr/bin:/bin".into())],
        crate::viewers::Grid { cols: 80, rows: 24 },
    )
    .unwrap();
    let tpgid = read_foreground_process_group(pty.pid).await;
    assert!(
        tpgid.is_some_and(|g| g > 0),
        "expected valid tpgid, got {tpgid:?}"
    );
    let _ = signal_process(pty.pid, Signal::SIGKILL);
}
