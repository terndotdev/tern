//! Every program here writes to a pipe the test reads: the pipe ends only once each program that
//! holds it has, whoever started it.

use std::os::windows::io::AsHandle;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdout;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, DEBUG_ONLY_THIS_PROCESS, PROCESS_SYNCHRONIZE,
};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Far longer than ending a program takes, and far shorter than [`WAIT`] runs.
const PATIENCE: Duration = Duration::from_secs(20);
/// Runs for minutes.
const WAIT: &str = "ping -n 300 127.0.0.1";

fn cmd(line: &str) -> Command {
    let mut command = Command::new("cmd.exe");
    command.arg("/D").arg("/C").raw_arg(line);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

async fn exits(child: &mut tokio::process::Child) -> TestResult {
    tokio::time::timeout(PATIENCE, child.wait())
        .await
        .map_err(|_| "the program did not exit in time")??;
    Ok(())
}

/// Waits until `programs` run in `tree`, or more: Windows may add a console's host.
async fn runs(tree: &Tree, programs: u32) -> TestResult {
    tokio::time::timeout(PATIENCE, async {
        while tree.running()? < programs {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        io::Result::Ok(())
    })
    .await
    .map_err(|_| "the programs do not run")??;
    Ok(())
}

async fn ends(mut stdout: ChildStdout) -> TestResult {
    tokio::time::timeout(PATIENCE, stdout.read_to_end(&mut Vec::new()))
        .await
        .map_err(|_| "what the program started still runs")??;
    Ok(())
}

#[tokio::test]
async fn stopping_a_launcher_script_stops_the_program_it_starts() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let script = scratch.path().join("agent.cmd");
    std::fs::write(&script, format!("@{WAIT}\r\n"))?;
    let mut child = spawn(
        Command::new(&script)
            .stdin(Stdio::null())
            .stdout(Stdio::piped()),
    )?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    runs(&child.tree(), 2).await?;
    child.kill().await?;
    ends(stdout).await
}

#[tokio::test]
async fn what_a_program_leaves_running_ends_with_its_child() -> TestResult {
    let mut child = spawn(&mut cmd(&format!("start /B {WAIT}")))?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let tree = child.tree();
    exits(&mut child).await?;
    // The program is over, and what it started is still there.
    runs(&tree, 1).await?;
    drop((child, tree));
    ends(stdout).await
}

#[tokio::test]
async fn what_a_followed_program_leaves_running_ends_once_it_exits() -> TestResult {
    let mut child = cmd(&format!("set /P go= & start /B {WAIT}"))
        .stdin(Stdio::piped())
        .spawn()?;
    follow(child.id().ok_or("no process")?)?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    stdin.write_all(b"go\r\n").await?;
    exits(&mut child).await?;
    ends(stdout).await
}

#[tokio::test]
async fn what_is_released_goes_on_without_its_child() -> TestResult {
    let later = r#"start /B cmd /D /C "ping -n 3 127.0.0.1 >nul & echo done""#;
    let mut child = spawn(&mut cmd(later))?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    child.tree().release()?;
    exits(&mut child).await?;
    drop(child);
    let mut written = String::new();
    tokio::time::timeout(PATIENCE, stdout.read_to_string(&mut written)).await??;
    assert_eq!(written.trim(), "done");
    Ok(())
}

#[tokio::test]
async fn what_is_released_can_still_be_ended() -> TestResult {
    let mut child = spawn(&mut cmd(&format!("start /B {WAIT}")))?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    child.tree().release()?;
    exits(&mut child).await?;
    child.tree().end()?;
    ends(stdout).await
}

/// Set for the process that stands in for the server.
const SERVER: &str = "TERN_PROCESS_TEST_SERVER";

/// A server killed there left `claude --version` behind, suspended for good and holding the pipes
/// it got (#1830).
#[tokio::test]
async fn a_server_killed_before_its_check_is_in_a_tree_leaves_nothing() -> TestResult {
    let mut server = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "tests::stands_in_for_a_server_killed_as_it_starts_a_check",
        ])
        .arg("--nocapture")
        .env(SERVER, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = server.stdout.take().ok_or("no stdout")?;
    let mut said = BufReader::new(stdout).lines();
    let program = async {
        while let Some(line) = said.next_line().await? {
            if let Some(program) = line.strip_prefix(STARTED) {
                return Ok(program.parse()?);
            }
        }
        Err::<u32, Box<dyn std::error::Error>>("the server started nothing".into())
    };
    let program = tokio::time::timeout(PATIENCE, program)
        .await
        .map_err(|_| "the server did not start its program in time")??;
    // Keeps the id the program's after its end.
    let held = list::open(program, PROCESS_SYNCHRONIZE)?.ok_or("the program is gone")?;
    server.kill().await?;
    let ended = tokio::task::spawn_blocking(move || windows::exited(held.as_handle()));
    if let Ok(ended) = tokio::time::timeout(PATIENCE, ended).await {
        return Ok(ended??);
    }
    // It holds the pipes of whatever runs the tests, and the wait above goes on until it ends.
    end_running(program)?;
    Err("the program outlived the server".into())
}

