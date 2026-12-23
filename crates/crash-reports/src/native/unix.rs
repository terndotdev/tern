//! Hears the signals macOS and Linux end a crashed process with.
// Hearing a crash, reading the registers and the stack it left, and passing it
// on go through the system's own calls. A handler may call only what POSIX
// lists as safe there, or what takes no lock and allocates nothing. Each block
// below says what keeps it sound.
#![allow(unsafe_code)]

use std::collections::HashSet;
use std::io;
use std::sync::OnceLock;

use nix::libc::{self, c_int, c_void};
use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};

use super::{FRAMES, Fault, Image};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;

/// SIGTRAP is how the system's frameworks on Apple silicon end a program whose
/// state they find broken.
const CRASHES: [Signal; 6] = [
    Signal::SIGSEGV,
    Signal::SIGBUS,
    Signal::SIGABRT,
    Signal::SIGILL,
    Signal::SIGFPE,
    Signal::SIGTRAP,
];

/// What each signal did before, such as Rust's own message that a stack
/// overflowed.
static BEFORE: [OnceLock<SigAction>; CRASHES.len()] = [const { OnceLock::new() }; CRASHES.len()];

/// How long writing a crash down can take, in seconds.
const ENDS_WITHIN: libc::c_uint = 5;

/// How far from the stack's end a thread that ran out of it can reach.
const STACK_REACH: usize = 64 * 1024;

/// The registers that say where a thread is. Zero where they are not known.
#[derive(Debug, Clone, Copy, Default)]
struct Registers {
    pc: usize,
    stack: usize,
    #[cfg(target_os = "macos")]
    frame: usize,
    #[cfg(target_os = "macos")]
    link: usize,
}

pub(super) fn new_images(known: &HashSet<(usize, usize)>) -> Vec<Image> {
    platform::new_images(known)
}

pub(super) fn hear() -> io::Result<()> {
    platform::prepare();
    // One crash at a time on a thread: the handler is not interrupted by a
    // crash of its own.
    let mut crashes = SigSet::empty();
    for signal in CRASHES {
        crashes.add(signal);
    }
    let hear = SigAction::new(
        SigHandler::SigAction(crashed),
        // A thread that ran out of stack has none for the handler, and Rust
        // gives its threads one for that.
        SaFlags::SA_ONSTACK | SaFlags::SA_SIGINFO,
        crashes,
    );
    for (signal, before) in CRASHES.into_iter().zip(&BEFORE) {
        // SAFETY: `crashed` does only what a handler may.
        let _ = before.set(unsafe { sigaction(signal, &hear) }?);
    }
    Ok(())
}

extern "C" fn crashed(number: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    if !super::is_first() {
        // The first crash ends the process.
        loop {
            // SAFETY: `pause` is async-signal-safe.
            unsafe { libc::pause() };
        }
    }
    // Whatever goes wrong as it is written down, such as waiting for a lock that
    // the crash left taken, tern still ends.
    // SAFETY: `alarm` is async-signal-safe.
    unsafe { libc::alarm(ENDS_WITHIN) };

    // SAFETY: the system passes a handler with `SA_SIGINFO` a valid pointer.
    let info = unsafe { info.as_ref() };
    // Set by the processor. Others come from a call, as `abort` makes.
    let faulted = info.is_some_and(|info| (1..0x1_0000).contains(&info.si_code));
    let address = info
        .filter(|_| faulted && [libc::SIGSEGV, libc::SIGBUS].contains(&number))
        // SAFETY: the system sets the address for these two signals.
        .map(|info| unsafe { info.si_addr() } as usize);
    // SAFETY: the system passes the thread's context.
    let registers = unsafe { platform::registers(context) };
    let mut name = [0; 64];
    let fault = Fault {
        name: format_args!(
            "{}",
            Signal::try_from(number).map_or("a signal", Signal::as_str)
        ),
        address,
        stack_overflow: address
            .is_some_and(|address| address.abs_diff(registers.stack) < STACK_REACH),
        thread: platform::thread_name(&mut name),
        pc: registers.pc,
    };
    super::record(&fault, |frames| platform::trace(&registers, frames));
    // What is left takes no lock, and what was there before takes its time.
    // SAFETY: as above.
    unsafe { libc::alarm(0) };

    let default = SigAction::new(SigHandler::SigDfl, SaFlags::empty(), SigSet::empty());
    // All of them, since what comes next can end tern with another one.
    for (signal, before) in CRASHES.into_iter().zip(&BEFORE) {
        // SAFETY: this puts back what the process had, and `sigaction` is
        // async-signal-safe.
        let _ = unsafe { sigaction(signal, before.get().unwrap_or(&default)) };
    }
    // Going back runs the instruction that crashed once more, so what was
    // there before hears the crash itself. A trap can be past its instruction,
    // and a call returns.
    if !faulted || number == libc::SIGTRAP {
        // SAFETY: `raise` is async-signal-safe. The signal waits until this
        // returns.
        unsafe { libc::raise(number) };
    }
}

/// The text the system put in `name`, up to its zero.
fn text(name: &[u8]) -> &str {
    let end = name.iter().position(|&byte| byte == 0);
    std::str::from_utf8(&name[..end.unwrap_or(name.len())]).unwrap_or_default()
}

#[cfg(test)]
pub(super) mod testing {
    use super::*;

    /// How the crashing process ends, which no test does by itself.
    pub const ENDED: i32 = 86;

    /// What the system calls a write to memory that is not there.
    pub const MEMORY: [&str; 2] = ["SIGSEGV", "SIGBUS"];

    pub fn end_quietly() {
        extern "C" fn end(_: c_int) {
            // SAFETY: `_exit` is async-signal-safe.
            unsafe { libc::_exit(ENDED) };
        }
        let end = SigAction::new(
            SigHandler::Handler(end),
            SaFlags::SA_ONSTACK,
            SigSet::empty(),
        );
        for signal in CRASHES {
            // SAFETY: `end` calls only `_exit`.
            unsafe { sigaction(signal, &end) }.unwrap();
        }
    }

    pub fn crash(by: &str) {
        match by {
            "abort" => std::process::abort(),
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
