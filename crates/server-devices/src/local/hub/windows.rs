//! Recover only the recorded Node child of a server that is gone.
//! Keep the same process handle from inspecting it through ending it.

// The Windows process and command-line APIs need native handles and buffers.
// Each call below keeps the owning handle or allocation alive for the borrow.
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};

use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessCommandLineInformation,
};
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, FILETIME, LocalFree, UNICODE_STRING, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

use super::{Child, Record, identity};

pub(super) fn child_started(child: &Child) -> Option<u64> {
    let handle = child.raw_handle()?;
    // SAFETY: the child is borrowed until the query returns.
    started(unsafe { BorrowedHandle::borrow_raw(handle) })
}

fn started(process: BorrowedHandle<'_>) -> Option<u64> {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the process is open and all four outputs are writable.
    let ok = unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    (ok != 0).then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn open(pid: u32, access: u32) -> io::Result<OwnedHandle> {
    // SAFETY: OpenProcess either returns null or a new owned process handle.
    let raw = unsafe { OpenProcess(access | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the non-null handle has no other owner.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

/// Whether process `pid` has ended. One that may not be asked counts as running.
pub(crate) fn gone(pid: u32) -> bool {
    match open(pid, PROCESS_SYNCHRONIZE) {
        // SAFETY: this zero-time wait only checks the open process.
        Ok(process) => unsafe { WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_OBJECT_0 },
        Err(error) => error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32),
    }
}

pub(super) async fn reap(record: &Record) {
    let (Some(owner), Some(created)) = (record.owner, record.started) else {
        return;
    };
    if owner == 0 || record.pid == 0 || record.pid == std::process::id() || record.port == 0 {
        return;
    }
    // The owner might still be using its hub.
    if !gone(owner) {
        return;
    }
    let Ok(process) = open(record.pid, PROCESS_TERMINATE) else {
        return;
    };
    if started(process.as_handle()) != Some(created)
        || !arguments(process.as_handle()).is_some_and(|args| identity::matches(record, &args))
    {
        return;
    }
    // SAFETY: this is still the exact process we checked. Never end a tree
    // or look it up again by id, even if the original exits in the meantime.
    if unsafe { TerminateProcess(process.as_raw_handle(), 1) } == 0 {
        tracing::warn!("Could not stop the previous device hub");
    }
}

fn arguments(process: BorrowedHandle<'_>) -> Option<Vec<OsString>> {
    // A UNICODE_STRING holds at most u16::MAX bytes. Query only the candidate
    // child, never other programs' command lines. An unsupported query is a miss.
    let mut storage =
        vec![0usize; (size_of::<UNICODE_STRING>() + 65536).div_ceil(size_of::<usize>())];
    let mut written = 0;
    // SAFETY: storage is pointer-aligned for UNICODE_STRING, and the size is in bytes.
    let status = unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            ProcessCommandLineInformation,
            storage.as_mut_ptr().cast(),
            size_of_val(storage.as_slice()) as u32,
            &mut written,
        )
    };
    if status != 0 || (written as usize) < size_of::<UNICODE_STRING>() {
        return None;
    }
    // SAFETY: the successful query initialized the aligned header.
    let header = unsafe { storage.as_ptr().cast::<UNICODE_STRING>().read() };
    let offset = header.Buffer.addr().checked_sub(storage.as_ptr().addr())?;
    let length = usize::from(header.Length);
    if offset < size_of::<UNICODE_STRING>()
        || !offset.is_multiple_of(2)
        || !length.is_multiple_of(2)
    {
        return None;
    }
    // SAFETY: storage is initialized and aligned. Take only the range returned
    // inside it, then terminate our own copy before asking Windows to split it.
    let words = unsafe {
        std::slice::from_raw_parts(
            storage.as_ptr().cast::<u16>(),
            size_of_val(storage.as_slice()) / 2,
        )
    };
    let end = offset.checked_add(length)?;
    if end > written as usize {
        return None;
    }
    let mut line = words.get(offset / 2..end / 2)?.to_vec();
    if line.is_empty() || line.contains(&0) {
        return None;
    }
    line.push(0);
    let mut count = 0;
    // SAFETY: line is NUL-terminated and count is writable.
    let argv = unsafe { CommandLineToArgvW(line.as_ptr(), &mut count) };
    if argv.is_null() {
        return None;
    }
    // SAFETY: the result owns count pointers to terminated strings in one
    // allocation. Copy the strings before freeing that allocation once.
    unsafe {
        let args = std::slice::from_raw_parts(argv, count as usize)
            .iter()
            .map(|&ptr| {
                let mut len = 0;
                while *ptr.add(len) != 0 {
                    len += 1;
                }
                OsString::from_wide(std::slice::from_raw_parts(ptr, len))
            })
            .collect();
        LocalFree(argv.cast());
        Some(args)
    }
}