/// What the stand-in for the server prints before the id of the program it started.
const STARTED: &str = "started ";

/// The other process of the test above, which kills it; alone it checks nothing.
#[tokio::test]
async fn stands_in_for_a_server_killed_as_it_starts_a_check() -> TestResult {
    if std::env::var_os(SERVER).is_none() {
        return Ok(());
    }
    let mut command = cmd(WAIT);
    let (child, tie) = windows::create_tied(|flags| command.creation_flags(flags).spawn())?;
    assert_eq!(tie, windows::Tie::Debugger);
    println!("\n{STARTED}{}", child.id().ok_or("no process")?);
    std::future::pending().await
}

/// A CLI that security software keeps from having a debugger is still there, and not "missing".
#[test]
fn a_check_is_started_again_only_when_it_was_refused() -> TestResult {
    let refused = |kind: io::ErrorKind| {
        let mut tried = Vec::new();
        let created = windows::create_tied(|flags| {
            tried.push(flags);
            if tried.len() == 1 {
                Err(kind.into())
            } else {
                Ok(())
            }
        });
        (created.map_err(|error| error.kind()), tried)
    };
    let (created, tried) = refused(io::ErrorKind::PermissionDenied);
    assert_eq!(created, Ok(((), windows::Tie::None)));
    let tied = CREATE_SUSPENDED | DEBUG_ONLY_THIS_PROCESS;
    assert_eq!(tried, [tied, CREATE_SUSPENDED]);
    let missing = io::ErrorKind::NotFound;
    assert_eq!(refused(missing), (Err(missing), vec![tied]));
    Ok(())
}

#[tokio::test]
async fn a_program_in_a_tree_runs_to_its_end() -> TestResult {
    let output =
        tokio::time::timeout(PATIENCE, check_output(&mut cmd("echo done& exit 3"))).await??;
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "done\r\n");
    Ok(())
}

#[tokio::test]
async fn a_running_program_ends_with_what_it_started() -> TestResult {
    // The launcher waits for a program that waits for another.
    let mut child = cmd(&format!(r#"cmd /D /C "{WAIT} & echo late""#)).spawn()?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let id = child.id().ok_or("no process")?;
    tokio::time::timeout(PATIENCE, async {
        while started_by(id)? < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        io::Result::Ok(())
    })
    .await
    .map_err(|_| "the programs do not run")??;
    // Keeps the id the launcher's after its end.
    let launcher = list::open(id, 0)?.ok_or("the launcher is gone")?;
    tokio::task::spawn_blocking(move || end_running(id)).await??;
    exits(&mut child).await?;
    ends(stdout).await?;
    // One that is gone already is fine.
    end_running(id)?;
    drop(launcher);
    Ok(())
}

/// How many programs `id` started, and those started.
fn started_by(id: u32) -> io::Result<usize> {
    let listed = list::processes()?;
    let mut tree = vec![id];
    let mut at = 0;
    while let Some(&parent) = tree.get(at) {
        tree.extend(
            listed
                .iter()
                .filter(|process| process.parent == parent)
                .map(|process| process.id),
        );
        at += 1;
    }
    Ok(tree.len() - 1)
}
