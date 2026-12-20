//! The Claude Code config folders tern makes for the Claude accounts other
//! than the default one, in `claude-profiles` in tern's folder: making one,
//! linking what it shares, reading which account it is signed in to, and
//! signing it out. What a folder shares is decided in
//! `tern_providers::claude_folders`; the design is in `docs/accounts.md`.
//!
//! tern never reads or writes a Claude credential: each folder is signed in
//! and out with Claude Code's own `claude auth login` and `claude auth
//! logout`, which keep the sign-in where Claude Code always does.
//!
//! Everything here blocks, so it runs off the UI thread.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use tern_providers::claude_accounts::{self as logic, AccountError, Identity};
use tern_providers::claude_folders::{self as folders, Share};

use tern_connections::saved;

/// The folder that holds the accounts' folders.
pub fn profiles_dir() -> Option<PathBuf> {
    Some(saved::dir()?.join(folders::PROFILES))
}

/// Account folder `name`, refusing a name that is not one tern makes.
pub fn profile_path(name: &str) -> Result<PathBuf, AccountError> {
    if !folders::valid_folder(name) {
        return Err(AccountError::Failed(format!(
            "{name} is not an account folder"
        )));
    }
    let dir = profiles_dir().ok_or_else(|| AccountError::Failed("HOME is not set".to_owned()))?;
    Ok(dir.join(name))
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

#[cfg(unix)]
mod platform {
    use std::fs::DirBuilder;
    use std::os::unix::fs::DirBuilderExt as _;
    use std::path::Path;

    /// A folder only the user can enter: mode 0700.
    pub(super) fn private_dir() -> DirBuilder {
        let mut builder = DirBuilder::new();
        builder.mode(0o700);
        builder
    }

    pub(super) fn link(source: &Path, target: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(source, target)
    }
}

// Windows lets only Developer Mode or an administrator make a link, so an
// account folder cannot share the default one's content there yet (#1219).
// A folder takes its parent's access list, which in the user's profile lets
// in only the user, SYSTEM and administrators.
#[cfg(windows)]
mod platform {
    use std::fs::DirBuilder;
    use std::path::Path;

    pub(super) fn private_dir() -> DirBuilder {
        DirBuilder::new()
    }

    pub(super) fn link(_source: &Path, _target: &Path) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "More than one Claude account is not available on Windows yet.",
        ))
    }
}

/// Links what a folder shares from `default_home` into `folder` that it
/// does not have yet. An entry the folder has of its own, as one Claude
/// Code made before the link, is left as it is. Run when a folder is made
/// and before Claude switches to it, so content the user added to the
/// default home since is shared too.
pub fn share(folder: &Path, default_home: &Path) -> Result<(), AccountError> {
    for (name, share) in folders::SHARED {
        let source = default_home.join(name);
        let target = folder.join(name);
        if target.symlink_metadata().is_ok() {
            continue;
        }
        match share {
            Share::Content if !source.exists() => continue,
            Share::Content => {}
            // Made in the default home first, so both folders write the
            // same sessions from the start.
            Share::Sessions => platform::private_dir().recursive(true).create(&source)?,
        }
        platform::link(&source, &target)?;
    }
    Ok(())
}

/// Makes a new account folder that shares from `default_home`, readable
/// only by the user. Returns its name.
pub fn make_folder(default_home: &Path) -> Result<String, AccountError> {
    let profiles =
        profiles_dir().ok_or_else(|| AccountError::Failed("HOME is not set".to_owned()))?;
    platform::private_dir().recursive(true).create(&profiles)?;
    let mut name = folders::new_folder(Timestamp::now());
    let mut tries = 0;
    let folder = loop {
        let folder = profiles.join(&name);
        match platform::private_dir().create(&folder) {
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

/// How long `claude auth logout` may take before tern stops it.
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(30);

/// Signs folder `folder` out with Claude Code's own `claude auth logout`,
/// with `binary`, the path the user set or `claude` on their `PATH`, so
/// Claude Code removes the sign-in it keeps. A bare name is found through
/// the user's login shell, as the server's terminal finds it. It counts as
/// done once the folder's `.claude.json` names no account.
pub fn logout(folder: &Path, binary: &str) -> Result<(), AccountError> {
    let mut command = if binary.contains('/') {
        let mut command = Command::new(folders::expand(binary, &home()?));
        command.args(["auth", "logout"]);
        command
    } else {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
        let mut command = Command::new(shell);
        command.args(["-l", "-c", r#"exec "$0" auth logout"#, binary]);
        command
    };
    command
        .env("CLAUDE_CONFIG_DIR", folder)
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
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| AccountError::Failed("HOME is not set".to_owned()))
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

#[cfg(test)]
mod tests {
    use super::*;

    // Windows makes no links yet (`platform` above).
    #[cfg(unix)]
    #[test]
    fn a_folder_shares_content_and_sessions_and_keeps_its_own() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let folder = scratch.path().join("folder");
        fs::create_dir_all(home.join("skills")).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(home.join("CLAUDE.md"), "default").unwrap();
        fs::write(folder.join("CLAUDE.md"), "own").unwrap();

        share(&folder, &home).unwrap();
        // Again, as before every switch.
        share(&folder, &home).unwrap();

        assert_eq!(
            fs::read_link(folder.join("skills")).unwrap(),
            home.join("skills")
        );
        assert_eq!(fs::read_to_string(folder.join("CLAUDE.md")).unwrap(), "own");
        // Content the default home does not have is not linked, but the
        // folder `--resume` reads is made there first.
        assert!(folder.join("agents").symlink_metadata().is_err());
        assert!(home.join("projects").is_dir());
        assert_eq!(
            fs::read_link(folder.join("projects")).unwrap(),
            home.join("projects")
        );
        assert!(folder.join(".claude.json").symlink_metadata().is_err());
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

    #[test]
    fn only_a_folder_tern_names_is_ever_reached() {
        assert!(profile_path("../../.claude").is_err());
        assert!(profile_path("").is_err());
    }
}
