use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

use crate::{Directory, application_support};

pub(super) fn directory(kind: Directory, env: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    let (variable, fallback) = match kind {
        Directory::Config => ("XDG_CONFIG_HOME", ".config"),
        Directory::Data => ("XDG_DATA_HOME", ".local/share"),
        Directory::State => ("XDG_STATE_HOME", ".local/state"),
    };
    let base = env(variable)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            Some(
                env("HOME")
                    .filter(|home| home.is_absolute())?
                    .join(fallback),
            )
        })?;
    Some(base.join("tern"))
}

const LEGACY_FILES: &[(Directory, &[&str])] = &[
    (
        Directory::Data,
        &[
            "tokens.json",
            "claude-credentials.json",
            "claude-accounts.json",
        ],
    ),
    (
        Directory::Config,
        &["server.json", "settings.json", "muted-threads.json"],
    ),
    (
        Directory::State,
        &[
            "window.json",
            "local-server.log",
            "tern-server.log",
            "claude-switch.log",
            "claude-switch.log.1",
        ],
    ),
];

/// Imports files written by Linux builds that used the macOS directory.
/// An upgrade can be retried before the client starts reading its settings.
/// Keep originals for rollback, but never restore a forgotten credential
/// from them on a subsequent launch.
pub fn migrate_legacy() -> io::Result<()> {
    if let Some(source) = application_support().filter(|path| path.is_absolute()) {
        migrate(&source, Directory::path)?;
    }
    Ok(())
}

