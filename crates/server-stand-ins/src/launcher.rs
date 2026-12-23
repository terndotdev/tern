//! What a stand-in is on Windows, which starts no script by itself: this program, with the script
//! after its end. It runs the script with the shell or Python found when the stand-in was made.
//! `build.rs` builds it on its own, without the crate.

use std::error::Error;
use std::ffi::OsString;
use std::process::{Command, ExitCode};

/// Carries the script to the shell. Git's shell reads the quotes and backslashes of a command line
/// by rules of its own, and changes some.
const SCRIPT: &str = "TERN_STAND_IN";

/// Runs the script in [`SCRIPT`], out of sight of what it starts.
const RUN_SCRIPT: &str =
    "tern_stand_in=$TERN_STAND_IN; unset TERN_STAND_IN; eval \"$tern_stand_in\"";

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
    let arguments = std::env::args_os().skip(1);
    let mut command = Command::new(interpreter);
    command.arg("-c");
    if interpreter.to_ascii_lowercase().ends_with("python.exe") {
        command
            .arg(format!("__file__ = {program:?}\n{script}"))
            .args(arguments);
        // As elsewhere, not the code page of the machine.
        command.env("PYTHONUTF8", "1");
    } else {
        // A shell takes the name of the script after the script.
        command.arg(RUN_SCRIPT).arg(program);
        command.env(SCRIPT, with_arguments(script, arguments));
        // What the script starts gets its arguments as they are, not with paths rewritten.
        command.env("MSYS_NO_PATHCONV", "1");
    }
    let status = command.status()?;
    Ok(status
        .code()
        .and_then(|code| code.try_into().ok())
        .unwrap_or(1))
}

/// `script`, started with `arguments`.
fn with_arguments(script: &str, arguments: impl Iterator<Item = OsString>) -> String {
    let mut text = "set --".to_owned();
    for argument in arguments {
        let argument = argument.to_string_lossy().replace('\'', r"'\''");
        text.push_str(&format!(" '{argument}'"));
    }
    text.push('\n');
    text.push_str(script);
    text
}

/// Splits off the text that ends `bytes`, which its length in eight bytes follows.
fn last_part(bytes: &[u8]) -> Result<(&[u8], &str), Box<dyn Error>> {
    let (rest, length) = bytes.split_last_chunk().ok_or("no script follows it")?;
    let length = usize::try_from(u64::from_le_bytes(*length))?;
    let start = rest.len().checked_sub(length).ok_or("its script is cut")?;
    let (rest, text) = rest.split_at(start);
    Ok((rest, std::str::from_utf8(text)?))
}
