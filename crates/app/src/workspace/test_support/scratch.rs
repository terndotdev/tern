//! Runs a test that loads preferences in a process of its own with a private
//! home.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::fs;
use std::panic::Location;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use jiff::Timestamp;
use tokio::io::{AsyncBufReadExt as _, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::time::{Instant, sleep};

/// How long a test in a process of its own may take. It only stops one that
/// hangs. On CI's Windows an ordinary one took up to 27 seconds, and the two
/// that draw a diagram now and then need some 25 seconds more to look through
/// the installed fonts for the first time. Why that is slow is not known (#1858).
const PATIENCE: Duration = Duration::from_secs(2 * 60);

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What a test's process wrote, line by line, and when each line came.
struct Output {
    started: Instant,
    lines: RefCell<Vec<(Duration, String)>>,
}

impl Output {
    /// Takes in what comes from `pipe` until it closes.
    async fn listen(&self, pipe: impl AsyncRead + Unpin) {
        let mut pipe = BufReader::new(pipe);
        let mut line = Vec::new();
        while pipe
            .read_until(b'\n', &mut line)
            .await
            .is_ok_and(|read| read > 0)
        {
            let text = String::from_utf8_lossy(&line).trim_end().to_owned();
            self.lines.borrow_mut().push((self.started.elapsed(), text));
            line.clear();
        }
    }

    fn has(&self, part: &str) -> bool {
        self.lines
            .borrow()
            .iter()
            .any(|(_, line)| line.contains(part))
    }

    /// The lines, each after the seconds since the process started.
    fn report(&self) -> String {
        let mut report = String::new();
        for (at, line) in self.lines.borrow().iter() {
            let _ = writeln!(report, "[{:7.2}] {line}", at.as_secs_f64());
        }
        report
    }
}

/// Runs the ignored test `test`, by its whole name, in a process of its own.
/// One that fails or takes over [`PATIENCE`] fails with all it wrote.
pub(in crate::workspace) fn run_in_scratch(test: &str) {
    match run(test, async |_| sleep(PATIENCE).await) {
        Ok(report) => print!("{report}"),
        Err(why) => panic!("{why}"),
    }
}

/// Says in the test's output which line of it this is called from. A test that
/// is stopped was last there.
#[track_caller]
pub(in crate::workspace) fn here() {
    eprintln!("at {}", Location::caller());
}

/// Runs `test` until it ends or `stop` does, and gives all it wrote, or why it
/// did not pass and all it wrote.
fn run(test: &str, stop: impl AsyncFnOnce(&Output)) -> Result<String, String> {
    // Tests that start at the same moment still get a folder each.
    static STARTED: AtomicUsize = AtomicUsize::new(0);
    let directory = std::env::temp_dir().join(format!(
        "tern-workspace-{}-{}-{}",
        std::process::id(),
        STARTED.fetch_add(1, Ordering::Relaxed),
        Timestamp::now().as_nanosecond()
    ));
    fs::create_dir(&directory).unwrap();
    let scratch = Scratch(directory);
    let mut command = Command::new(std::env::current_exe().unwrap());
    let (_, test) = test.split_once("::").unwrap();
    command
        // What it writes comes as it writes it, and not only once it ended.
        .args(["--exact", test, "--ignored", "--nocapture"])
        .current_dir(&scratch.0)
        .env_clear()
        .env("TERN_TEST_CLAUDE_FILES", &scratch.0)
        .env("TERN_KEYCHAIN", "off")
        .env("USER", "tern-test")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (key, dir) in [
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_RUNTIME_DIR", "runtime"),
        ("LOCALAPPDATA", "local"),
        ("TMPDIR", "tmp"),
        // Windows' own two names for it. Without them it takes a folder of the system.
        ("TMP", "tmp-windows"),
        ("TEMP", "temp"),
        ("CLAUDE_CONFIG_DIR", "claude"),
    ] {
        let path = scratch.0.join(dir);
        fs::create_dir(&path).unwrap();
        command.env(key, path);
    }
    // The child runs the same test binary, with the same native libraries.
    if let Some(libraries) = std::env::var_os("LD_LIBRARY_PATH") {
        command.env("LD_LIBRARY_PATH", libraries);
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let output = Output {
                started: Instant::now(),
                lines: RefCell::default(),
            };
            let mut child = command.spawn().unwrap();
            let (stdout, stderr) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
            let ended = async {
                let (_, _, status) =
                    tokio::join!(output.listen(stdout), output.listen(stderr), child.wait());
                status.unwrap()
            };
            let why = tokio::select! {
                status = ended => {
                    if status.success() && output.has("1 passed") {
                        return Ok(output.report());
                    }
                    format!("the test failed ({status})")
                }
                () = stop(&output) => {
                    let took = output.started.elapsed().as_secs();
                    format!("the test was stopped after {took} seconds")
                }
            };
            Err(format!(
                "{why}. What it wrote, after the seconds since it started:\n{}",
                output.report()
            ))
        })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::{sleep, timeout};

    use super::{PATIENCE, here, run};

    // A test that was stopped said nothing of where it was, or how far it came.
    #[test]
    fn a_test_that_hangs_says_where_it_was() {
        let test = concat!(module_path!(), "::hangs_in_scratch");
        let stopped = run(test, async |output| {
            let wrote = async {
                while !output.has("at ") {
                    sleep(Duration::from_millis(10)).await;
                }
            };
            let _ = timeout(PATIENCE, wrote).await;
        });
        let Err(why) = stopped else {
            panic!("the test does not end");
        };
        assert!(why.starts_with("the test was stopped after "), "{why}");
        assert!(why.contains("scratch.rs:"), "{why}");
    }

    #[test]
    #[ignore = "runs in the subprocess, and never ends"]
    fn hangs_in_scratch() {
        here();
        loop {
            std::thread::park();
        }
    }
}
