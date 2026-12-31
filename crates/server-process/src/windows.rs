//! Job Objects, which keep a program and everything it starts together.
//!
//! No program may leave its job. Where a job allows that, Git Bash asks for it for every program
//! it starts, and Claude Code runs its commands in Git Bash, so nothing would stay.

// Only the Job Object, process and thread calls do this, and calling them is unsafe. Each block
// below says what keeps it sound.
#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::Arc;

use tokio::process::{Child, Command};
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_FAILED};
use windows_sys::Win32::System::Diagnostics::Debug::DebugActiveProcessStop;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CREATE_TOOLHELP_SNAPSHOT_FLAGS, CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32,
    Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_BASIC_LIMIT_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, DEBUG_ONLY_THIS_PROCESS, INFINITE, OpenProcess, OpenThread,
    PROCESS_CREATION_FLAGS, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    ResumeThread, THREAD_SUSPEND_RESUME, WaitForSingleObject,
};

/// A program and everything it started, which all ends once every clone of this is dropped or the
/// server ends, unless it is [released](Tree::release).
#[derive(Debug, Clone)]
pub struct Tree(Arc<OwnedHandle>);

impl Tree {
    /// Puts a process, and what it starts from now on, in a tree of its own.
    fn of(process: BorrowedHandle<'_>) -> io::Result<Self> {
        // SAFETY: without attributes the handle is not inherited, so no program the server starts
        // keeps the job open, and `owned` checks it.
        let job = unsafe { owned(CreateJobObjectW(ptr::null(), ptr::null())) }?;
        let tree = Self(Arc::new(job));
        tree.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        // SAFETY: both handles are open for the call.
        succeeded(unsafe {
            AssignProcessToJobObject(tree.0.as_raw_handle(), process.as_raw_handle())
        })?;
        Ok(tree)
    }

    fn limit(&self, flags: JOB_OBJECT_LIMIT) -> io::Result<()> {
        let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                LimitFlags: flags,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: the job is open, and `limits` is of the type and size the class takes.
        succeeded(unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        })
    }

    /// Ends everything in the tree.
    pub fn end(&self) -> io::Result<()> {
        // SAFETY: the job is open. 1 is the exit code `std` ends a process with.
        succeeded(unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) })
    }

    /// Lets what runs in the tree go on after it and after the server. [`Tree::end`] still ends it.
    pub fn release(&self) -> io::Result<()> {
        self.limit(0)
    }

    /// How many programs run in the tree.
    pub fn running(&self) -> io::Result<u32> {
        let mut counts = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the job is open, and Windows writes at most the size of `counts` into it, which
        // is of the type the class takes.
        succeeded(unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut counts).cast(),
                size_of_val(&counts) as u32,
                ptr::null_mut(),
            )
        })?;
        Ok(counts.ActiveProcesses)
    }
}

/// Starts `command` in a tree of its own. It runs nothing until it is in there, so it starts
/// nothing outside.
///
/// A server killed between the two leaves the program behind, suspended for good and holding the
/// pipes it got. [`spawn_check`] has no such moment.
pub(crate) fn spawn(command: &mut Command) -> io::Result<(Child, Tree)> {
    let child = command.creation_flags(CREATE_SUSPENDED).spawn()?;
    start(child, Tie::None)
}

/// As [`spawn`], for a program that ends with the server from the moment Windows makes it (#1830).
pub(crate) fn spawn_check(command: &mut Command) -> io::Result<(Child, Tree)> {
    let (child, tie) = create_tied(|flags| command.creation_flags(flags).spawn())?;
    start(child, tie)
}

/// What ends a program with the server until it is in a tree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Tie {
    None,
    /// The server is its debugger, which Windows ends a program with. It is one for the thread that
    /// started the program alone, so that thread has to [untie](untie) it.
    Debugger,
}

/// Has `create` start a program suspended and tied, with the creation flags it is given. The
/// standard library cannot start one in a job yet (`windows_process_extensions_raw_attribute`).
///
/// Security software may refuse a program a debugger. The check matters more than the moment
/// without a tie, so it is started without one then.
pub(crate) fn create_tied<T>(
    mut create: impl FnMut(PROCESS_CREATION_FLAGS) -> io::Result<T>,
) -> io::Result<(T, Tie)> {
    match create(CREATE_SUSPENDED | DEBUG_ONLY_THIS_PROCESS) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            Ok((create(CREATE_SUSPENDED)?, Tie::None))
        }
        created => Ok((created?, Tie::Debugger)),
    }
}

