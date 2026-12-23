//! The shell a terminal starts by itself on Windows, and what its end takes along.

use super::*;
use crate::process::{inspect_terminal_subprocess, snapshot_process_table};

/// Reads `sub` until its output has `text`.
async fn wait_for_output(sub: &mut EventSubscription, text: &str) -> String {
    let mut seen = String::new();
    tokio::time::timeout(WAIT, async {
        while let Some(event) = sub.receiver.recv().await {
            if let TerminalEvent::Output { data, .. } = event {
                seen.push_str(&data);
                if seen.contains(text) {
                    return;
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {text:?} in {seen:?}"));
    seen
}

#[tokio::test]
async fn powershell_starts_by_itself_and_its_commands_end_with_the_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_with_shell(dir.path(), None);
    let mut sub = manager.subscribe();
    let opened = manager
        .open(open_input("t-ps", "term-ps", dir.path()))
        .await
        .unwrap();
    assert_eq!(opened["status"], "running", "{opened}");
    let shell = manager.get_shell("t-ps", "term-ps").unwrap();
    assert!(
        shell.ends_with("pwsh.exe") || shell.ends_with("powershell.exe"),
        "{shell}"
    );

    manager
        .write(
            write_input(
                "t-ps",
                "term-ps",
                "\"$(6 * 7) $env:TERN_THREAD_ID $([Console]::OutputEncoding.WebName)\"\r",
            ),
            None,
        )
        .await
        .unwrap();
    let seen = wait_for_output(&mut sub, "42 t-ps utf-8").await;
    assert!(!seen.contains("\x1b[6n"), "ConPTY's own question: {seen:?}");
    assert!(!manager.has_active_subprocess("t-ps").await);

    manager
        .write(
            write_input("t-ps", "term-ps", "ping -n 600 127.0.0.1\r"),
            None,
        )
        .await
        .unwrap();
    let root = manager.process_roots(Some("t-ps"))[0];
    let running = tokio::time::timeout(WAIT, async {
        loop {
            let table = snapshot_process_table().unwrap();
            let found = inspect_terminal_subprocess(&table, root, Some(&shell)).await;
            if found.has_running_subprocess {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        running.child_command.map(|name| name.to_ascii_lowercase()),
        Some("ping".to_owned())
    );
    let history = std::fs::read_to_string(dir.path().join("home/.powershell_history")).unwrap();
    assert!(history.contains("6 * 7"), "{history:?}");

    manager
        .close(CloseInput {
            thread_id: "t-ps".into(),
            terminal_id: Some("term-ps".into()),
            delete_history: true,
        })
        .await
        .unwrap();
    tokio::time::timeout(WAIT, async {
        loop {
            let table = snapshot_process_table().unwrap();
            let left = |pid| table.command_by_pid.contains_key(pid);
            if !running.process_ids.iter().any(left) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the shell and its command must end with the terminal");
    manager.shutdown().await;
}
