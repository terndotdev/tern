//! Read the existing agy sign-in without prompting or changing the credential store.

use super::probe::KeychainReader;

#[cfg(target_os = "linux")]
#[path = "keychain/linux.rs"]
mod platform;

#[cfg(any(windows, test))]
mod windows;
#[cfg(windows)]
use windows as platform;

#[cfg(any(target_os = "macos", target_os = "linux"))]
const OUTPUT_LIMIT: u64 = 256 * 1024;

/// A provider environment cannot turn the server's keychain access back on.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn login_keychain() -> Option<KeychainReader> {
    if std::env::var("TERN_KEYCHAIN").as_deref() == Ok("off") {
        return None;
    }
    Some(std::sync::Arc::new(|| Box::pin(platform::read())))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn login_keychain() -> Option<KeychainReader> {
    None
}

#[cfg(target_os = "macos")]
mod platform {
    use super::OUTPUT_LIMIT;
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    /// The absolute path the user's "Always Allow" is recorded for; another requester, such as
    /// a Security.framework call, would ask again.
    const SECURITY: &str = "/usr/bin/security";

    /// `security find-generic-password -s gemini -a antigravity -w`; none when it fails, runs
    /// long or answers more than a sign-in holds.
    pub(super) async fn read() -> Option<String> {
        let mut child = tokio::process::Command::new(SECURITY)
            .args([
                "find-generic-password",
                "-s",
                "gemini",
                "-a",
                "antigravity",
                "-w",
            ])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut stdout = Vec::new();
        let pipe = child.stdout.take()?;
        pipe.take(OUTPUT_LIMIT + 1)
            .read_to_end(&mut stdout)
            .await
            .ok()?;
        let status = child.wait().await.ok()?;
        let whole = stdout.len() as u64 <= OUTPUT_LIMIT;
        (status.success() && whole).then(|| String::from_utf8_lossy(&stdout).into_owned())
    }
}