/// Lets go of a program before it has run anything, so it never sees a debugger.
fn untie(pid: u32) -> io::Result<()> {
    // SAFETY: it takes no pointer.
    succeeded(unsafe { DebugActiveProcessStop(pid) })
}

/// Whether this program has a debugger.
#[cfg(test)]
pub(crate) fn debugged() -> bool {
    // SAFETY: it takes nothing.
    unsafe { windows_sys::Win32::System::Diagnostics::Debug::IsDebuggerPresent() != 0 }
}

/// Puts a suspended program in a tree of its own and lets it run, or ends it.
fn start(mut child: Child, tie: Tie) -> io::Result<(Child, Tree)> {
    match start_in_tree(&child, tie) {
        Ok(tree) => Ok((child, tree)),
        Err(error) => {
            let _ = child.start_kill();
            Err(io::Error::new(
                error.kind(),
                format!("Windows did not let tern keep the program's processes together: {error}"),
            ))
        }
    }
}

fn start_in_tree(child: &Child, tie: Tie) -> io::Result<Tree> {
    let (Some(process), Some(pid)) = (child.raw_handle(), child.id()) else {
        return Err(io::Error::other("the program has no process"));
    };
    // SAFETY: `child` keeps its handle open, and outlives this.
    let tree = Tree::of(unsafe { BorrowedHandle::borrow_raw(process) });
    // Without a tree as well: a program that is ended waits for its debugger first.
    if tie == Tie::Debugger {
        untie(pid)?;
    }
    let tree = tree?;
    resume(pid)?;
    Ok(tree)
}

/// Lets a process that was started suspended run. `std` closes the handle of its first thread, so
/// the thread is looked up; the process has no other yet.
fn resume(pid: u32) -> io::Result<()> {
    let threads = snapshot(TH32CS_SNAPTHREAD)?;
    let mut thread = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    // SAFETY: the snapshot is open, and `thread` says its size.
    let mut found = unsafe { Thread32First(threads.as_raw_handle(), &raw mut thread) };
    while found != 0 {
        if thread.th32OwnerProcessID == pid {
            // SAFETY: it takes no pointer, and `owned` checks what it returns.
            let thread =
                unsafe { owned(OpenThread(THREAD_SUSPEND_RESUME, 0, thread.th32ThreadID)) }?;
            // SAFETY: the thread is open.
            if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            return Ok(());
        }
        // SAFETY: as for the first.
        found = unsafe { Thread32Next(threads.as_raw_handle(), &raw mut thread) };
    }
    Err(io::Error::other("the program has no thread to start"))
}

/// Ends what program `pid`, which something else started for the server, leaves running once it
/// has exited, and all of it when the server ends. What it started before this stays outside.
pub fn follow(pid: u32) -> io::Result<()> {
    let access = PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
    // SAFETY: it takes no pointer, and `owned` checks what it returns.
    let process = unsafe { owned(OpenProcess(access, 0, pid)) }?;
    let tree = Tree::of(process.as_handle())?;
    std::thread::Builder::new()
        .name("tern-process-tree".to_owned())
        .spawn(move || {
            // One that may still run is let go of, not ended.
            if exited(process.as_handle()).is_err() {
                let _ = tree.release();
            }
        })?;
    Ok(())
}

/// Blocks until `process`, opened to be waited for, has exited.
pub(crate) fn exited(process: BorrowedHandle<'_>) -> io::Result<()> {
    // SAFETY: the process is open.
    if unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) } == WAIT_FAILED {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The processes or threads that run now.
pub(crate) fn snapshot(what: CREATE_TOOLHELP_SNAPSHOT_FLAGS) -> io::Result<OwnedHandle> {
    // SAFETY: it takes no pointer, and `owned` checks what it returns.
    unsafe { owned(CreateToolhelp32Snapshot(what, 0)) }
}

/// The handle a call returned, or the error it left.
///
/// # Safety
///
/// `handle` is what the last Windows call returned: a new handle nothing else closes, or null or
/// `INVALID_HANDLE_VALUE` when it failed.
pub(crate) unsafe fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the caller promises it.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// What a call that returned `result` came to.
pub(crate) fn succeeded(result: windows_sys::core::BOOL) -> io::Result<()> {
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
