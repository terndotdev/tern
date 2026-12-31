//! `agy acp --login` (`codeLogin` in upstream's driver): agy prints a Google link, reads the code
//! the person pastes back, and stores the sign-in where `agy acp` with the same arguments and
//! environment reads it.

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdout, Command};
use tokio::sync::oneshot;

const LINK_PREFIX: &str = "https://accounts.google.com/";

/// What a sign-in runs.
pub struct LoginLaunch<'a> {
    pub command: &'a Path,
    /// `agy`'s arguments up to `--login`.
    pub args: &'a [String],
    /// The complete environment.
    pub env: HashMap<String, String>,
    /// A temporary folder of this sign-in's own, which it runs in.
    pub cwd: &'a Path,
}

/// Runs the sign-in until agy ends, without a display so it prints the link instead of opening a
/// browser here. `link` gets each Google link agy prints and says whether it is this sign-in's;
/// `answer` is what the person pasted, checked. The error is for the person to read, never with
/// what agy printed.
pub async fn login(
    launch: LoginLaunch<'_>,
    answer: oneshot::Receiver<String>,
    link: impl FnMut(&str) -> bool,
) -> Result<(), &'static str> {
    let mut env = launch.env;
    env.remove("DISPLAY");
    env.remove("WAYLAND_DISPLAY");
    if let Err(error) = hide_browser(launch.cwd, &mut env) {
        tracing::warn!(%error, "agy may open the Google sign-in page on this computer as well");
    }
    let mut command = Command::new(launch.command);
    command
        .args(launch.args)
        .arg("--login")
        .current_dir(launch.cwd)
        .env_clear()
        .envs(&env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = tern_server_process::spawn(&mut command)
        .map_err(|_| "Could not start Antigravity sign-in.")?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let write = async {
        if let (Ok(answer), Some(mut stdin)) = (answer.await, stdin) {
            let _ = stdin.write_all(format!("{answer}\n").as_bytes()).await;
            let _ = stdin.flush().await;
        }
    };
    let drain = async {
        if let Some(mut stderr) = stderr {
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        }
    };
    // Stdout closes when agy exits, or a link that is not this sign-in's fails it first.
    let run = async {
        if let Some(stdout) = stdout {
            read_links(stdout, link).await?;
        }
        child
            .wait()
            .await
            .map_err(|_| "Antigravity sign-in stopped unexpectedly.")
    };
    tokio::pin!(run);
    let status = tokio::select! {
        status = &mut run => status?,
        _ = async { tokio::join!(write, drain) } => run.await?,
    };
    if status.success() {
        Ok(())
    } else {
        Err("Antigravity could not finish Google sign-in. Start sign-in again.")
    }
}

/// Gives `link` each Google link agy prints, until its output ends.
async fn read_links(
    stdout: ChildStdout,
    mut link: impl FnMut(&str) -> bool,
) -> Result<(), &'static str> {
    let mut lines = BufReader::new(stdout).lines();
    loop {
        match lines.next_line().await {
            Ok(Some(line)) => {
                let line = line.trim();
                if line.starts_with(LINK_PREFIX) && !link(line) {
                    return Err("Antigravity returned an invalid Google sign-in link.");
                }
            }
            Ok(None) => return Ok(()),
            Err(_) => {
                // Undecodable output carries no link; the rest is drained unread.
                let _ = lines.into_inner().read_to_end(&mut Vec::new()).await;
                return Ok(());
            }
        }
    }
}

/// Keeps agy from opening the link itself: the person may be at another computer or a phone, and
/// opens it from tern there. On macOS agy does so whatever the environment says, unless it seems
/// to run over SSH, and then an older one keeps the sign-in out of the Keychain. It finds the
/// program that opens a page on `PATH`, so ones that open nothing go first there.
#[cfg(unix)]
fn hide_browser(folder: &Path, env: &mut HashMap<String, String>) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let Some(path) = env.get_mut("PATH") else {
        return Ok(());
    };
    let folder = folder.join("no-browser");
    std::fs::create_dir(&folder)?;
    for name in ["open", "xdg-open"] {
        let program = folder.join(name);
        std::fs::write(&program, "#!/bin/sh\n")?;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700))?;
    }
    *path = format!("{}:{path}", folder.display());
    Ok(())
}

/// Windows launches the browser through the system, outside PATH. Ask agy
/// for its headless handoff just for this child. Leave its storage flags
/// alone so the normal CLI and the status probe still use the same store.
#[cfg(windows)]
fn hide_browser(_folder: &Path, env: &mut HashMap<String, String>) -> std::io::Result<()> {
    headless(env);
    Ok(())
}

#[cfg(any(windows, test))]
fn headless(env: &mut HashMap<String, String>) {
    if !env.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("SSH_CONNECTION") && !value.trim().is_empty()
    }) {
        env.retain(|name, _| !name.eq_ignore_ascii_case("SSH_CONNECTION"));
        env.insert("SSH_CONNECTION".into(), "127.0.0.1 0 127.0.0.1 0".into());
    }
}

