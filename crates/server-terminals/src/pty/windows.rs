//! Starting and ending what runs in a terminal on Windows.

// Only the loader's own call says where a library may come from, and calling it is unsafe. The
// block below says what keeps it sound.
#![allow(unsafe_code)]

use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use portable_pty::{Child, ChildKiller};
use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, SetDefaultDllDirectories,
};

use super::{Master, PtyHandle};
use crate::util::LockExt;

/// How long the reader may still take for the output left when the shell has
/// ended. ConPTY hands it over as it closes.
pub(super) const DRAIN: Duration = Duration::from_secs(1);

/// How long the shell may take to end once its console closes. Windows gives
/// a program five seconds to, then ends it.
const CLOSE_GRACE: Duration = Duration::from_secs(6);

/// Readies the server for its first terminal. portable-pty looks for a `conpty.dll` newer than the
/// one in Windows by its bare name, which Windows would also take from the folder the server
/// started in, or from another terminal's on `PATH`. From here on such a name is only looked up
/// beside tern-server and in Windows itself.
pub(super) fn prepare() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: it takes no pointer, and only narrows where later libraries are looked for.
        if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) } == 0 {
            let error = std::io::Error::last_os_error();
            tracing::warn!(%error, "could not limit where the terminal's library loads from");
        }
    });
}

/// Ends the shell where closing its console did not.
#[derive(Clone)]
pub(super) struct Killer(Arc<Mutex<Box<dyn ChildKiller + Send + Sync>>>);

impl Killer {
    pub(super) fn of(child: &(dyn Child + Send + Sync)) -> Self {
        Self(Arc::new(Mutex::new(child.clone_killer())))
    }
}

/// Closes the console, as closing its window does: Windows tells every program
/// on it to end. One that left the console, such as an editor opened from the
/// shell, stays, as it does when a terminal hangs up on Unix.
///
/// Older versions of Windows wait here for those programs, so this has a
/// thread of its own. The reader takes what they still print meanwhile.
pub(super) fn close(master: &Master) {
    let console = master.lock_unpoisoned().take();
    // Where no thread starts, the console closes with the closure right here.
    let _ = std::thread::Builder::new()
        .name("pty-close".to_owned())
        .spawn(move || drop(console));
}

/// How long after its start a shell may still be starting, and what it starts with it.
///
/// Windows tells a program that is just starting nothing of a console that closes, and it goes on
/// without one for good. So does what a shell starts then: Git's `bash.exe` starts the real one.
/// A terminal this young has no work in it to lose, so all of it ends before its console closes.
/// In an older one, an editor opened from the shell must stay.
///
/// Shells missed the close up to a tenth of a second after their start, and none at three tenths,
/// when this was measured on Windows 11 with many starting at once. Two seconds leaves room for a
/// slower computer, and is less than a person takes to open an editor from a new terminal. Where a
/// shell takes even longer to start, one closed meanwhile may still be left running.
const STARTING: Duration = Duration::from_secs(2);

impl PtyHandle {
    /// Closes the console and waits for the shell to end, then makes it.
    pub fn end(
        &self,
        thread_id: &str,
        terminal_id: &str,
    ) -> impl Future<Output = ()> + Send + use<> {
        let (pid, mut exited) = (self.pid, self.exited_receiver());
        let (master, killer) = (self.master.clone(), self.killer.clone());
        let is_starting = self.started.elapsed() < STARTING;
        let (thread_id, terminal_id) = (thread_id.to_owned(), terminal_id.to_owned());
        async move {
            if is_starting {
                // The shell may have ended already. `killer` holds it open until the end of this,
                // so no other program has its ID, and what it started is told by when it did.
                let ended =
                    tokio::task::spawn_blocking(move || tern_server_process::end_running(pid));
                if let Err(error) = ended.await.map_err(std::io::Error::other).flatten() {
                    tracing::warn!(thread_id, terminal_id, pid, %error, "could not end a shell as it started");
                }
            }
            close(&master);
            // An error means the thread that waits for the shell is gone.
            let ended = tokio::time::timeout(CLOSE_GRACE, exited.wait_for(|exited| *exited));
            if ended.await.is_err() {
                tracing::warn!(
                    thread_id,
                    terminal_id,
                    pid,
                    "the shell outlived its console"
                );
                // It reports an error where it ended the shell, and none where
                // it could not (portable-pty 0.9).
                let _ = killer.0.lock_unpoisoned().kill();
            }
        }
    }
}
