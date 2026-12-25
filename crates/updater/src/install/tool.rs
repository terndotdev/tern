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

#[cfg(all(test, unix))]
mod tests {
    use std::fs;

    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg(script);
        command
    }

    #[test]
    fn a_tool_that_stalls_is_stopped_and_reported() {
        let folder = tempfile::tempdir().unwrap();
        let pid = folder.path().join("pid");
        let started = Instant::now();
        let error = run(
            shell("echo $$ > \"$0\"; exec /bin/sleep 60").arg(&pid),
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(20));
        // Stopped and collected: no process, not even a zombie, has its ID.
        let pid = fs::read_to_string(pid).unwrap();
        let alive = Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(!alive.success());
    }

    #[test]
    fn output_larger_than_a_pipe_holds_is_read_whole() {
        let script = "/usr/bin/head -c 300000 /dev/zero; /usr/bin/head -c 200000 /dev/zero >&2";
        let output = run(&mut shell(script), Duration::from_secs(30)).unwrap();
        assert!(output.status.success());
        assert_eq!(
            (output.stdout.len(), output.stderr.len()),
            (300_000, 200_000)
        );
    }

    #[test]
    fn a_failing_tool_answers_and_a_killed_one_does_not() {
        let output = run(&mut shell("exit 3"), Duration::from_secs(30)).unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert!(run(&mut shell("kill -9 $$"), Duration::from_secs(30)).is_err());
    }
}