#[cfg(not(any(unix, windows)))]
fn hide_browser(_folder: &Path, _env: &mut HashMap<String, String>) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod handoff_tests {
    use super::*;

    #[test]
    fn headless_login_preserves_the_connection_and_storage_choice() {
        let mut env = HashMap::from([("Ssh_Connection".into(), " ".into())]);
        headless(&mut env);
        assert_eq!(env.len(), 1);
        assert!(!env["SSH_CONNECTION"].is_empty());
        let mut existing = HashMap::from([
            ("ssh_connection".into(), "existing".into()),
            ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".into(), "true".into()),
        ]);
        let before = existing.clone();
        headless(&mut existing);
        assert_eq!(existing, before);
    }

    #[tokio::test]
    async fn only_the_client_opens_the_headless_login_link() {
        let scratch = tempfile::tempdir().unwrap();
        let script = r#"#!/usr/bin/env python3
import os, sys
if sys.argv[1:] != ["acp", "--login"]:
    sys.exit(2)
if not os.environ.get("SSH_CONNECTION"):
    with open("opened", "a") as f:
        f.write("server\n")
print("https://accounts.google.com/sign-in", flush=True)
sys.exit(0 if input() == "fake" else 1)
"#;
        let agy = tern_server_stand_ins::write(scratch.path(), "fake agy", script).unwrap();
        let mut env = HashMap::new();
        for key in ["PATH", "SystemRoot"] {
            if let Ok(value) = std::env::var(key) {
                env.insert(key.to_owned(), value);
            }
        }
        // Exercise the Windows handoff on Unix too.
        #[cfg(not(windows))]
        headless(&mut env);
        for (code, signed_in) in [("fake", true), ("another", false)] {
            let cwd = tempfile::tempdir_in(scratch.path()).unwrap();
            let launch = LoginLaunch {
                command: &agy,
                args: &["acp".into()],
                env: env.clone(),
                cwd: cwd.path(),
            };
            let (submit, answer) = oneshot::channel();
            let mut submit = Some(submit);
            let mut opens = 0;
            let result = login(launch, answer, |_| {
                opens += 1;
                submit
                    .take()
                    .is_some_and(|send| send.send(code.into()).is_ok())
            });
            // Only stops a test that hangs.
            let result = tokio::time::timeout(std::time::Duration::from_secs(60), result)
                .await
                .unwrap();
            assert_eq!(result.is_ok(), signed_in, "{result:?}");
            assert_eq!(opens, 1);
            assert!(!cwd.path().join("opened").exists());
        }
    }
}

// Not on Windows: `only_the_client_opens_the_headless_login_link` covers it.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// An agy that opens its link itself, and signs in with one code.
    const AGY: &str = r#"#!/bin/sh
[ "$*" = "acp --login" ] || exit 2
echo "Open this link:"
echo "  https://accounts.google.com/sign-in"
open https://accounts.google.com/sign-in
xdg-open https://accounts.google.com/sign-in
read -r code
[ "$code" = "the code" ]
"#;

    #[tokio::test]
    async fn the_link_goes_to_the_person_and_no_browser_opens_here() {
        let scratch = tempfile::tempdir().unwrap();
        let (bin, cwd) = (scratch.path().join("bin"), scratch.path().join("cwd"));
        for folder in [&bin, &cwd] {
            std::fs::create_dir(folder).unwrap();
        }
        let agy = tern_server_stand_ins::write(&bin, "agy", AGY).unwrap();
        let opened = scratch.path().join("opened");
        let browser = format!("#!/bin/sh\ntouch '{}'\n", opened.display());
        for name in ["open", "xdg-open"] {
            tern_server_stand_ins::write(&bin, name, &browser).unwrap();
        }
        for (code, signed_in) in [("the code", true), ("another", false)] {
            let (submit, answer) = oneshot::channel();
            let mut submit = Some(submit);
            let mut links = Vec::new();
            let folder = tempfile::tempdir_in(&cwd).unwrap();
            let launch = LoginLaunch {
                command: &agy,
                args: &["acp".to_owned()],
                env: HashMap::from([(
                    "PATH".to_owned(),
                    format!("{}:/usr/bin:/bin", bin.display()),
                )]),
                cwd: folder.path(),
            };
            let result = login(launch, answer, |link| {
                links.push(link.to_owned());
                submit
                    .take()
                    .is_some_and(|submit| submit.send(code.to_owned()).is_ok())
            })
            .await;
            assert_eq!(result.is_ok(), signed_in, "{result:?}");
            assert_eq!(links, ["https://accounts.google.com/sign-in"]);
        }
        assert!(!opened.exists(), "agy opened a browser here");
    }
}
