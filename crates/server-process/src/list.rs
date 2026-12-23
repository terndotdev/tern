//! The processes that run now, and when one started.

// Only the Toolhelp and process calls tell it, and calling them is unsafe. Each block below says
// what keeps it sound.
#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, FILETIME};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::windows::{owned, snapshot, succeeded};

/// A process in the list. Its parent may be gone, and the parent's id another process's by now.
pub(crate) struct Listed {
    pub(crate) id: u32,
    pub(crate) parent: u32,
}

pub(crate) fn processes() -> io::Result<Vec<Listed>> {
    let list = snapshot(TH32CS_SNAPPROCESS)?;
    let mut process = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut processes = Vec::new();
    // SAFETY: the snapshot is open, and `process` says its size.
    let mut found = unsafe { Process32FirstW(list.as_raw_handle(), &raw mut process) };
    while found != 0 {
        processes.push(Listed {
            id: process.th32ProcessID,
            parent: process.th32ParentProcessID,
        });
        // SAFETY: as for the first.
        found = unsafe { Process32NextW(list.as_raw_handle(), &raw mut process) };
    }
    match io::Error::last_os_error() {
        end if end.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) => Ok(processes),
        error => Err(error),
    }
}

/// Opens process `id` with `access` and to ask when it started, or `None` when it is gone. No
/// other process gets its id while it is open.
pub(crate) fn open(id: u32, access: PROCESS_ACCESS_RIGHTS) -> io::Result<Option<OwnedHandle>> {
    let access = access | PROCESS_QUERY_LIMITED_INFORMATION;
    // SAFETY: it takes no pointer, and `owned` checks what it returns.
    match unsafe { owned(OpenProcess(access, 0, id)) } {
        Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => Ok(None),
        process => process.map(Some),
    }
}

/// When a process started, in the 100 ns steps Windows counts.
pub(crate) fn started(process: BorrowedHandle<'_>) -> io::Result<u64> {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the process is open, and each pointer is to a `FILETIME` of ours.
    succeeded(unsafe { GetProcessTimes(process.as_raw_handle(), created, exited, kernel, user) })?;
    Ok(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}
