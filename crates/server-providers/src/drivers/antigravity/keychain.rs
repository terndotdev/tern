//! The user's own agy sign-in in the macOS login Keychain, read for the existing mode
//! (`readLocalAgyAuth` in tern's bridge). Other platforms keep it in a file under `~/.gemini`,
//! which the check reads either way.

use super::probe::KeychainReader;

/// What reads agy's Keychain entry, on a Mac; elsewhere none, since agy keeps no entry there.
pub fn login_keychain() -> Option<KeychainReader> {
    platform::reader()
}

#[cfg(target_os = "macos")]
mod platform {
    use std::process::Stdio;
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::io::AsyncReadExt;

    use super::KeychainReader;

    /// The absolute path the user's "Always Allow" is recorded for; another requester, such as
    /// a Security.framework call, would ask again.
    const SECURITY: &str = "/usr/bin/security";
    const TIMEOUT: Duration = Duration::from_secs(5);
    const OUTPUT_LIMIT: u64 = 256 * 1024;

    pub(super) fn reader() -> Option<KeychainReader> {
        Some(Arc::new(|| Box::pin(read())))
    }

    /// `security find-generic-password -s gemini -a antigravity -w`; none when it fails, runs
    /// long or answers more than a sign-in holds.
    async fn read() -> Option<String> {
        let run = async {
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
        };
        tokio::time::timeout(TIMEOUT, run).await.ok().flatten()
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::KeychainReader;

    pub(super) fn reader() -> Option<KeychainReader> {
        None
    }
}
