use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

pub(super) fn contents(script: &str) -> io::Result<Vec<u8>> {
    Ok(script.as_bytes().to_vec())
}

pub(super) fn allow_running(program: &Path) -> io::Result<()> {
    std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755))
}
