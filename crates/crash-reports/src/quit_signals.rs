//! Takes the marker of the run away when a signal asks tern to end, as when
//! the user logs out of Linux, stops `cargo run` with Ctrl-C or closes its
//! terminal. The process then ends as it would have without this.
// Hearing a signal and a console's events goes through the system's own calls,
// for which there is no safe API that also leaves how the process ends alone.
// Each block below says what keeps it sound.
#![allow(unsafe_code)]

use std::io;
use std::path::Path;

#[cfg(unix)]
pub(crate) fn remove_on_quit(marker: &Path) -> io::Result<()> {
    use std::ffi::{CString, c_int};
    use std::os::unix::ffi::OsStrExt as _;
    use std::sync::OnceLock;

    use nix::libc;
    use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};

    static MARKER: OnceLock<CString> = OnceLock::new();

    /// Runs between any two instructions of the process, so it calls only what
    /// POSIX lists as safe there.
    extern "C" fn end(signal: c_int) {
        if let Some(marker) = MARKER.get() {
            // SAFETY: the path is a C string that is never freed, and `unlink`
            // is async-signal-safe.
            unsafe { libc::unlink(marker.as_ptr()) };
        }
        // SAFETY: `raise` is async-signal-safe. `SA_RESETHAND` put the default
        // action back, so the signal ends the process once this returns.
        unsafe { libc::raise(signal) };
    }

    let marker = CString::new(marker.as_os_str().as_bytes())?;
    if MARKER.set(marker).is_err() {
        return Ok(());
    }
    let hear = SigAction::new(
        SigHandler::Handler(end),
        SaFlags::SA_RESETHAND | SaFlags::SA_RESTART,
        SigSet::empty(),
    );
    for signal in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        // SAFETY: `end` calls only async-signal-safe functions.
        let before = unsafe { sigaction(signal, &hear) }?;
        // Such as SIGHUP under `nohup`, which is not to end tern.
        if matches!(before.handler(), SigHandler::SigIgn) {
            // SAFETY: this puts back the action the process was started with.
            unsafe { sigaction(signal, &before) }?;
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn remove_on_quit(marker: &Path) -> io::Result<()> {
    use std::path::PathBuf;
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::{FALSE, TRUE};
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    use windows_sys::core::BOOL;

    static MARKER: OnceLock<PathBuf> = OnceLock::new();

    /// Windows calls it on a thread of its own.
    unsafe extern "system" fn end(_: u32) -> BOOL {
        if let Some(marker) = MARKER.get() {
            let _ = std::fs::remove_file(marker);
        }
        // Not handled, so the process ends as it would have.
        FALSE
    }

    if MARKER.set(marker.to_owned()).is_err() {
        return Ok(());
    }
    // SAFETY: `end` is a function that lives as long as the process and only
    // reads a value set before this call.
    if unsafe { SetConsoleCtrlHandler(Some(end), TRUE) } == FALSE {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn remove_on_quit(_: &Path) -> io::Result<()> {
    Err(io::Error::other("this system sends tern no signals"))
}
