//! Paths of the OS a test runs on.

/// `path`, written as macOS and Linux write it, as an absolute path of this
/// OS: `/work/a.ts` is `C:\work\a.ts` on Windows.
pub fn local(path: &str) -> String {
    if cfg!(windows) && path.starts_with('/') {
        crate::resolve(&[r"C:\", path]).unwrap_or_else(|| path.to_owned())
    } else {
        path.to_owned()
    }
}
