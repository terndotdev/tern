//! The Claude Code config folders tern makes for the Claude accounts other
//! than the default one, in `claude-profiles` in tern's folder: making one,
//! linking what it shares, reading which account it is signed in to, and
//! signing it out. What a folder shares is decided in
//! [`crate::claude_folders`]; the design is in `docs/accounts.md`.
//!
//! tern never reads or writes a Claude credential: each folder is signed in
//! and out with Claude Code's own `claude auth login` and `claude auth
//! logout`, which keep the sign-in where Claude Code always does.
//!
//! Everything here blocks, so it runs off the UI thread.

mod links;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use tern_core::dirs;

use crate::claude_accounts::{self as logic, AccountError, Identity};
use crate::claude_folders::{self as folders, Share};
use links::{Links, private_dir};

/// The folder that holds the accounts' folders.
pub fn profiles_dir() -> Option<PathBuf> {
    Some(dirs::data()?.join(folders::PROFILES))
}

/// Account folder `name`, refusing a name that is not one tern makes.
pub fn profile_path(name: &str) -> Result<PathBuf, AccountError> {
    folders::profile_path(profiles_dir().as_deref(), name)
}

/// The account the Claude Code config file `config` names, `None` when it
/// names none or is not there.
pub fn identity_in(config: &Path) -> Result<Option<Identity>, AccountError> {
    match fs::read_to_string(config) {
        Ok(text) => Ok(logic::identity(&text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// The account the Claude Code config file `config` names, as
/// [`identity_in`] reads it, but an error when the file is there and does
/// not read as JSON, as while Claude Code writes it.
pub fn identity_read(config: &Path) -> Result<Option<Identity>, AccountError> {
    let text = match fs::read_to_string(config) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if serde_json::from_str::<serde_json::Value>(&text).is_err() {
        return Err(AccountError::Failed(format!(
            "{} is not JSON",
            config.display()
        )));
    }
    Ok(logic::identity(&text))
}

/// Links what a folder shares from `default_home` into `folder` that it
/// does not have yet. An entry the folder has of its own, as one Claude
/// Code made before the link, is left as it is. Run when a folder is made
/// and before Claude switches to it, so content the user added to the
/// default home since is shared too.
pub fn share(folder: &Path, default_home: &Path) -> Result<(), AccountError> {
    let mut links = Links::of(folder)?;
    for (name, share) in folders::SHARED {
        let source = default_home.join(name);
        let target = folder.join(name);
        if target.symlink_metadata().is_ok() {
            links.mend(name, &source, &target)?;
            continue;
        }
        match share {
            Share::Content if !source.exists() => continue,
            Share::Content => {}
            // Made in the default home first, so both folders write the
            // same sessions from the start.
            Share::Sessions => private_dir().recursive(true).create(&source)?,
        }
        links.make(name, &source, &target)?;
    }
    Ok(())
}

/// Brings what Claude Code changed in `folder`, which it leaves, to the
/// default home, where the two do not share a file through a link.
pub fn bring_back(folder: &Path, default_home: &Path) -> Result<(), AccountError> {
    let links = Links::of(folder)?;
    for (name, _) in folders::SHARED {
        links.mend(name, &default_home.join(name), &folder.join(name))?;
    }
    Ok(())
}

/// Makes a new account folder that shares from `default_home`, readable
/// only by the user. Returns its name.
pub fn make_folder(default_home: &Path) -> Result<String, AccountError> {
    let profiles = profiles_dir().ok_or_else(|| AccountError::Failed(dirs::UNKNOWN.to_owned()))?;
    private_dir().recursive(true).create(&profiles)?;
    let mut name = folders::new_folder(Timestamp::now());
    let mut tries = 0;
    let folder = loop {
        let folder = profiles.join(&name);
        match private_dir().create(&folder) {
            Ok(()) => break folder,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && tries < 5 => {
                tries += 1;
                name = format!("{}-{tries}", folders::new_folder(Timestamp::now()));
            }
            Err(error) => return Err(error.into()),
        }
    };
    if let Err(error) = share(&folder, default_home) {
        let _ = remove_folder(&name);
        return Err(error);
    }
    Ok(name)
}

/// Removes account folder `name`, and only it: the links in it go, never
/// what they point to.
pub fn remove_folder(name: &str) -> Result<(), AccountError> {
    let folder = profile_path(name)?;
    match fs::symlink_metadata(&folder) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        // `remove_dir_all` takes a link out without following it.
        Ok(_) => Ok(fs::remove_dir_all(&folder)?),
    }
}

/// `binary auth logout` in `folder`, with `binary` found through the user's
/// login shell, as the server's terminal finds it.
#[cfg(unix)]
fn logout_by_name(binary: &str, folder: &Path) -> Command {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
    logout_in_shell(&shell, binary, folder)
}

/// The command names the folder itself: the shell reads the user's profile
/// first, and a `CLAUDE_CONFIG_DIR` exported there would take the place of
/// one in the environment it was started with.
#[cfg(unix)]
fn logout_in_shell(shell: &str, binary: &str, folder: &Path) -> Command {
    const LOGOUT: &str = concat!(
        "exec env -u CLAUDE_SECURESTORAGE_CONFIG_DIR ",
        r#"CLAUDE_CONFIG_DIR="$1" ANTHROPIC_CONFIG_DIR="$1" "$0" auth logout"#,
    );
    let mut command = Command::new(shell);
    command.args(["-l", "-c", LOGOUT, binary]).arg(folder);
    command
}

/// `binary auth logout`, with `binary` found on `PATH`, npm's `claude.cmd`
/// too, or where Anthropic's installer puts it.
#[cfg(windows)]
fn logout_by_name(binary: &str, _: &Path) -> Command {
    use tern_core::cli;

    let path = std::env::var("PATH").ok();
    let installed = dirs::home().map(|home| home.join(".local").join("bin").join("claude.exe"));
    let found = cli::candidates(binary, None, path.as_deref(), None, installed)
        .into_iter()
        .find(|candidate| cli::is_executable(candidate));
    let mut command = Command::new(found.unwrap_or_else(|| binary.into()));
    command.args(["auth", "logout"]);
    command
}

/// `binary auth logout`, which signs out `folder` alone.
///
/// Claude Code keeps two things that `CLAUDE_CONFIG_DIR` does not tell apart:
/// a Claude Console sign-in, which is in `ANTHROPIC_CONFIG_DIR`, and every
/// sign-in when `CLAUDE_SECURESTORAGE_CONFIG_DIR` names one place for them.
/// A sign-out with either would reach the user's own.
fn logout_command(binary: &str, folder: &Path) -> Result<Command, AccountError> {
    let mut command = if binary.contains(std::path::is_separator) {
        let mut command = Command::new(folders::expand(binary, &home()?));
        command.args(["auth", "logout"]);
        command
    } else {
        logout_by_name(binary, folder)
    };
    command
        .env("CLAUDE_CONFIG_DIR", folder)
        .env("ANTHROPIC_CONFIG_DIR", folder)
        .env_remove("CLAUDE_SECURESTORAGE_CONFIG_DIR");
    Ok(command)
}

/// How long `claude auth logout` may take before tern stops it.
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(30);

/// Signs folder `folder` out with Claude Code's own `claude auth logout`,
/// with `binary`, the path the user set or `claude` on their `PATH`, so
/// Claude Code removes the sign-in it keeps. It counts as done once the
/// folder's `.claude.json` names no account.
pub fn logout(folder: &Path, binary: &str) -> Result<(), AccountError> {
    let mut command = logout_command(binary, folder)?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| AccountError::LogoutFailed(error.to_string()))?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > LOGOUT_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(AccountError::LogoutFailed(format!(
                "it did not finish in {} seconds",
                LOGOUT_TIMEOUT.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut said = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = std::io::Read::read_to_string(&mut stderr, &mut said);
    }
    let still = identity_in(&folder.join(".claude.json"))?;
    match (status.success(), still) {
        (true, None) => Ok(()),
        (_, Some(_)) if said.trim().is_empty() => Err(AccountError::LogoutFailed(format!(
            "the folder is still signed in ({status})"
        ))),
        _ => Err(AccountError::LogoutFailed(said.trim().to_owned())),
    }
}

fn home() -> Result<PathBuf, AccountError> {
    dirs::home().ok_or_else(|| AccountError::Failed(dirs::UNKNOWN.to_owned()))
}

/// Signs folder `name` out with Claude Code and removes it. A folder that
/// names no account has no sign-in to remove.
pub fn discard_folder(name: &str, binary: &str) -> Result<(), AccountError> {
    let folder = profile_path(name)?;
    if folder.symlink_metadata().is_err() {
        return Ok(());
    }
    if identity_in(&folder.join(".claude.json"))?.is_some() {
        logout(&folder, binary)?;
    }
    remove_folder(name)
}

/// Signs folder `name`, which Claude runs in, out with Claude Code when the
/// user signed in to another account there than `account`, whose folder it
/// is. The folder stays, since Claude runs in it.
pub fn keep_account_in(name: &str, account: &str, binary: &str) -> Result<(), AccountError> {
    let folder = profile_path(name)?;
    match identity_read(&folder.join(".claude.json"))? {
        Some(named) if named.id != account => {
            logout(&folder, binary)?;
            Err(AccountError::SignedInToAnother {
                other: named.shown_name(),
            })
        }
        Some(_) | None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_shares_content_and_sessions_and_keeps_its_own() {
        let scratch = tempfile::tempdir().unwrap();
        // Windows takes this `/` too, but a junction's own path may not hold one.
        let home = scratch.path().join("user/home");
        let folder = scratch.path().join("folder");
        fs::create_dir_all(home.join("skills")).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(home.join("CLAUDE.md"), "default").unwrap();
        fs::write(home.join("settings.json"), "{}").unwrap();
        fs::write(folder.join("CLAUDE.md"), "own").unwrap();

        share(&folder, &home).unwrap();
        // Again, as before every switch.
        share(&folder, &home).unwrap();

        fs::write(home.join("skills/one.md"), "skill").unwrap();
        assert!(folder.join("skills/one.md").exists());
        assert_eq!(fs::read_to_string(folder.join("CLAUDE.md")).unwrap(), "own");
        // Content the default home does not have is not linked, but the
        // folder `--resume` reads is made there first.
        assert!(folder.join("agents").symlink_metadata().is_err());
        assert!(home.join("projects").is_dir());
        fs::write(folder.join("projects/session.jsonl"), "{}").unwrap();
        assert!(home.join("projects/session.jsonl").exists());
        // The folder's settings are the default home's, whoever writes them.
        assert_eq!(
            fs::read_to_string(folder.join("settings.json")).unwrap(),
            "{}"
        );
        fs::write(folder.join("settings.json"), r#"{"a":1}"#).unwrap();
        bring_back(&folder, &home).unwrap();
        assert_eq!(
            fs::read_to_string(home.join("settings.json")).unwrap(),
            r#"{"a":1}"#
        );
        assert!(folder.join(".claude.json").symlink_metadata().is_err());

        // The links go with the folder, never what they lead to.
        fs::remove_dir_all(&folder).unwrap();
        assert!(home.join("skills/one.md").exists());
        assert!(home.join("projects/session.jsonl").exists());
        assert!(home.join("settings.json").exists());
    }

    #[test]
    fn a_half_written_config_is_not_read_as_signed_out() {
        let scratch = tempfile::tempdir().unwrap();
        let config = scratch.path().join(".claude.json");
        assert_eq!(identity_read(&config).unwrap(), None);
        fs::write(&config, r#"{"oauthAccount": {"accountUu"#).unwrap();
        assert!(identity_read(&config).is_err());
        fs::write(&config, r#"{"oauthAccount": {"accountUuid": "one"}}"#).unwrap();
        assert_eq!(identity_read(&config).unwrap().unwrap().id, "one");
    }

    // A sign-out of a folder signed the user out of their own Claude Code.
    #[test]
    fn a_sign_out_reaches_no_sign_in_but_the_folders() {
        let folder = Path::new("account-1");
        for binary in ["claude", &format!("bin{}claude", std::path::MAIN_SEPARATOR)] {
            let command = logout_command(binary, folder).unwrap();
            let set = |name: &str| {
                let mut variables = command.get_envs();
                let (_, value) = variables.find(|(known, _)| *known == name).unwrap();
                value.map(Path::new)
            };
            assert_eq!(set("CLAUDE_CONFIG_DIR"), Some(folder));
            assert_eq!(set("ANTHROPIC_CONFIG_DIR"), Some(folder));
            assert_eq!(set("CLAUDE_SECURESTORAGE_CONFIG_DIR"), None);
        }
    }

    // Not on Windows: it has no login shell.
    #[cfg(unix)]
    #[test]
    fn a_profile_that_names_a_folder_does_not_change_which_is_signed_out() {
        use std::os::unix::fs::PermissionsExt as _;

        let scratch = tempfile::tempdir().unwrap();
        let (home, binary) = (scratch.path().join("home"), scratch.path().join("claude"));
        fs::create_dir(&home).unwrap();
        let profile = "export CLAUDE_CONFIG_DIR=/own ANTHROPIC_CONFIG_DIR=/own \
                       CLAUDE_SECURESTORAGE_CONFIG_DIR=/own\n";
        fs::write(home.join(".profile"), profile).unwrap();
        let says = "#!/bin/sh\necho \"$*|$CLAUDE_CONFIG_DIR|$ANTHROPIC_CONFIG_DIR|\
                    ${CLAUDE_SECURESTORAGE_CONFIG_DIR-none}\"\n";
        fs::write(&binary, says).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();

        let folder = Path::new("/the account's folder");
        let said = logout_in_shell("/bin/sh", binary.to_str().unwrap(), folder)
            .env("HOME", &home)
            .output()
            .unwrap();
        let folder = folder.display();
        assert_eq!(
            String::from_utf8(said.stdout).unwrap(),
            format!("auth logout|{folder}|{folder}|none\n")
        );
    }

    #[test]
    fn only_a_folder_tern_names_is_ever_reached() {
        assert!(profile_path("../../.claude").is_err());
        assert!(profile_path("").is_err());
    }
}
