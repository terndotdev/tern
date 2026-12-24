//! The shell a terminal starts by itself on Windows, and what its end takes along.

use super::*;
use crate::process::{
    inspect_terminal_subprocess, normalize_child_command_name, snapshot_process_table,
};

/// Reads `sub` until its output has `text`.
async fn wait_for_output(sub: &mut EventSubscription, text: &str) -> anyhow::Result<String> {
    let mut seen = String::new();
    let found = tokio::time::timeout(WAIT, read_output_until(sub, text, &mut seen)).await;
    anyhow::ensure!(matches!(found, Ok(Ok(()))), "no {text:?} in {seen:?}");
    Ok(seen)
}

async fn read_output_until(
    sub: &mut EventSubscription,
    text: &str,
    seen: &mut String,
) -> anyhow::Result<()> {
    seen.clear();
    while let Some(event) = sub.receiver.recv().await {
        match event {
            TerminalEvent::Output { data, .. } => {
                seen.push_str(&data);
                if seen.contains(text) {
                    return Ok(());
                }
            }
            TerminalEvent::Exited { .. } | TerminalEvent::Error { .. } => {
                anyhow::bail!("shell ended while waiting for {text:?}: {event:?}");
            }
            _ => {}
        }
    }
    anyhow::bail!("event stream closed while waiting for {text:?}")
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
    let seen = wait_for_output(&mut sub, "42 t-ps utf-8").await.unwrap();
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

#[tokio::test]
async fn ctrl_c_returns_to_the_same_powershell_prompt_after_interrupting_ping() {
    crate::testing::with_console_interrupts(
        "manager::tests::windows::ctrl_c_returns_to_the_same_powershell_prompt_after_interrupting_ping",
        check_powershell_interrupt(),
    )
    .await;
}

async fn check_powershell_interrupt() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_with_shell(dir.path(), None);
    let mut sub = manager.subscribe();
    let thread = "t-interrupt";
    let terminal = "term-interrupt";
    let mut input = open_input(thread, terminal, dir.path());
    input.env.get_or_insert_default().extend([
        ("POWERSHELL_TELEMETRY_OPTOUT".to_owned(), "1".to_owned()),
        ("POWERSHELL_UPDATECHECK".to_owned(), "Off".to_owned()),
    ]);
    let terminal_error = |error: TerminalError| anyhow::anyhow!("{error:?}");
    let write = async |data: &str| {
        manager
            .write(write_input(thread, terminal, data), None)
            .await
            .map_err(terminal_error)
    };

    let mut stage = "starting PowerShell";
    let mut seen = String::new();
    let result = tokio::time::timeout(WAIT, async {
        let opened = manager.open(input).await.map_err(terminal_error)?;
        anyhow::ensure!(opened["status"] == "running", "{opened}");
        let shell = manager
            .get_shell(thread, terminal)
            .map_err(terminal_error)?
            .to_ascii_lowercase();
        anyhow::ensure!(
            shell.ends_with("pwsh.exe") || shell.ends_with("powershell.exe"),
            "{shell}"
        );
        let roots = manager.process_roots(Some(thread));
        anyhow::ensure!(roots.len() == 1, "expected one shell, got {roots:?}");

        // Keep the marker out of the echoed command line. It must come from
        // the shell's prompt, both before and after the foreground command.
        let prompt = "tern-interrupt>";
        let command = "function prompt { 'tern-' + 'interrupt> ' }\r";
        stage = "setting the PowerShell prompt";
        write(command).await?;
        read_output_until(&mut sub, prompt, &mut seen).await?;
        stage = "waiting for the first ping reply";
        let ping = "& \"$env:SystemRoot\\System32\\ping.exe\" -t 127.0.0.1\r";
        write(ping).await?;
        read_output_until(&mut sub, "TTL=", &mut seen).await?;
        let table = snapshot_process_table()?;
        let ping_pid = table
            .children_by_parent
            .get(&roots[0])
            .into_iter()
            .flatten()
            .copied()
            .find(|pid| {
                table
                    .command_by_pid
                    .get(pid)
                    .and_then(|name| normalize_child_command_name(name))
                    .is_some_and(|name| name.eq_ignore_ascii_case("ping"))
            })
            .ok_or_else(|| anyhow::anyhow!("expected ping under PowerShell"))?;
        stage = "writing Ctrl+C to PowerShell";
        write("\x03").await?;
        stage = "waiting for PowerShell to return to its prompt after Ctrl+C";
        read_output_until(&mut sub, prompt, &mut seen).await?;
        let table = snapshot_process_table()?;
        anyhow::ensure!(
            !table.command_by_pid.contains_key(&ping_pid),
            "ping is still running after PowerShell returned to its prompt"
        );
        anyhow::ensure!(
            manager.process_roots(Some(thread)) == roots,
            "Ctrl+C must leave the original PowerShell running"
        );
        Ok::<(), anyhow::Error>(())
    })
    .await;
    manager.shutdown().await;
    assert!(
        matches!(result, Ok(Ok(()))),
        "{stage}: {result:?}; output: {seen:?}"
    );
}
