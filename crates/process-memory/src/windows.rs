//! The private working set, which Task Manager's Memory column shows: the pages
//! in memory that no other process can use, without the files it maps.
// Only the process status API gives it, and calling it is unsafe. Each block
// below says what keeps it sound.
#![allow(unsafe_code)]

use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX2,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

pub fn footprint(pid: u32) -> Option<u64> {
    // SAFETY: it takes no pointer, and returns null or a handle of our own.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    // SAFETY: the handle was just opened, and nothing else closes it.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX2 {
        cb: size,
        ..Default::default()
    };
    // SAFETY: the handle is open, and Windows writes at most `size` bytes, which
    // `counters` holds. Any of its versions starts as the type it takes does.
    let read = unsafe {
        K32GetProcessMemoryInfo(process.as_raw_handle(), (&raw mut counters).cast(), size)
    };
    (read != 0).then_some(counters.PrivateWorkingSetSize as u64)
}
