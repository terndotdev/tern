//! `claude.exe` for the installed app scenario on Windows, where the Claude Agent SDK starts no
//! script: runs the `fake-claude.mjs` beside it with the Node on `PATH`. `windows.mjs` compiles it.

use std::process::{Command, exit};

fn main() -> std::io::Result<()> {
    let fake = std::env::current_exe()?.with_file_name("fake-claude.mjs");
    let ended = Command::new("node")
        .arg(fake)
        .args(std::env::args_os().skip(1))
        .status()?;
    exit(ended.code().unwrap_or(1))
}
