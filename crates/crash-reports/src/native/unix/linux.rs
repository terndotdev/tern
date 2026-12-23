//! What Linux says of a crashed thread, and of what the process has loaded.

use std::collections::HashSet;
use std::ffi::{CStr, c_int, c_void};
use std::{ptr, slice};

use nix::libc;

use super::{FRAMES, Image, Registers, text};

/// Reading the stack takes more room than the 8 KB Rust gives a handler, which
/// the processor's own state can fill half of.
const HANDLER_STACK: usize = 64 * 1024;

/// Makes room for the handler on the main thread, where the window is drawn,
/// and loads what reads the stack.
pub(super) fn prepare() {
    let stack: &'static mut [u8] = Vec::leak(vec![0; HANDLER_STACK]);
    let stack = libc::stack_t {
        ss_sp: stack.as_mut_ptr().cast(),
        ss_flags: 0,
        ss_size: stack.len(),
    };
    // SAFETY: the memory is never freed and nothing else uses it. When this
    // fails, the thread keeps the stack Rust gave it.
    unsafe { libc::sigaltstack(&stack, ptr::null_mut()) };
    let mut frame = [ptr::null_mut()];
    // The first call can allocate, so it is made here and not in the handler.
    // SAFETY: it writes at most the one frame there is room for.
    unsafe { libc::backtrace(frame.as_mut_ptr(), 1) };
}

/// # Safety
///
/// `context` is what the system passed to a handler with `SA_SIGINFO`.
pub(super) unsafe fn registers(context: *mut c_void) -> Registers {
    // SAFETY: as the caller says.
    let Some(context) = (unsafe { context.cast::<libc::ucontext_t>().as_ref() }) else {
        return Registers::default();
    };
    let machine = &context.uc_mcontext;
    #[cfg(target_arch = "x86_64")]
    let (pc, stack) = (
        machine.gregs[libc::REG_RIP as usize],
        machine.gregs[libc::REG_RSP as usize],
    );
    #[cfg(target_arch = "aarch64")]
    let (pc, stack) = (machine.pc, machine.sp);
    Registers {
        pc: pc as usize,
        stack: stack as usize,
    }
}

pub(super) fn thread_name(name: &mut [u8; 64]) -> &str {
    // SAFETY: both only return a number.
    if unsafe { libc::gettid() == libc::getpid() } {
        return "main";
    }
    // SAFETY: the system writes at most 16 bytes, and `prctl` is a call to it
    // alone.
    unsafe { libc::prctl(libc::PR_GET_NAME, name.as_mut_ptr()) };
    text(name)
}

/// The frames from the handler on, through the one that crashed. Most code on
/// Linux keeps no chain of frames, so it takes the C library to follow them.
/// Since glibc 2.35 it does so without a lock.
pub(super) fn trace(_: &Registers, frames: &mut [usize; FRAMES]) -> usize {
    // SAFETY: an address is as large as a pointer, and it writes at most as
    // many as there is room for.
    let count = unsafe { libc::backtrace(frames.as_mut_ptr().cast(), FRAMES as c_int) };
    usize::try_from(count).unwrap_or(0)
}

/// What is loaded that is not `known`.
pub(super) fn new_images(known: &HashSet<(usize, usize)>) -> Vec<Image> {
    struct Found<'a> {
        known: &'a HashSet<(usize, usize)>,
        new: Vec<Image>,
    }

    unsafe extern "C" fn add(
        info: *mut libc::dl_phdr_info,
        _: libc::size_t,
        found: *mut c_void,
    ) -> c_int {
        // SAFETY: the C library passes valid information, and `found` as it was
        // given below, where nothing else uses it meanwhile.
        let (info, found) = unsafe { (&*info, &mut *found.cast::<Found>()) };
        if info.dlpi_phdr.is_null() {
            return 0;
        }
        // SAFETY: the library holds this many headers there while it is loaded,
        // and it cannot be unloaded during this call.
        let headers = unsafe { slice::from_raw_parts(info.dlpi_phdr, info.dlpi_phnum.into()) };
        let start = info.dlpi_addr as usize;
        let size = headers
            .iter()
            .filter(|header| header.p_type == libc::PT_LOAD)
            .map(|header| (header.p_vaddr + header.p_memsz) as usize)
            .max();
        let end = start + size.unwrap_or(0);
        if found.known.contains(&(start, end)) {
            return 0;
        }
        let path = if info.dlpi_name.is_null() {
            c""
        } else {
            // SAFETY: a C string that lives as long as the library.
            unsafe { CStr::from_ptr(info.dlpi_name) }
        };
        let path = path.to_string_lossy();
        let name = path.rsplit('/').next().unwrap_or_default();
        found.new.push(Image {
            start,
            end,
            name: name.to_owned(),
        });
        0
    }

    let mut found = Found {
        known,
        new: Vec::new(),
    };
    // SAFETY: `add` treats the pointer as what it is, and it is not kept.
    unsafe { libc::dl_iterate_phdr(Some(add), (&raw mut found).cast()) };
    // The program itself has no name there.
    for image in found.new.iter_mut().filter(|image| image.name.is_empty()) {
        image.name = std::env::current_exe()
            .ok()
            .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "tern".into());
    }
    found.new
}
