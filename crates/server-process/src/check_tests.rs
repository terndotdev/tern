//! Programs run for a check, on every system. This test program stands in for the server and for
//! the program: it runs itself again with [`ROLE`] set, for one of the tests at the end.

use std::process::ExitStatus;
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader, Lines};

use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// How long a test waits for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
const PATIENCE: Duration = Duration::from_secs(60);
/// Set for the processes that stand in for something.
const ROLE: &str = "TERN_CHECK_TEST_ROLE";
/// What the program that hangs says once it runs.
const HANGS: &str = "it hangs";

/// This test program, which runs the test `role` alone.
fn stand_in(role: &str) -> io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", &format!("check_tests::{role}"), "--nocapture"])
        .env(ROLE, role);
    Ok(command)
}

fn plays(role: &str) -> bool {
    std::env::var(ROLE).is_ok_and(|played| played == role)
}

async fn in_time<T>(what: &str, wait: impl Future<Output = T>) -> TestResult<T> {
    let waited = tokio::time::timeout(PATIENCE, wait).await;
    Ok(waited.map_err(|_| format!("{what} took too long"))?)
}

/// Reads until a line ends with `wanted`.
async fn says(lines: &mut Lines<impl AsyncBufRead + Unpin>, wanted: &str) -> TestResult {
    while let Some(line) = in_time(wanted, lines.next_line()).await?? {
        if line.ends_with(wanted) {
            return Ok(());
        }
    }
    Err(format!("it ended before it said {wanted:?}").into())
}

/// Reads to the end, which comes once every program that holds the pipe has ended.
async fn ends(mut lines: Lines<impl AsyncBufRead + Unpin>) -> TestResult {
    in_time("the program's end", async {
        while lines.next_line().await?.is_some() {}
        Ok(())
    })
    .await?
}

/// `claude --version` went on, for good when it hung, after a server that was killed (#1830).
#[tokio::test]
async fn a_check_that_hangs_ends_with_a_server_that_is_killed() -> TestResult {
    let mut server = stand_in("a_server")?
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut program = BufReader::new(server.stderr.take().ok_or("no stderr")?).lines();
    says(&mut program, HANGS).await?;
    server.kill().await?;
    ends(program).await
}

#[tokio::test]
async fn a_check_that_hangs_ends_when_it_is_let_go_of() -> TestResult {
    let mut child = spawn_check(stand_in("a_program_that_hangs")?.stderr(Stdio::piped()))?;
    let mut program = BufReader::new(child.stderr.take().ok_or("no stderr")?).lines();
    says(&mut program, HANGS).await?;
    drop(child);
    ends(program).await
}

/// Nothing that ends it with the server shows in how it runs.
#[tokio::test]
async fn a_check_runs_as_any_other_program_does() -> TestResult {
    let mut command = stand_in("a_program_that_ends")?;
    let plain = in_time("the program", async {
        spawn(
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )?
        .wait_with_output()
        .await
    })
    .await??;
    let checked = in_time("the check", check_output(&mut command)).await??;
    let said = |output: &Output| -> (ExitStatus, Vec<String>, String) {
        // The test runner's own lines tell how long it took.
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stdout = stdout.lines().filter(|line| line.contains("answers"));
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status, stdout.map(str::to_owned).collect(), stderr)
    };
    assert_eq!(said(&checked), said(&plain));
    let (status, stdout, stderr) = said(&checked);
    assert_eq!(status.code(), Some(7));
    assert_eq!(stdout, ["it answers with no input and no debugger"]);
    assert!(stderr.contains("and complains"), "{stderr}");
    Ok(())
}

#[tokio::test]
async fn a_check_of_a_program_that_is_missing_says_so() -> TestResult {
    let error = spawn_check(&mut Command::new("tern-no-such-program")).err();
    assert_eq!(
        error.map(|error| error.kind()),
        Some(io::ErrorKind::NotFound)
    );
    Ok(())
}

/// Whether the check ended by itself or was stopped, its whole process group goes.
// Not on Windows: no shell watches the server there, the system does.
#[cfg(unix)]
#[tokio::test]
async fn a_check_leaves_no_watching_shell() -> TestResult {
    let runs = async |group: &str| {
        let mut signal = Command::new("/bin/sh");
        signal.args(["-c", r#"kill -s 0 -- "-$1""#, "sh", group]);
        let status = signal.stderr(Stdio::null()).status().await?;
        io::Result::Ok(status.success())
    };
    for hangs in ["", "; exec sleep 600"] {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &format!("ps -o pgid= -p $${hangs}")]);
        let mut child = spawn_check(command.stdout(Stdio::piped()))?;
        let mut said = BufReader::new(child.stdout.take().ok_or("no stdout")?).lines();
        let group = in_time("the group", said.next_line()).await??;
        let group = group.ok_or("no group")?.trim().to_owned();
        if hangs.is_empty() {
            assert!(in_time("the program", child.wait()).await??.success());
        }
        assert!(runs(&group).await?);
        drop(child);
        in_time("the group's end", async {
            while runs(&group).await? {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            io::Result::Ok(())
        })
        .await??;
    }
    Ok(())
}

// The other processes of the tests above. Alone, these check nothing.

#[tokio::test]
async fn a_server() -> TestResult {
    if plays("a_server") {
        // It has the server's standard error, which the test reads.
        let _child = spawn_check(&mut stand_in("a_program_that_hangs")?)?;
        std::future::pending::<()>().await;
    }
    Ok(())
}

#[test]
fn a_program_that_hangs() {
    if plays("a_program_that_hangs") {
        eprintln!("\n{HANGS}");
        std::thread::sleep(PATIENCE * 10);
    }
}

#[test]
fn a_program_that_ends() -> io::Result<()> {
    if plays("a_program_that_ends") {
        let input = io::read_to_string(io::stdin())?;
        let input = if input.is_empty() {
            "no input"
        } else {
            "an input"
        };
        #[cfg(windows)]
        let debugger = if windows::debugged() { "a" } else { "no" };
        #[cfg(unix)]
        let debugger = "no";
        println!("\nit answers with {input} and {debugger} debugger");
        eprintln!("\nand complains");
        std::process::exit(7);
    }
    Ok(())
}
