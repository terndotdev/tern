//! Programs the server's tests start in place of real ones, such as `codex`: each is a short script
//! for `sh` or Python, and answers what a test needs of the program.
//!
//! Unix starts a script as a program. Windows starts only an `.exe` by itself, so there a stand-in
//! is a small one that carries the script and hands it to the shell of Git for Windows, or to
//! Python. Both are on every Windows machine that builds tern (`CONTRIBUTING.md`, "Windows").

use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

/// Writes the program `name` to `folder`, and returns its file: `name` itself, or on Windows
/// `name.exe`. `script` starts with the `#!` line of what runs it.
pub fn write(folder: &Path, name: &str, script: &str) -> io::Result<PathBuf> {
    let path = folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&path, contents(script)?)?;
    platform::allow_running(&path)?;
    Ok(path)
}

/// What the file of a program that runs `script` holds, for a test that packs one.
pub fn contents(script: &str) -> io::Result<Vec<u8>> {
    platform::contents(script)
}

/// The Python that runs a script, for a test in which the program itself must hold its pipes: on
/// Windows a stand-in holds them too, until its script ends.
pub fn python() -> io::Result<PathBuf> {
    platform::python()
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::process::{Command, Stdio};

    use super::*;

    #[test]
    fn a_stand_in_reads_its_arguments_and_input_and_answers() {
        let shell = "#!/bin/sh\nread -r line\nprintf '%s|' \"$@\" \"$line\" \"$(basename \"$0\")\" '\\\\' \"$(env | grep -c TERN_STAND_IN)\"\necho oops >&2\nexit 7\n";
        let python = "#!/usr/bin/env python3\nimport sys, os\nname = os.path.basename(__file__)\nprint(*sys.argv[1:], input(), name, '\\\\\\\\', 0, sep='|', end='|')\nprint('oops', file=sys.stderr)\nsys.exit(7)\n";
        let folder = std::env::temp_dir().join(format!("tern-stand-in-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (name, script) in [("shell", shell), ("snake", python)] {
            let program = write(&folder, name, script).unwrap();
            let mut child = Command::new(&program)
                .args(["two words", "a\"quote\"", "", "it's", r"C:\a b\\", "*"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(b"asked\n").unwrap();
            let output = child.wait_with_output().unwrap();
            let file = program.file_name().unwrap().to_string_lossy();
            let expected = format!(r#"two words|a"quote"||it's|C:\a b\\|*|asked|{file}|\\|0|"#);
            assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
            assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), "oops");
            assert_eq!(output.status.code(), Some(7));
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_stand_in_finds_its_python_whatever_its_path_is() {
        let folder = std::env::temp_dir().join(format!("tern-no-path-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = write(&folder, "snake", "#!/usr/bin/env python3\nprint('runs')\n").unwrap();
        let output = Command::new(&program)
            .env("PATH", &folder)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "runs");
        std::fs::remove_dir_all(folder).unwrap();
    }
}
