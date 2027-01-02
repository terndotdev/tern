//! The Claude Code config folders of the Claude accounts: the default home,
//! which is the Claude instance's own and tern never changes, and the
//! folders tern makes for the other accounts, `claude-profiles/<folder>` in
//! tern's folder. Claude runs in one of them through the instance's
//! `homePath`, which Claude Code takes as `CLAUDE_CONFIG_DIR`.
//!
//! A folder tern makes links the user's own Claude Code content and the
//! sessions from the default home, so the same skills and settings apply
//! and a session resumes in another folder after a switch. Everything else
//! in it, the sign-in among it, stays its own. The design is in
//! `docs/accounts.md`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf, is_separator};

use jiff::Timestamp;
use tern_core::dirs;

use crate::claude_accounts::AccountError;
use crate::claude_sign_in;
use crate::shell::Shell;

/// The folder in tern's folder that holds the accounts' folders.
pub const PROFILES: &str = "claude-profiles";

/// What a folder tern makes shares with the default home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Share {
    /// The user's own content, linked when the default home has it.
    Content,
    /// Where Claude Code keeps sessions and what they ran. `--resume` reads
    /// a session's transcript from `projects`, with its file history, shell
    /// snapshots and todos beside it, so these are linked always, made in
    /// the default home first when it has none yet.
    Sessions,
}

/// The entries a folder links from the default home, and how.
///
/// Claude Code's runtime state stays in each folder: `.claude.json`, the
/// sign-in (`.credentials.json` on Linux, a Keychain item per folder on
/// macOS), `history.jsonl`, `sessions` (the running processes), `statsig`,
/// `ide`, `debug`, caches and the like. Orca's `claude-profile-provisioning`
/// and `claude-profile-history` share the same way.
pub const SHARED: [(&str, Share); 16] = [
    ("CLAUDE.md", Share::Content),
    ("settings.json", Share::Content),
    ("keybindings.json", Share::Content),
    ("skills", Share::Content),
    ("agents", Share::Content),
    ("commands", Share::Content),
    ("plugins", Share::Content),
    ("output-styles", Share::Content),
    ("projects", Share::Sessions),
    ("session-env", Share::Sessions),
    ("file-history", Share::Sessions),
    ("shell-snapshots", Share::Sessions),
    ("todos", Share::Sessions),
    ("plans", Share::Sessions),
    ("tasks", Share::Sessions),
    ("paste-cache", Share::Sessions),
];

/// How a folder shares the entry `name` with the default home, or `None`
/// when it keeps its own.
pub fn share_of(name: &str) -> Option<Share> {
    SHARED
        .iter()
        .find(|(shared, _)| *shared == name)
        .map(|(_, share)| *share)
}

/// `path` with a leading `~` as `home`.
pub fn expand(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix('~') {
        Some("") => home.to_owned(),
        Some(rest) if rest.starts_with(is_separator) => {
            home.join(rest.trim_start_matches(is_separator))
        }
        _ => PathBuf::from(path),
    }
}

/// The default home's folder, where the user's Claude Code content lives:
/// the home the user set for the instance, else `CLAUDE_CONFIG_DIR` as the
/// server inherits it, else `~/.claude`.
pub fn default_home(home: &Path, home_path: Option<&str>, config_dir: Option<&OsStr>) -> PathBuf {
    match home_path.map(str::trim).filter(|path| !path.is_empty()) {
        Some(path) => expand(path, home),
        None => match config_dir.filter(|dir| !dir.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => home.join(".claude"),
        },
    }
}

/// The `.claude.json` of the default home, which names its account. With no
/// folder set, Claude Code keeps it beside `~/.claude`, not in it.
pub fn default_config(home: &Path, home_path: Option<&str>, config_dir: Option<&OsStr>) -> PathBuf {
    match home_path.map(str::trim).filter(|path| !path.is_empty()) {
        Some(path) => expand(path, home).join(".claude.json"),
        None => claude_sign_in::config_path(home, config_dir),
    }
}

