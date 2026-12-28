//! Prints how much memory a process and those it started use, for
//! `scripts/benchmark-desktop.py` (docs/performance.md, "Desktop benchmarks").
//!
//! The first line names what is counted, `measure`, a tab and its name. Then
//! each reading is a line per process, its id, bytes and name with tabs
//! between, and an empty line. A process that cannot be read has 0 bytes.
//!
//! usage: process_tree <process id> [<readings> <milliseconds between them>]

use std::io::Write as _;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use sysinfo::{Pid, Process, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

/// What `tern_process_memory::used` reads on this system.
const MEASURE: &str = if cfg!(target_os = "macos") {
    "physical footprint"
} else if cfg!(windows) {
    "private working set"
} else {
    "resident memory without mapped files (RssAnon + RssShmem)"
};

fn main() -> ExitCode {
    let arguments: Vec<Option<u64>> = std::env::args()
        .skip(1)
        .map(|argument| argument.parse().ok())
        .collect();
    let (root, readings, between) = match arguments[..] {
        [Some(root)] => (root, 1, 0),
        [Some(root), Some(readings), Some(between)] => (root, readings, between),
        _ => {
            eprintln!("usage: process_tree <process id> [<readings> <milliseconds between them>]");
            return ExitCode::from(2);
        }
    };
    let Ok(root) = u32::try_from(root).map(Pid::from_u32) else {
        eprintln!("{root} is not a process id");
        return ExitCode::from(2);
    };
    match print(root, readings, Duration::from_millis(between)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}

fn print(root: Pid, readings: u64, between: Duration) -> Result<(), String> {
    let mut system = System::new().map_err(|error| error.to_string())?;
    let mut output = std::io::stdout().lock();
    writeln!(output, "measure\t{MEASURE}").map_err(|error| error.to_string())?;
    let mut next = Instant::now();
    for _ in 0..readings {
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        next += between;
        let tree = tree(&mut system, root);
        if tree.is_empty() {
            return Err(format!("no process {root} runs"));
        }
        for (pid, name) in tree {
            let bytes = tern_process_memory::used(pid.as_u32(), 0);
            writeln!(output, "{pid}\t{bytes}\t{name}").map_err(|error| error.to_string())?;
        }
        writeln!(output).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// `root` and every process it or one of those started, by id and name. None
/// when `root` does not run.
fn tree(system: &mut System, root: Pid) -> Vec<(Pid, String)> {
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    let runs = |process: &&Process| {
        !matches!(
            process.status(),
            ProcessStatus::Zombie | ProcessStatus::Dead
        )
    };
    let mut tree: Vec<&Process> = system
        .process(root)
        .filter(|process| runs(process))
        .into_iter()
        .collect();
    let mut looked_at = 0;
    while let Some(&parent) = tree.get(looked_at) {
        looked_at += 1;
        // Windows gives the id of a parent that ended to another process, so
        // one older than its parent is not its child.
        let children = system.processes().values().filter(runs).filter(|child| {
            child.parent() == Some(parent.pid())
                && child.start_time() >= parent.start_time()
                && tree.iter().all(|known| known.pid() != child.pid())
        });
        tree.extend(children.collect::<Vec<_>>());
    }
    tree.iter()
        .map(|process| (process.pid(), process.name().to_string_lossy().into_owned()))
        .collect()
}
