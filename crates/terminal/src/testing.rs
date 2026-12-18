//! Fakes of a terminal the server runs, for tests and examples that run
//! without a server. Behind the `testing` feature.

use tern_protocol::ids::ThreadId;
use tern_protocol::terminal::{MetadataEvent, SessionSnapshot, SessionStatus, TerminalSummary};

use crate::Sessions;

/// The terminals of `thread` with its drawer open on the first: two
/// numbered terminals, a third that runs a dev server under its own name,
/// and a fourth shown as a panel tab.
pub fn sessions(thread: &ThreadId) -> Sessions {
    let mut sessions = Sessions::default();
    let first = sessions.open_new(thread);
    sessions.open_new(thread);
    let named = sessions.open_new(thread);
    sessions.apply(&MetadataEvent::Upsert {
        terminal: TerminalSummary {
            thread_id: thread.clone(),
            terminal_id: named,
            status: SessionStatus::Running,
            has_running_subprocess: true,
            label: "npm run dev".to_owned(),
        },
    });
    sessions.open_new_in_panel(thread);
    sessions.select(thread, &first);
    sessions
}

/// A running shell's first snapshot, with a prompt, a colored listing and
/// a command's output in its history.
pub fn snapshot(thread: ThreadId, terminal: &str) -> SessionSnapshot {
    let history = [
        "\x1b[1;32mtern\x1b[0m:\x1b[1;34m~/project\x1b[0m$ ls\r\n",
        "\x1b[1;34mcrates\x1b[0m  \x1b[1;34mdocs\x1b[0m  Cargo.lock  Cargo.toml  \x1b[1;32mscript.sh\x1b[0m\r\n",
        "\x1b[1;32mtern\x1b[0m:\x1b[1;34m~/project\x1b[0m$ cargo test\r\n",
        "\x1b[32mtest result: ok.\x1b[0m 12 passed; \x1b[31m0 failed\x1b[0m\r\n",
        "\x1b[1;32mtern\x1b[0m:\x1b[1;34m~/project\x1b[0m$ ",
    ]
    .concat();
    SessionSnapshot {
        thread_id: thread,
        terminal_id: terminal.to_owned(),
        cwd: "/tmp/project".to_owned(),
        worktree_path: None,
        status: SessionStatus::Running,
        pid: None,
        history,
        exit_code: None,
        label: String::new(),
        cols: None,
        rows: None,
        error: None,
    }
}