/// The folder tern made that `home_path` names, when it names one in
/// `profiles`.
pub fn profile_of(home_path: &str, home: &Path, profiles: &Path) -> Option<String> {
    let path = expand(home_path.trim(), home);
    if path.parent()? != profiles {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    valid_folder(name).then(|| name.to_owned())
}

/// Whether `name` is a folder name tern makes, so a name read from a saved
/// list never reaches outside `profiles`.
pub fn valid_folder(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Account folder `name` in `profiles`, refusing a name that is not one tern
/// makes. `profiles` is `None` when the user's home folder is not known.
pub fn profile_path(profiles: Option<&Path>, name: &str) -> Result<PathBuf, AccountError> {
    if !valid_folder(name) {
        return Err(AccountError::Failed(format!(
            "{name} is not an account folder"
        )));
    }
    let profiles = profiles.ok_or_else(|| AccountError::Failed(dirs::UNKNOWN.to_owned()))?;
    Ok(profiles.join(name))
}

/// A name for a new folder, from when it is made.
pub fn new_folder(now: Timestamp) -> String {
    format!("account-{}", now.as_millisecond())
}

/// `command`, a Claude Code command line, as typed in `shell` to run it with
/// `folder` as its config folder.
pub fn in_folder(folder: &Path, command: &str, shell: Shell) -> String {
    shell.with_variable("CLAUDE_CONFIG_DIR", &folder.to_string_lossy(), command)
}

/// [`in_folder`] for a folder tern made, whose sign-in leaves the user's own
/// Claude Console sign-in alone. Claude Code keeps that one outside the
/// config folder, and removes it when it signs in to an account.
pub fn in_own_folder(folder: &Path, command: &str, shell: Shell) -> String {
    let command = shell.with_variable("ANTHROPIC_CONFIG_DIR", &folder.to_string_lossy(), command);
    in_folder(folder, &command, shell)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_shares_the_users_content_and_sessions_but_not_its_sign_in() {
        for content in [
            "CLAUDE.md",
            "settings.json",
            "skills",
            "agents",
            "commands",
            "plugins",
        ] {
            assert_eq!(share_of(content), Some(Share::Content), "{content}");
        }
        // What `--resume` reads in another folder.
        for sessions in ["projects", "file-history", "shell-snapshots", "todos"] {
            assert_eq!(share_of(sessions), Some(Share::Sessions), "{sessions}");
        }
        for own in [
            ".claude.json",
            ".credentials.json",
            "history.jsonl",
            "sessions",
            "statsig",
            "ide",
            "settings.local.json",
        ] {
            assert_eq!(share_of(own), None, "{own}");
        }
    }

    #[test]
    fn the_default_home_is_the_users_own() {
        let home = Path::new("/Users/me");
        assert_eq!(
            default_home(home, None, None),
            Path::new("/Users/me/.claude")
        );
        assert_eq!(
            default_config(home, None, None),
            Path::new("/Users/me/.claude.json")
        );
        let set = Some("~/claude-work");
        assert_eq!(
            default_home(home, set, None),
            Path::new("/Users/me/claude-work")
        );
        assert_eq!(
            default_config(home, set, None),
            Path::new("/Users/me/claude-work/.claude.json")
        );
        // The server's own `CLAUDE_CONFIG_DIR`, when the user set no home.
        let dir = Some(OsStr::new("/tmp/claude"));
        assert_eq!(default_home(home, Some(" "), dir), Path::new("/tmp/claude"));
        assert_eq!(
            default_config(home, None, dir),
            Path::new("/tmp/claude/.claude.json")
        );
    }

    #[test]
    fn only_a_folder_tern_made_is_a_profile() {
        let home = Path::new("/Users/me");
        let profiles = Path::new("/Users/me/tern/claude-profiles");
        assert_eq!(
            profile_of("/Users/me/tern/claude-profiles/account-1", home, profiles).as_deref(),
            Some("account-1")
        );
        assert_eq!(
            profile_of("~/tern/claude-profiles/account-1", home, profiles).as_deref(),
            Some("account-1")
        );
        assert_eq!(profile_of("/Users/me/.claude", home, profiles), None);
        assert_eq!(
            profile_of("/Users/me/tern/claude-profiles/a/b", home, profiles),
            None
        );
        assert_eq!(
            profile_of("/Users/me/tern/claude-profiles/..", home, profiles),
            None
        );
        assert!(valid_folder(&new_folder(Timestamp::UNIX_EPOCH)));
        assert!(!valid_folder("../x"));
    }

    #[test]
    fn the_sign_in_runs_with_the_folder_quoted() {
        let folder = Path::new("/Users/me/Library/Application Support/tern/claude-profiles/a");
        assert_eq!(
            in_folder(folder, "claude auth login", Shell::Posix),
            "CLAUDE_CONFIG_DIR='/Users/me/Library/Application Support/tern/claude-profiles/a' claude auth login"
        );
        assert_eq!(
            in_folder(Path::new("/it's"), "claude", Shell::Posix),
            r"CLAUDE_CONFIG_DIR='/it'\''s' claude"
        );
        assert_eq!(
            in_folder(
                Path::new(r"C:\Users\it's me\a"),
                "claude auth login",
                Shell::PowerShell
            ),
            r"$env:CLAUDE_CONFIG_DIR='C:\Users\it''s me\a'; claude auth login"
        );
    }
}
