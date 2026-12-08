//! What the terminals scenario reads its streams with, and the workspace and home it runs in.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::harness::*;

/// How long a stream may stay quiet before a wait gives up.
pub const QUIET: Duration = Duration::from_secs(10);

const PROFILES: &[&str] = &[
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
    ".bash_profile",
    ".profile",
    ".bashrc",
];

/// Writes shell profiles into `home` that pin `PATH`, so both servers' shells see the same tools.
pub fn pinned_home(home: &Path, path: &str) {
    std::fs::create_dir_all(home).unwrap();
    for profile in PROFILES {
        std::fs::write(home.join(profile), format!("export PATH='{path}'\n")).unwrap();
    }
}

/// A repository at `root/main` with one commit, and a worktree of it at `root/wt` on `wt-branch`.
pub fn prepare_workspace(root: &Path) {
    let main_dir = root.join("main");
    let wt_dir = root.join("wt");
    repository(&main_dir);
    std::fs::write(main_dir.join("README.md"), "main\n").unwrap();
    git(&main_dir, &["add", "README.md"]);
    git(
        &main_dir,
        &[
            "-c",
            "user.name=tern",
            "-c",
            "user.email=tern@example.invalid",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    );
    git(
        &main_dir,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "wt-branch",
            &wt_dir.to_string_lossy(),
            "main",
        ],
    );
}

/// One stream and the socket it runs on, which also carries the requests sent beside it.
pub struct Stream {
    socket: Socket,
    id: u64,
    streamed: Streamed,
}

impl Stream {
    /// Opens a socket to `address` and starts `method` on it as request 1.
    pub async fn open(address: &str, method: &str, payload: &Value) -> Self {
        Self::start(open(address).await, 1, method, payload).await
    }

    /// Starts `method` as request `id` on a socket that is already open.
    pub async fn start(mut socket: Socket, id: u64, method: &str, payload: &Value) -> Self {
        start_stream(&mut socket, id, method, payload).await;
        Self {
            socket,
            id,
            streamed: Streamed::default(),
        }
    }

    pub fn items(&self) -> &[Value] {
        &self.streamed.items
    }

    /// Reads the stream until `done` holds, it ends, or it stays quiet for `quiet`.
    pub async fn until(&mut self, done: impl Fn(&[Value]) -> bool, quiet: Duration) {
        collect(&mut self.socket, self.id, &mut self.streamed, done, quiet).await;
    }

    pub async fn until_snapshot(&mut self) {
        self.until(|items| has_type(items, "snapshot"), QUIET).await;
    }

    pub async fn until_output(&mut self, needle: &str) {
        self.until(|items| output_text(items).contains(needle), QUIET)
            .await;
    }

    /// Sends request `id` beside the stream and returns its exit.
    pub async fn call(&mut self, id: u64, method: &str, payload: &Value) -> Value {
        call_beside(
            &mut self.socket,
            id,
            method,
            payload,
            self.id,
            &mut self.streamed,
        )
        .await
    }

    /// Sends request `id` beside the stream and asserts it succeeds.
    pub async fn ok(&mut self, id: u64, method: &str, payload: &Value) -> Value {
        let exit = self.call(id, method, payload).await;
        assert_eq!(exit["_tag"], "Success", "{method} failed: {exit}");
        exit
    }
}

pub fn has_type(items: &[Value], kind: &str) -> bool {
    items.iter().any(|item| item["type"] == kind)
}

/// The terminal text a stream carried: snapshot history and output, in order.
pub fn output_text(items: &[Value]) -> String {
    let mut out = String::new();
    for item in items {
        match item["type"].as_str() {
            Some("snapshot") => {
                if let Some(history) = item["snapshot"]["history"].as_str() {
                    out.push_str(history);
                }
            }
            Some("output") => {
                if let Some(data) = item["data"].as_str() {
                    out.push_str(data);
                }
            }
            _ => {}
        }
    }
    out
}

pub fn parse_port_marker(text: &str) -> Option<u16> {
    let idx = text.rfind("TERN_PORT=")?;
    let rest = &text[idx + "TERN_PORT=".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// The latest metadata the stream sent for `terminal_id`.
pub fn metadata_entry<'a>(items: &'a [Value], terminal_id: &str) -> Option<&'a Value> {
    items
        .iter()
        .rev()
        .find_map(|item| match item["type"].as_str() {
            Some("upsert") if item["terminal"]["terminalId"] == terminal_id => {
                Some(&item["terminal"])
            }
            Some("snapshot") => item["terminals"]
                .as_array()
                .and_then(|arr| arr.iter().find(|t| t["terminalId"] == terminal_id)),
            _ => None,
        })
}

pub fn has_metadata_event(items: &[Value], event_type: &str, terminal_id: &str) -> bool {
    items.iter().any(|item| {
        if item["type"] != event_type {
            return false;
        }
        match event_type {
            "upsert" => item["terminal"]["terminalId"] == terminal_id,
            _ => item["terminalId"] == terminal_id,
        }
    })
}

/// The latest discovered server on `port` that `t-term`'s `term-port` owns.
pub fn owned_server(lists: &[Value], port: u16) -> Option<&Value> {
    lists.iter().rev().find_map(|list| {
        list["servers"].as_array()?.iter().find(|server| {
            server["port"] == port
                && server["terminal"]["threadId"] == "t-term"
                && server["terminal"]["terminalId"] == "term-port"
        })
    })
}

/// A failed exit's `reason`, read from its first cause.
pub fn failure_reason(exit: &Value) -> Option<&str> {
    exit["cause"][0]["error"]["reason"].as_str()
}
