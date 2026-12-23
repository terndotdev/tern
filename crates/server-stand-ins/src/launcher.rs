//! What a stand-in is on Windows, which starts no script by itself: this program, with the script
//! after its end. It runs the script with the shell or Python found when the stand-in was made.
//! `build.rs` builds it on its own, without the crate.

use std::error::Error;
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("The stand-in did not run: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<u8, Box<dyn Error>> {
    let program = std::env::current_exe()?;
    let bytes = std::fs::read(&program)?;
    let (rest, script) = last_part(&bytes)?;
    let (_, interpreter) = last_part(rest)?;
    let program = program.to_string_lossy().replace('\\', "/");
    let mut command = Command::new(interpreter);
    command.arg("-c");
    if interpreter.to_ascii_lowercase().ends_with("python.exe") {
        command.arg(format!("__file__ = {program:?}\n{script}"));
        // As elsewhere, not the code page of the machine.
        command.env("PYTHONUTF8", "1");
    } else {
        // A shell takes the name of the script after the script.
        command.arg(script).arg(program);
    }
    let status = command.args(std::env::args_os().skip(1)).status()?;
    Ok(status
        .code()
        .and_then(|code| code.try_into().ok())
        .unwrap_or(1))
}

/// Splits off the text that ends `bytes`, which its length in eight bytes follows.
fn last_part(bytes: &[u8]) -> Result<(&[u8], &str), Box<dyn Error>> {
    let (rest, length) = bytes.split_last_chunk().ok_or("no script follows it")?;
    let length = usize::try_from(u64::from_le_bytes(*length))?;
    let start = rest.len().checked_sub(length).ok_or("its script is cut")?;
    let (rest, text) = rest.split_at(start);
    Ok((rest, std::str::from_utf8(text)?))
}
