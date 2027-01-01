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

/// What every Python script can use to note something in a file that other programs note in too.
/// Python's own `open(path, "a")` looks for the end on Windows and then writes there, so of two
/// programs at once one writes over the other. The shell's `>>` and Node's `appendFile` do not.
const APPEND_LINE: &str = r#"def append_line(path, line):
    import os
    if os.name == "nt":
        import _winapi, msvcrt
        # With the right to append alone (4), Windows finds the end and writes in one step. The
        # others are to share the file (3) and to make a missing one (4).
        file = msvcrt.open_osfhandle(_winapi.CreateFile(path, 4, 3, 0, 4, 0, 0), 0)
    else:
        file = os.open(path, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o666)
    os.write(file, (line + "\n").encode())
    os.close(file)
"#;

/// Writes the program `name` to `folder`, and returns its file: `name` itself, or on Windows
/// `name.exe`. `script` starts with the `#!` line of what runs it. One for Python can call
/// `append_line(path, line)`, which loses no line when several programs write to a file at once.
pub fn write(folder: &Path, name: &str, script: &str) -> io::Result<PathBuf> {
    let path = folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&path, contents(script)?)?;
    platform::allow_running(&path)?;
    Ok(path)
}

/// What the file of a program that runs `script` holds, for a test that packs one.
pub fn contents(script: &str) -> io::Result<Vec<u8>> {
    match script.split_once('\n') {
        Some((first, rest)) if first.contains("python") => {
            platform::contents(&format!("{first}\n{APPEND_LINE}{rest}"))
        }
        _ => platform::contents(script),
    }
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

    /// Programs that noted what they were started with at once left half a line on Windows, and the
    /// test that read it failed now and then.
    #[test]
    fn no_line_is_lost_when_programs_append_to_a_file_at_once() {
        const LINES: usize = 200;
        let python = "#!/usr/bin/env python3\nimport sys\nfor n in range(int(sys.argv[2])):\n    append_line(sys.argv[1], sys.argv[3] * (n % 7 + 1))\n";
        let shell = "#!/bin/sh\nn=0\nwhile [ $n -lt \"$2\" ]; do echo \"$3$3$3\" >> \"$1\"; n=$((n + 1)); done\n";
        let folder = std::env::temp_dir().join(format!("tern-append-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let log = folder.join("log");
        let programs = [("snake", python), ("shell", shell)]
            .map(|(name, script)| write(&folder, name, script).unwrap());
        let mut running: Vec<_> = ["a", "b", "c", "d", "e", "f", "g", "h"]
            .into_iter()
            .zip(programs.iter().cycle())
            .map(|(letter, program)| {
                let mut command = Command::new(program);
                command.arg(&log).arg(LINES.to_string()).arg(letter);
                (letter, command.spawn().unwrap())
            })
            .collect();
        for (_, child) in &mut running {
            assert!(child.wait().unwrap().success());
        }
        let noted = std::fs::read_to_string(&log).unwrap();
        for (letter, _) in running {
            let whole = |line: &&str| !line.is_empty() && line.replace(letter, "").is_empty();
            assert_eq!(noted.lines().filter(whole).count(), LINES, "{letter}");
        }
        assert_eq!(noted.lines().count(), 8 * LINES);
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
