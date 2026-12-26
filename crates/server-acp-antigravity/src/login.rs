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
