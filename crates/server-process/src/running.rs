//! Ending a program that runs already, such as a local server a terminal's command started.

// Only the process calls end one, and calling them is unsafe. Each block below says what keeps it
// sound.
#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, OwnedHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

use crate::list::{open, processes, started};

/// How long a program may take to be gone once it was ended.
const EXIT_WAIT: Duration = Duration::from_secs(5);

/// A program that is being ended. Its id stays its own while this is held.
struct Ending {
    id: u32,
    started: u64,
    process: OwnedHandle,
}

/// Ends program `pid` and everything it started, and waits for them to be gone. Windows has no
/// signal that asks a program to stop, so each ends at once. One that is gone already is fine.
pub fn end_running(pid: u32) -> io::Result<()> {
    let mut tree: Vec<Ending> = Ending::open(pid)?.into_iter().collect();
    let mut ended = 0;
    while ended < tree.len() {
        for program in &tree[ended..] {
            program.end()?;
        }
        ended = tree.len();
        // What they started has their ids for its parent still.
        for listed in processes()? {
            let Some(parent) = tree.iter().find(|program| program.id == listed.parent) else {
                continue;
            };
            let after = parent.started;
            if tree.iter().any(|program| program.id == listed.id) {
                continue;
            }
            // An older one is the child of a program that had the id before.
            tree.extend(Ending::open(listed.id)?.filter(|program| program.started >= after));
        }
    }
    Ok(())
}

impl Ending {
    fn open(id: u32) -> io::Result<Option<Self>> {
        let Some(process) = open(id, PROCESS_TERMINATE | PROCESS_SYNCHRONIZE)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            id,
            started: started(process.as_handle())?,
            process,
        }))
    }

    /// Ends the program, and waits until it can start nothing more.
    fn end(&self) -> io::Result<()> {
        // SAFETY: the process is open. 1 is the exit code `std` ends a process with.
        let result = unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
        let refused = (result == 0).then(io::Error::last_os_error);
        // Windows refuses for one that has just exited by itself too.
        let wait = if refused.is_some() {
            Duration::ZERO
        } else {
            EXIT_WAIT
        };
        // SAFETY: the process is open.
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), wait.as_millis() as u32) }
        {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            _ => Err(refused.unwrap_or_else(|| {
                io::Error::new(io::ErrorKind::TimedOut, "the program did not end in time")
            })),
        }
    }
}