fn link_legacy_server(server: &Path, data: &Path) -> io::Result<()> {
    fs::create_dir_all(data)?;
    match std::os::unix::fs::symlink(server, data.join("server")) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

fn migrate(source: &Path, resolve: impl Fn(Directory) -> Option<PathBuf>) -> io::Result<()> {
    let lock = match File::open(source) {
        Ok(dir) => dir,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let marker = source.join(".xdg-imported-v1");
    lock.lock()?;
    // Older Linux builds may already own a database. Keep its WAL, owner
    // lock and absolute paths together even if the old server is still open.
    // A separate marker also covers homes that imported their settings before
    // the client began running its own server.
    let server_marker = source.join(".xdg-server-imported-v1");
    let server = source.join("server");
    if !server_marker.try_exists()? && server.join("userdata/statev2.sqlite").try_exists()? {
        let data = resolve(Directory::Data)
            .ok_or_else(|| io::Error::other("missing XDG data directory"))?;
        link_legacy_server(&server, &data)?;
        File::create_new(server_marker)?;
    }
    if marker.try_exists()? {
        return Ok(());
    }
    let mut found = false;
    for &(directory, names) in LEGACY_FILES {
        for name in names {
            let old = source.join(name);
            if !old.try_exists()? {
                continue;
            }
            let dir =
                resolve(directory).ok_or_else(|| io::Error::other("missing XDG directory"))?;
            import(&old, &dir, name)
                .map_err(|err| io::Error::new(err.kind(), format!("{}: {err}", old.display())))?;
            found = true;
        }
    }
    if found {
        File::create_new(marker)?;
    }
    Ok(())
}

fn import(old: &Path, dir: &Path, name: &str) -> io::Result<()> {
    let new = dir.join(name);
    match fs::metadata(&new) {
        Ok(meta) if meta.is_file() => return Ok(()),
        Ok(_) => return Err(io::Error::other(format!("{} is not a file", new.display()))),
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    if !fs::metadata(old)?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "expected a regular file",
        ));
    }
    fs::create_dir_all(dir)?;
    // Stage on the destination filesystem. Even an old server.json may
    // contain an inline token, so every copy starts private (0600).
    let mut copy = NamedTempFile::new_in(dir)?;
    io::copy(&mut File::open(old)?, copy.as_file_mut())?;
    copy.as_file().sync_all()?;
    match copy.persist_noclobber(&new) {
        Ok(_) => Ok(()),
        Err(err) if err.error.kind() == ErrorKind::AlreadyExists && new.is_file() => Ok(()),
        Err(err) => Err(err.error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn legacy_server_is_imported_once_even_if_settings_were_already_imported() {
        let tmp = tempfile::tempdir().unwrap();
        let legacy = tmp.path().join("legacy");
        let server = legacy.join("server");
        let data = tmp.path().join("data");
        fs::create_dir_all(server.join("userdata")).unwrap();
        fs::write(server.join("userdata/statev2.sqlite"), "existing database").unwrap();
        File::create(legacy.join(".xdg-imported-v1")).unwrap();
        migrate(&legacy, |_| Some(data.clone())).unwrap();
        assert_eq!(data.join("server").canonicalize().unwrap(), server);
        fs::remove_file(data.join("server")).unwrap();
        migrate(&legacy, |_| Some(data.clone())).unwrap();
        assert!(!data.join("server").exists());

        fs::create_dir(data.join("server")).unwrap();
        link_legacy_server(&server, &data).unwrap();
        assert!(!data.join("server").is_symlink());
    }

    #[test]
    fn only_absolute_xdg_overrides_replace_the_home_defaults() {
        for (kind, key, default) in [
            (
                Directory::Config,
                "XDG_CONFIG_HOME",
                "/home/test/.config/tern",
            ),
            (
                Directory::Data,
                "XDG_DATA_HOME",
                "/home/test/.local/share/tern",
            ),
            (
                Directory::State,
                "XDG_STATE_HOME",
                "/home/test/.local/state/tern",
            ),
        ] {
            for value in [None, Some(""), Some("relative")] {
                let result = directory(kind, |var| match var {
                    "HOME" => Some("/home/test".into()),
                    name if name == key => value.map(PathBuf::from),
                    _ => None,
                });
                assert_eq!(result, Some(default.into()));
            }
            assert_eq!(
                directory(kind, |var| (var == key).then(|| "/elsewhere".into())),
                Some("/elsewhere/tern".into())
            );
        }
    }

    #[test]
    fn interrupted_import_preserves_new_files_and_does_not_revive_removed_tokens() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("legacy");
        let config = tmp.path().join("config");
        let data = tmp.path().join("data");
        let state = tmp.path().join("state");
        let resolve = |dir| {
            Some(match dir {
                Directory::Config => config.clone(),
                Directory::Data => data.clone(),
                Directory::State => state.clone(),
            })
        };
        fs::create_dir(&old).unwrap();
        fs::write(old.join("queue.json"), "queue").unwrap();
        migrate(&old, resolve).unwrap();
        assert!(!data.exists());
        assert!(!old.join(".xdg-imported-v1").exists());

        fs::write(old.join("tokens.json"), "old tokens").unwrap();
        fs::write(old.join("server.json"), "server addresses").unwrap();
        fs::write(old.join("settings.json"), "old settings").unwrap();
        fs::write(old.join("claude-switch.log.1"), "rotated log").unwrap();
        fs::write(&config, "unusable directory").unwrap();
        assert!(migrate(&old, resolve).is_err());
        let tokens = data.join("tokens.json");
        assert_eq!(fs::read_to_string(&tokens).unwrap(), "old tokens");
        assert_eq!(
            fs::metadata(&tokens).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!old.join(".xdg-imported-v1").exists());

        fs::remove_file(&config).unwrap();
        fs::create_dir(&config).unwrap();
        fs::write(config.join("settings.json"), "new settings").unwrap();
        migrate(&old, resolve).unwrap();
        assert_eq!(
            fs::read_to_string(config.join("settings.json")).unwrap(),
            "new settings"
        );
        assert_eq!(
            fs::read_to_string(config.join("server.json")).unwrap(),
            "server addresses"
        );
        assert_eq!(
            fs::read_to_string(state.join("claude-switch.log.1")).unwrap(),
            "rotated log"
        );
        assert!(!data.join("queue.json").exists());
        assert_eq!(fs::read_to_string(old.join("queue.json")).unwrap(), "queue");

        fs::remove_file(&tokens).unwrap();
        migrate(&old, resolve).unwrap();
        assert!(!tokens.exists());
    }
}
