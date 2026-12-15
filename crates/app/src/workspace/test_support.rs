//! Run workspace tests that load preferences in a fresh process with a private home.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use gpui_kit::Context;
use jiff::Timestamp;
use tern_backend::{Backend, ConnectionStatus};
use tern_core::Shell;
use tern_scheduled_view::host::ScheduledState;

use super::{Server, Workspace};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn run_in_scratch(test: &str) {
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
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    let (_, test) = test.split_once("::").unwrap();
    command
        .args(["--exact", test, "--ignored"])
        .current_dir(&scratch.0)
        .env_clear()
        .env("TERN_TEST_CLAUDE_FILES", &scratch.0)
        .env("TERN_KEYCHAIN", "off")
        .env("USER", "tern-test")
        .kill_on_drop(true);
    for (key, dir) in [
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_RUNTIME_DIR", "runtime"),
        ("TMPDIR", "tmp"),
        ("T3CODE_HOME", "tern"),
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
    let output = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(30), command.output())
                .await
                .expect("isolated workspace test timed out")
                .unwrap()
        });
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A connected server that holds `shell` and whose requests go to `backend`.
pub(super) fn fake_server(backend: Backend, shell: Shell, cx: &mut Context<Workspace>) -> Server {
    Server {
        token: "fake-session".into(),
        backend,
        status: ConnectionStatus::Connected,
        shell,
        notifier: Default::default(),
        limited_runs: Default::default(),
        config: None,
        usage_reports: Default::default(),
        device_state: Default::default(),
        device_state_loaded: false,
        terminals: Default::default(),
        scheduled: ScheduledState::Loading,
        provider_setup: Default::default(),
        setup_watched: Vec::new(),
        card_refreshing: Default::default(),
        limits_refresh: Default::default(),
        limits_timer: None,
        reset_at: None,
        _reset_timer: None,
        _follow: cx.spawn(async |_, _| {}),
    }
}
