//! What is left of a terminal once it is closed.

use super::*;
use crate::process::snapshot_process_table;

/// Windows tells a shell that is just starting nothing of a console that closes. A tab closed right
/// after it opened left its shell running for good, and the one Git's `bash.exe` starts too.
#[tokio::test]
async fn a_terminal_closed_as_its_shell_starts_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    let mut shells = Vec::new();
    // Closed at a few moments of the start, since only some of them are the wrong one. The last is
    // still being ended when the server stops.
    for wait in [100, 60, 30, 0] {
        let terminal = format!("term-{wait}");
        manager
            .open(open_input("t-start", &terminal, dir.path()))
            .await
            .unwrap();
        shells.extend(manager.process_roots(Some("t-start")));
        tokio::time::sleep(Duration::from_millis(wait)).await;
        manager
            .close(CloseInput {
                thread_id: "t-start".into(),
                terminal_id: Some(terminal),
                delete_history: true,
            })
            .await
            .unwrap();
    }
    assert_eq!(shells.len(), 4, "{shells:?}");
    manager.shutdown().await;
    let waited = (manager.endings.lock_unpoisoned().iter()).all(|ending| ending.is_finished());
    assert!(
        waited,
        "the server would stop while a terminal is being ended"
    );
    // This blocks the runtime, so nothing ends them from here on, as when tern quits.
    let deadline = Instant::now() + WAIT;
    loop {
        let table = snapshot_process_table().unwrap();
        let left = |pid: &u32| {
            table.command_by_pid.contains_key(pid) || table.children_by_parent.contains_key(pid)
        };
        if !shells.iter().any(left) {
            break;
        }
        assert!(Instant::now() < deadline, "{shells:?} in {table:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}
