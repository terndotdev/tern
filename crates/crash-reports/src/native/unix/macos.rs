//! What macOS says of a crashed thread, and of what the process has loaded.

use std::collections::HashSet;
#[cfg(target_arch = "aarch64")]
use std::ffi::c_int;
use std::ffi::{CStr, c_char, c_ulong, c_void};

use nix::libc;

use super::{FRAMES, Image, Registers, text};

/// `ucontext_t` as far as it is read here (`sys/_types/_ucontext.h`), which
/// the `libc` crate leaves out.
#[cfg(target_arch = "aarch64")]
#[repr(C)]
struct Context {
    on_stack: c_int,
    mask: libc::sigset_t,
    stack: libc::stack_t,
    link: *mut Context,
    size: usize,
    machine: *const Machine,
}

/// `mcontext_t` as far as it is read here: what the exception was, then the
/// registers `x0` to `x28`, `fp`, `lr`, `sp` and `pc` (`mach/arm/_structs.h`).
#[cfg(target_arch = "aarch64")]
#[repr(C)]
struct Machine {
    exception: [u64; 2],
    registers: [u64; 33],
}

/// The bits of an address. The others can hold its signature.
const ADDRESS: usize = (1 << 47) - 1;

unsafe extern "C" {
    // `mach-o/dyld.h` and `mach-o/getsect.h`, part of the system's library.
    fn _dyld_image_count() -> u32;
    fn _dyld_get_image_header(index: u32) -> *const c_void;
    fn _dyld_get_image_name(index: u32) -> *const c_char;
    fn getsegmentdata(header: *const c_void, name: *const c_char, size: *mut c_ulong) -> *const u8;
}

/// Rust gives a handler 128 KB here, which is enough.
pub(super) fn prepare() {}

/// # Safety
///
/// `context` is what the system passed to a handler with `SA_SIGINFO`.
#[cfg(target_arch = "aarch64")]
pub(super) unsafe fn registers(context: *mut c_void) -> Registers {
    // SAFETY: as the caller says, and the machine's part lives as long.
    let machine = unsafe {
        context
            .cast::<Context>()
            .as_ref()
            .and_then(|context| context.machine.as_ref())
    };
    let Some(machine) = machine else {
        return Registers::default();
    };
    let [frame, link, stack, pc] = [29, 30, 31, 32].map(|at| machine.registers[at] as usize);
    Registers {
        pc,
        stack,
        frame,
        link: link & ADDRESS,
    }
}

/// tern ships for Apple silicon. Elsewhere the crash is written down without
/// its frames, which macOS's own report has.
#[cfg(not(target_arch = "aarch64"))]
pub(super) unsafe fn registers(_: *mut c_void) -> Registers {
    Registers::default()
}

pub(super) fn thread_name(name: &mut [u8; 64]) -> &str {
    // SAFETY: it only returns a number.
    if unsafe { libc::pthread_main_np() } != 0 {
        return "main";
    }
    // SAFETY: it copies the name from the thread's own memory, as much of it
    // as there is room for.
    unsafe { libc::pthread_getname_np(libc::pthread_self(), name.as_mut_ptr().cast(), name.len()) };
    text(name)
}

/// The frames that called the one that crashed. Code on macOS keeps a chain of
/// them on the stack: each is the address of the next, then the way back.
pub(super) fn trace(registers: &Registers, frames: &mut [usize; FRAMES]) -> usize {
    // SAFETY: both only read the thread's own memory.
    let (top, size) = unsafe {
        let thread = libc::pthread_self();
        (
            libc::pthread_get_stackaddr_np(thread) as usize,
            libc::pthread_get_stacksize_np(thread),
        )
    };
    // The stack in use, all of which can be read.
    let bottom = registers.stack.max(top.saturating_sub(size));
    let in_use = bottom..top.saturating_sub(size_of::<[usize; 2]>());
    let mut count = 0;
    // A function that calls no other leaves the way back in the register only.
    // Another one's is on the stack too.
    let mut link = Some(registers.link).filter(|&link| link != 0);
    let mut frame = registers.frame;
    while count < FRAMES && in_use.contains(&frame) && frame.is_multiple_of(align_of::<usize>()) {
        // SAFETY: the two words are on the part of this thread's stack that is
        // in use, and aligned.
        let [next, back] = unsafe { *(frame as *const [usize; 2]) };
        let back = back & ADDRESS;
        if back == 0 {
            break;
        }
        if let Some(link) = link.take()
            && link != back
        {
            frames[count] = link;
            count += 1;
        }
        if let Some(free) = frames.get_mut(count) {
            *free = back;
            count += 1;
        }
        // Callers are further up, so a broken chain cannot go in circles.
        if next <= frame {
            break;
        }
        frame = next;
    }
    if let Some(link) = link {
        frames[0] = link;
        count = 1;
    }
    count
}

/// What is loaded that is not `known`.
pub(super) fn new_images(known: &HashSet<(usize, usize)>) -> Vec<Image> {
    // SAFETY: it only returns a number.
    let count = unsafe { _dyld_image_count() };
    (0..count)
        .filter_map(|index| {
            // SAFETY: both return null for an image that is gone. The system
            // unloads none of its own, and tern unloads none.
            let (header, path) =
                unsafe { (_dyld_get_image_header(index), _dyld_get_image_name(index)) };
            if header.is_null() || path.is_null() {
                return None;
            }
            let mut size = 0;
            // SAFETY: the header is a loaded image's.
            let code = unsafe { getsegmentdata(header, c"__TEXT".as_ptr(), &mut size) };
            let start = header as usize;
            let end = start + usize::try_from(size).ok()?;
            if code.is_null() || known.contains(&(start, end)) {
                return None;
            }
            // SAFETY: a C string that lives as long as the image.
            let path = unsafe { CStr::from_ptr(path) }.to_string_lossy();
            Some(Image {
                start,
                end,
                name: path.rsplit('/').next().unwrap_or_default().to_owned(),
            })
        })
        .collect()
}
