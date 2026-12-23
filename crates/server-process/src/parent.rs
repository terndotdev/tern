//! The program that started this one.

// Only the process calls tell it, and calling them is unsafe. Each block below says what keeps it
// sound.
#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, FILETIME};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE,
};

use crate::windows::{exited, owned, snapshot, succeeded};

/// Blocks until the program that started this one has ended.
pub fn wait_for_parent() -> io::Result<()> {
    match parent()? {
        Some(parent) => exited(parent.as_handle()),
        None => Ok(()),
    }
}

/// The parent while it runs.
fn parent() -> io::Result<Option<OwnedHandle>> {
    let pid = parent_id()?;
    let access = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
    // SAFETY: it takes no pointer, and `owned` checks what it returns.
    let process = match unsafe { owned(OpenProcess(access, 0, pid)) } {
        // No process has the id any more.
        Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {
            return Ok(None);
        }
        process => process?,
    };
    // SAFETY: this process's handle to itself is always open, and needs no closing.
    let own = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) };
    // Windows gives the ids of ended processes away again, so a younger process is another one.
    Ok((started(process.as_handle())? <= started(own)?).then_some(process))
}

fn parent_id() -> io::Result<u32> {
    let own = std::process::id();
    let processes = snapshot(TH32CS_SNAPPROCESS)?;
    let mut process = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: the snapshot is open, and `process` says its size.
    let mut found = unsafe { Process32FirstW(processes.as_raw_handle(), &raw mut process) };
    while found != 0 {
        if process.th32ProcessID == own {
            return Ok(process.th32ParentProcessID);
        }
        // SAFETY: as for the first.
        found = unsafe { Process32NextW(processes.as_raw_handle(), &raw mut process) };
    }
    Err(io::Error::other("this process is not in the process list"))
}

/// When a process started, in the 100 ns steps Windows counts.
fn started(process: BorrowedHandle<'_>) -> io::Result<u64> {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the process is open, and each pointer is to a `FILETIME` of ours.
    succeeded(unsafe { GetProcessTimes(process.as_raw_handle(), created, exited, kernel, user) })?;
    Ok(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}
