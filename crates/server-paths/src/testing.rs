//! Paths of the OS a test runs on, links, and files that others may use.

use std::io;
use std::path::Path;

/// `path`, written as macOS and Linux write it, as an absolute path of this
/// OS: `/work/a.ts` is `C:\work\a.ts` on Windows.
pub fn local(path: &str) -> String {
    if cfg!(windows) && path.starts_with('/') {
        crate::resolve(&[r"C:\", path]).unwrap_or_else(|| path.to_owned())
    } else {
        path.to_owned()
    }
}

/// Makes `link` lead to a file or folder at `target`, and never a second name of a file. Windows
/// lets anyone link a folder, and a file only in Developer Mode or as an administrator, which CI's
/// runners are. Without that right it fails and says so, and the test with it.
pub fn link(target: &Path, link: &Path) -> io::Result<()> {
    crate::links::make_lasting(target, link).map_err(|error| {
        if crate::links::needs_developer_mode(&error) {
            io::Error::new(
                error.kind(),
                "Windows lets this account link no file. Turn on Developer Mode in Windows Settings, or run the test as an administrator.",
            )
        } else {
            error
        }
    })
}

/// Lets every user of the computer read a file or folder, and change it too when `change` says so.
#[cfg(unix)]
pub fn let_others_in(path: &Path, change: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = std::fs::metadata(path)?.permissions();
    let own = permissions.mode() & if change { 0o700 } else { 0o500 };
    permissions.set_mode(permissions.mode() | own >> 3 | own >> 6);
    std::fs::set_permissions(path, permissions)
}

/// Lets every user of the computer read a file or folder, and change it too when `change` says so.
#[cfg(windows)]
pub fn let_others_in(path: &Path, change: bool) -> io::Result<()> {
    let inherited = if path.is_dir() { "(OI)(CI)" } else { "" };
    let rights = if change { "M" } else { "R" };
    let output = std::process::Command::new("icacls")
        .arg(path)
        .arg("/grant")
        // Everyone, by the number every language of Windows knows.
        .arg(format!("*S-1-1-0:{inherited}{rights}"))
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
    }
}
