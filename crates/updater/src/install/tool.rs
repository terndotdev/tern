//! Running a platform tool with a deadline, so one that stalls, as
//! on a volume that stopped answering, cannot hold the update forever.

use std::io::{self, Read};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

/// How often a running tool is asked whether it has finished.
const POLL: Duration = Duration::from_millis(20);
/// How long a finished tool's last output, or a stopped tool's exit, may take.
const SETTLE: Duration = Duration::from_secs(2);

/// Runs `command` to its end and returns what it printed. A tool still
/// running after `limit` is stopped and gives a `TimedOut` error, as does
/// one that a signal ended: neither says anything about what it was asked.
pub(crate) fn run(command: &mut Command, limit: Duration) -> io::Result<Output> {
    let name = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| io::Error::new(error.kind(), format!("{name} did not start: {error}")))?;
    match finish(&mut child, limit) {
        Ok(Some(output)) if output.status.code().is_some() => Ok(output),
        Ok(Some(output)) => Err(io::Error::other(format!(
            "{name} was stopped ({})",
            output.status
        ))),
        Ok(None) => {
            stop(child);
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{name} did not finish within {} seconds", limit.as_secs()),
            ))
        }
        Err(error) => {
            stop(child);
            Err(io::Error::new(error.kind(), format!("{name}: {error}")))
        }
    }
}

/// The tool's output once it has exited, or `None` past `limit`.
fn finish(child: &mut Child, limit: Duration) -> io::Result<Option<Output>> {
    let deadline = Instant::now() + limit;
    // Read while it runs: a tool that fills a pipe waits for a reader.
    let stdout = collect(child.stdout.take())?;
    let stderr = collect(child.stderr.take())?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(POLL);
    };
    let (Ok(stdout), Ok(stderr)) = (stdout.recv_timeout(SETTLE), stderr.recv_timeout(SETTLE))
    else {
        return Ok(None);
    };
    Ok(Some(Output {
        status,
        stdout: stdout?,
        stderr: stderr?,
    }))
}

/// Reads a stream to its end on a thread of its own.
fn collect(
    stream: Option<impl Read + Send + 'static>,
) -> io::Result<Receiver<io::Result<Vec<u8>>>> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("tern-update-tool".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let read = match stream {
                Some(mut stream) => stream.read_to_end(&mut bytes),
                None => Ok(0),
            };
            // The run may have ended without waiting for this.
            let _ = sender.send(read.map(|_| bytes));
        })?;
    Ok(receiver)
}

/// Ends the tool and collects its exit. A tool stuck in the kernel exits
/// only once its read or write returns, so past [`SETTLE`] a thread waits
/// for it instead of the caller.
fn stop(mut child: Child) {
    let _ = child.kill();
    let deadline = Instant::now() + SETTLE;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(None) => thread::sleep(POLL),
            Ok(Some(_)) | Err(_) => return,
        }
    }
    let _ = thread::Builder::new()
        .name("tern-update-reap".into())
        .spawn(move || child.wait());
}

/// How long a tool that ends gets in the tests, which only stops a test that hangs.
#[cfg(test)]
pub(super) const PATIENCE: Duration = Duration::from_secs(60);

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// A tool that runs `script` in the shell, or on Windows `powershell` in PowerShell.
    fn shell(script: &str, powershell: &str) -> Command {
        let (program, args, script) = if cfg!(windows) {
            let args = ["-NoProfile", "-NonInteractive", "-Command"].as_slice();
            ("powershell", args, powershell)
        } else {
            ("/bin/sh", ["-c"].as_slice(), script)
        };
        let mut command = Command::new(program);
        command.args(args).arg(script);
        command
    }

    /// Whether a process has the ID `pid`.
    fn runs(pid: &str) -> bool {
        shell(
            &format!("/bin/kill -0 {pid} 2> /dev/null"),
            &format!("Get-Process -Id {pid} -ErrorAction Stop"),
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
    }

    #[test]
    fn a_tool_that_stalls_is_stopped_and_reported() {
        let folder = tempfile::tempdir().unwrap();
        let written = folder.path().join("pid");
        // A slow computer can stop the tool before it has said its ID, so it gets longer then.
        let mut limit = Duration::from_millis(500);
        let pid = loop {
            let mut stalls = shell(
                "echo $$ > \"$WRITTEN\"; exec /bin/sleep 600",
                "[IO.File]::WriteAllText($env:WRITTEN, \"$PID`n\"); Start-Sleep 600",
            );
            let error = run(stalls.env("WRITTEN", &written), limit).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            match fs::read_to_string(&written) {
                Ok(pid) if pid.ends_with('\n') => break pid.trim().to_owned(),
                _ => limit *= 2,
            }
            assert!(limit < PATIENCE, "the tool did not start");
        };
        // Stopped and collected: no process, not even a zombie, has its ID. A slow computer may
        // collect it a moment later, on the thread that waits for it.
        let deadline = Instant::now() + PATIENCE;
        while runs(&pid) {
            assert!(Instant::now() < deadline, "the tool goes on");
            thread::sleep(POLL);
        }
    }

    #[test]
    fn output_larger_than_a_pipe_holds_is_read_whole() {
        let mut prints = shell(
            "/usr/bin/head -c 300000 /dev/zero; /usr/bin/head -c 200000 /dev/zero >&2",
            "[Console]::Out.Write('0' * 300000); [Console]::Error.Write('0' * 200000)",
        );
        let output = run(&mut prints, PATIENCE).unwrap();
        assert!(output.status.success());
        assert_eq!(
            (output.stdout.len(), output.stderr.len()),
            (300_000, 200_000)
        );
    }

    #[test]
    fn a_failing_tool_answers() {
        let output = run(&mut shell("exit 3", "exit 3"), PATIENCE).unwrap();
        assert_eq!(output.status.code(), Some(3));
    }

    // Not on Windows: a program that was ended has an exit code there, as one that failed has.
    #[cfg(unix)]
    #[test]
    fn a_killed_tool_does_not_answer() {
        assert!(run(&mut shell("kill -9 $$", ""), PATIENCE).is_err());
    }
}
