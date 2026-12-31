//! The server's standard input, which nothing it starts may get.
//!
//! tern's app holds the other end, and a thread of the server reads from it all the time, to end
//! with the app. A program gets the standard input of the one that starts it unless told
//! otherwise, and on Windows it cannot even ask what kind of input that is while a read on it is
//! under way. Git does as it starts, so it never got further (#1793).

use std::fs::File;
use std::io;

/// Takes the standard input from its place and leaves an empty one there, which is what every
/// program started from now on inherits. Call it before anything starts a program or reads the
/// input.
pub(crate) fn set_aside() -> io::Result<File> {
    platform::set_aside()
}

#[cfg(unix)]
mod platform {
    use std::fs::File;
    use std::io;
    use std::os::fd::AsFd;

    pub(super) fn set_aside() -> io::Result<File> {
        let empty = File::open("/dev/null")?;
        // The copy closes in the programs the server starts.
        let input = io::stdin().as_fd().try_clone_to_owned()?;
        nix::unistd::dup2_stdin(empty)?;
        Ok(input.into())
    }
}

#[cfg(windows)]
// Only these calls reach the place itself, and calling them is unsafe. Each block below says what
// keeps it sound.
#[allow(unsafe_code)]
mod platform {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle};

    use windows_sys::Win32::Foundation::{
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    };
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE, SetStdHandle};

    pub(super) fn set_aside() -> io::Result<File> {
        let empty = File::open("NUL")?;
        // SAFETY: it only reads the place.
        let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if input == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        if input.is_null() {
            // Started without one, which reads as one that has ended.
            return Ok(empty);
        }
        // SAFETY: the handle is the one this process was started with, and nothing has closed it.
        if unsafe { SetHandleInformation(input, HANDLE_FLAG_INHERIT, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the handle is open, and stays so once it is in place: `into_raw_handle` below
        // keeps `empty` from closing it.
        if unsafe { SetStdHandle(STD_INPUT_HANDLE, empty.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _ = empty.into_raw_handle();
        // SAFETY: the handle is open, and out of its place nothing else in the process uses or
        // closes it.
        Ok(unsafe { File::from_raw_handle(input) })
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    use super::*;

    /// Far longer than it takes, so a busy CI machine does not fail it.
    const PATIENCE: Duration = Duration::from_secs(30);
    /// Set for the process that stands in for the server.
    const SERVER: &str = "TERN_INPUT_TEST_SERVER";
    /// The object id of an empty file.
    const EMPTY: &str = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";

    /// The hang of #1793, for any program whose input nobody thought of.
    #[tokio::test]
    async fn a_program_started_without_an_input_finds_an_empty_one_while_the_app_is_read() {
        let mut server = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "input::tests::stands_in_for_the_server"])
            .arg("--nocapture")
            .env(SERVER, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut app = server.stdin.take().unwrap();
        let mut said = tokio::io::BufReader::new(server.stdout.take().unwrap()).lines();
        let run = async {
            app.write_all(b"hello\n").await.unwrap();
            let mut until = async |wanted: &str| {
                while let Some(line) = said.next_line().await.unwrap() {
                    if line.ends_with(wanted) {
                        return;
                    }
                }
                panic!("the server ended before it said {wanted:?}");
            };
            until("the app said hello").await;
            until(&format!("git read {EMPTY}")).await;
            // The app quits.
            drop(app);
            until("the app is gone").await;
            assert!(server.wait().await.unwrap().success());
        };
        tokio::time::timeout(PATIENCE, run)
            .await
            .expect("the server waits");
    }

    /// The other process of the test above; alone it checks nothing.
    #[test]
    fn stands_in_for_the_server() {
        if std::env::var_os(SERVER).is_none() {
            return;
        }
        let mut app = BufReader::new(set_aside().unwrap()).lines();
        println!("\nthe app said {}", app.next().unwrap().unwrap());
        let reads = std::thread::spawn(move || app.next().is_none());
        // Reads its input to the end, which the app's does not come to while the app runs.
        let git = std::process::Command::new("git")
            .args(["hash-object", "--stdin"])
            .stdin(Stdio::inherit())
            .output()
            .unwrap();
        println!("git read {}", String::from_utf8_lossy(&git.stdout).trim());
        assert!(reads.join().unwrap());
        println!("the app is gone");
    }
}
