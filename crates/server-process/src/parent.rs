//! The program that started this one.

// Only the call for this process's own handle, which is unsafe, names it to Windows. The block
// below says what keeps it sound.
#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::{AsHandle, BorrowedHandle, OwnedHandle};

use windows_sys::Win32::System::Threading::{GetCurrentProcess, PROCESS_SYNCHRONIZE};

use crate::list::{open, processes, started};
use crate::windows::exited;

/// Blocks until the program that started this one has ended.
pub fn wait_for_parent() -> io::Result<()> {
    match parent()? {
        Some(parent) => exited(parent.as_handle()),
        None => Ok(()),
    }
}

/// The parent while it runs.
fn parent() -> io::Result<Option<OwnedHandle>> {
    let own = std::process::id();
    let listed = processes()?.into_iter().find(|process| process.id == own);
    let Some(listed) = listed else {
        return Err(io::Error::other("this process is not in the process list"));
    };
    let Some(process) = open(listed.parent, PROCESS_SYNCHRONIZE)? else {
        return Ok(None);
    };
    // SAFETY: this process's handle to itself is always open, and needs no closing.
    let own = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) };
    // Windows gives the ids of ended processes away again, so a younger process is another one.
    Ok((started(process.as_handle())? <= started(own)?).then_some(process))
}
