use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// `env` looks for Python on the `PATH` the program gets, which may hold stand-ins alone, so the
/// first line names the Python found here instead.
pub(super) fn contents(script: &str) -> io::Result<Vec<u8>> {
    let Some(rest) = script.strip_prefix("#!/usr/bin/env python3\n") else {
        return Ok(script.as_bytes().to_vec());
    };
    Ok(format!("#!{}\n{rest}", python()?.display()).into_bytes())
}

pub(super) fn python() -> io::Result<PathBuf> {
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .map(|folder| folder.join("python3"))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Install Python 3 and put it on PATH.",
            )
        })
}

pub(super) fn allow_running(program: &Path) -> io::Result<()> {
    std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755))
}
