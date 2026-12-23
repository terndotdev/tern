//! Hears the exceptions Windows ends a crashed process with.
// Hearing an exception, reading the stack it left and what is loaded go through
// the system's own calls. Each block below says what keeps it sound.
#![allow(unsafe_code)]

use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{
    EXCEPTION_ACCESS_VIOLATION, EXCEPTION_IN_PAGE_ERROR, EXCEPTION_STACK_OVERFLOW, HMODULE,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, LPTOP_LEVEL_EXCEPTION_FILTER,
    RtlCaptureStackBackTrace, SetUnhandledExceptionFilter,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::ProcessStatus::{
    K32EnumProcessModules, K32GetModuleInformation, MODULEINFO,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId, Sleep};

use super::{FRAMES, Fault, Image};

/// What heard a crash before.
static BEFORE: OnceLock<LPTOP_LEVEL_EXCEPTION_FILTER> = OnceLock::new();

/// The main thread's id.
static MAIN: AtomicU32 = AtomicU32::new(0);

/// How long another thread that crashed waits for the first to be written
/// down, in milliseconds.
const ENDS_WITHIN: u32 = 5000;

pub(super) fn hear() -> io::Result<()> {
    // SAFETY: it only returns a number.
    MAIN.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
    // SAFETY: `crashed` lives as long as the process.
    let before = unsafe { SetUnhandledExceptionFilter(Some(crashed)) };
    let _ = BEFORE.set(before);
    Ok(())
}

/// Windows calls it on the thread that crashed, on top of its stack, once
/// nothing in the process took the exception.
unsafe extern "system" fn crashed(pointers: *const EXCEPTION_POINTERS) -> i32 {
    if super::is_first() {
        // SAFETY: Windows passes valid pointers, which live as long as this
        // call.
        let exception = unsafe {
            pointers
                .as_ref()
                .and_then(|pointers| pointers.ExceptionRecord.as_ref())
        };
        if let Some(exception) = exception {
            let code = exception.ExceptionCode;
            // The second word of these two is the address.
            let of_memory = [EXCEPTION_ACCESS_VIOLATION, EXCEPTION_IN_PAGE_ERROR].contains(&code)
                && exception.NumberParameters >= 2;
            // SAFETY: it only returns a number.
            let thread = unsafe { GetCurrentThreadId() };
            let fault = Fault {
                name: format_args!("{code:#010X}"),
                address: of_memory.then(|| exception.ExceptionInformation[1]),
                stack_overflow: code == EXCEPTION_STACK_OVERFLOW,
                thread: if thread == MAIN.load(Ordering::Relaxed) {
                    "main"
                } else {
                    ""
                },
                pc: exception.ExceptionAddress as usize,
            };
            super::record(&fault, trace);
        }
    } else {
        // SAFETY: it only waits.
        unsafe { Sleep(ENDS_WITHIN) };
    }
    match BEFORE.get() {
        // SAFETY: it was there to be called with these pointers.
        Some(Some(before)) => unsafe { before(pointers) },
        // So Windows ends the process as it would have.
        _ => EXCEPTION_CONTINUE_SEARCH,
    }
}

/// The frames from the handler on, through the one that crashed.
fn trace(frames: &mut [usize; FRAMES]) -> usize {
    // SAFETY: an address is as large as a pointer, and it writes at most as
    // many as there is room for.
    let count = unsafe {
        RtlCaptureStackBackTrace(
            0,
            FRAMES as u32,
            frames.as_mut_ptr().cast(),
            ptr::null_mut(),
        )
    };
    count.into()
}

/// What is loaded that is not `known`.
pub(super) fn new_images(known: &HashSet<(usize, usize)>) -> Vec<Image> {
    let mut modules: Vec<HMODULE> = vec![ptr::null_mut(); 1024];
    let size = |modules: &[HMODULE]| u32::try_from(size_of_val(modules)).unwrap_or(u32::MAX);
    let mut needed = 0;
    // SAFETY: this only returns a handle that needs no closing.
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: it writes at most as many bytes as it is told there are.
    let listed = unsafe {
        K32EnumProcessModules(process, modules.as_mut_ptr(), size(&modules), &mut needed)
    };
    if listed == 0 {
        return Vec::new();
    }
    modules.truncate(needed as usize / size_of::<HMODULE>());
    modules
        .into_iter()
        .filter_map(|module| {
            let mut place = MODULEINFO::default();
            // SAFETY: it writes one `MODULEINFO`, and fails for a module that
            // is gone.
            let found = unsafe {
                K32GetModuleInformation(process, module, &mut place, size_of::<MODULEINFO>() as u32)
            };
            let start = place.lpBaseOfDll as usize;
            let end = start + place.SizeOfImage as usize;
            if found == 0 || known.contains(&(start, end)) {
                return None;
            }
            let mut path = [0; 1024];
            // SAFETY: it writes at most as many characters as there is room
            // for, and fails for a module that is gone.
            let len = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) };
            let path = String::from_utf16_lossy(&path[..len as usize]);
            let name = Path::new(&path).file_name()?;
            Some(Image {
                start,
                end,
                name: name.to_string_lossy().into_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
pub(super) mod testing {
    use windows_sys::Win32::System::Threading::TerminateProcess;

    use super::*;

    /// How the crashing process ends, which no test does by itself.
    pub const ENDED: i32 = 86;

    /// What the system calls a write to memory that is not there.
    pub const MEMORY: [&str; 1] = ["EXCEPTION_ACCESS_VIOLATION (0xC0000005)"];

    pub fn end_quietly() {
        unsafe extern "system" fn end(_: *const EXCEPTION_POINTERS) -> i32 {
            // At once, since running out of stack leaves too little to clean up.
            // SAFETY: the handle is this process's own.
            unsafe { TerminateProcess(GetCurrentProcess(), ENDED as u32) };
            EXCEPTION_CONTINUE_SEARCH
        }
        // SAFETY: `end` lives as long as the process.
        unsafe { SetUnhandledExceptionFilter(Some(end)) };
    }

    pub fn crash(by: &str) {
        match by {
            // SAFETY: none. It is what crashes.
            "memory" => unsafe { (16 as *mut u8).write_volatile(1) },
            _ => {
                recurse(&mut [0; 512]);
            }
        }
    }

    /// Never ends, and keeps each call's memory in use so it is not left out.
    #[expect(
        unconditional_recursion,
        reason = "it is there to run out of stack in a process of its own"
    )]
    fn recurse(before: &mut [u8; 512]) -> u8 {
        let mut here = [before[0].wrapping_add(1); 512];
        recurse(std::hint::black_box(&mut here)).wrapping_add(here[1])
    }
}
