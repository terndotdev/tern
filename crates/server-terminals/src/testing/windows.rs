//! Isolation for tests that send Ctrl+C through the Windows console.

#![allow(unsafe_code)] // This module changes the console flag in a test child only.

use std::future::Future;
use std::time::Duration;

use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

pub(crate) async fn with_console_interrupts(test: &str, check: impl Future<Output = ()>) {
    const CHILD_TEST: &str = "TERN_CONSOLE_INTERRUPT_TEST_CHILD";
    let completed = format!("TERN_CONSOLE_INTERRUPT_TEST_COMPLETED={test}");
    if std::env::var(CHILD_TEST).as_deref() == Ok(test) {
        // Windows can inherit a flag that ignores Ctrl+C from the test
        // runner. The isolated child enables it before starting ConPTY.
        // SAFETY: No callback is registered and only this process's flag changes.
        let enabled = unsafe { SetConsoleCtrlHandler(None, 0) };
        assert_ne!(enabled, 0, "{}", std::io::Error::last_os_error());
        check.await;
        println!("{completed}");
        return;
    }
    drop(check);

    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", test, "--nocapture"])
        .env(CHILD_TEST, test)
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(80), child.output())
        .await
        .expect("the isolated console test exceeded its deadline")
        .expect("could not start the isolated console test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.lines().any(|line| line.ends_with(&completed)),
        "isolated console test {test} exited with {}\n{stdout}{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}
