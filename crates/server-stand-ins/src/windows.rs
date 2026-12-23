use std::io;
use std::path::{Path, PathBuf};

/// The program that runs a script written after its end (`launcher.rs`).
const LAUNCHER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/launcher.exe"));

pub(super) fn contents(script: &str) -> io::Result<Vec<u8>> {
    let first = script.lines().next().unwrap_or_default();
    let interpreter = if first.contains("python") {
        on_path("python.exe")
    } else {
        // `git.exe` is in `cmd` or `mingw64\bin` of its folder, and the shell in `bin`.
        on_path("git.exe").and_then(|git| {
            git.ancestors()
                .map(|folder| folder.join(r"bin\sh.exe"))
                .find(|shell| shell.is_file())
        })
    };
    let interpreter = interpreter.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("Install what runs {first:?}: Git for Windows, or Python, and put it on PATH."),
        )
    })?;
    let mut program = LAUNCHER.to_vec();
    for part in [&*interpreter.to_string_lossy(), script] {
        program.extend(part.as_bytes());
        program.extend((part.len() as u64).to_le_bytes());
    }
    Ok(program)
}

/// The first `program` on `PATH` that is a file with something in it, which the Microsoft Store's
/// offers to install Python are not.
fn on_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|folder| folder.join(program))
        .find(|path| std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.len() > 0))
}

/// Windows runs a file by its extension.
pub(super) fn allow_running(_program: &Path) -> io::Result<()> {
    Ok(())
}
