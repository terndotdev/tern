//! A named pipe that lets in only the user.

// Only making the pipe with an access list is unsafe. The block below says what keeps it sound.
#![allow(unsafe_code)]

use std::os::windows::io::AsHandle;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tern_server_paths::access::{self, PipeAccess};
use tokio::io::AsyncReadExt;
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::Foundation::{ERROR_NO_DATA, ERROR_PIPE_BUSY};

use super::{Error, SOCKET_TIMEOUT};

/// Every pipe of this computer is in one place, so the name is one nobody can guess.
const PREFIX: &str = r"\\.\pipe\tern-token-";

/// How long until a helper asks again for a pipe that others are just being let in at.
const BUSY_POLL: Duration = Duration::from_millis(20);

pub(super) type Accepted = NamedPipeServer;

pub(super) struct Listener {
    endpoint: PathBuf,
    access: PipeAccess,
    /// The end the next helper gets.
    waiting: NamedPipeServer,
}

impl Listener {
    pub(super) async fn bind(_parent: &Path) -> Result<Self, Error> {
        let name = tern_server_store::secrets::random(16).map_err(|_| Error)?;
        let name = tern_server_wire::encoding::sha256_hex(&name);
        let endpoint = PathBuf::from(format!("{PREFIX}{name}"));
        let mut access = PipeAccess::new().map_err(|_| Error)?;
        let waiting = end(&endpoint, &mut access, true)?;
        Ok(Self {
            endpoint,
            access,
            waiting,
        })
    }

    pub(super) fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    pub(super) async fn accept(&mut self) -> Result<NamedPipeServer, Error> {
        loop {
            let connected = self.waiting.connect().await;
            let next = end(&self.endpoint, &mut self.access, false)?;
            let accepted = std::mem::replace(&mut self.waiting, next);
            match connected {
                Ok(()) => return Ok(accepted),
                // A helper that ended before it was let in is no reason to stop.
                Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA.cast_signed()) => {}
                Err(_) => return Err(Error),
            }
        }
    }
}

/// One end of the pipe. The `first` finds no other program's pipe under the name, or fails.
fn end(endpoint: &Path, access: &mut PipeAccess, first: bool) -> Result<NamedPipeServer, Error> {
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true);
    // SAFETY: the pointer is to `SECURITY_ATTRIBUTES` that `access` keeps for the whole call.
    unsafe { options.create_with_security_attributes_raw(endpoint, access.as_ptr()) }
        .map_err(|_| Error)
}

/// Refuses a name that is not a pipe of this kind, such as one on another computer.
pub(super) async fn check_endpoint(endpoint: &Path) -> Result<(), Error> {
    endpoint
        .to_str()
        .and_then(|name| name.strip_prefix(PREFIX))
        .filter(|name| name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .map(drop)
        .ok_or(Error)
}

pub(super) async fn connect(endpoint: &Path) -> Result<NamedPipeClient, Error> {
    loop {
        match ClientOptions::new().open(endpoint) {
            Ok(pipe) => return Ok(pipe),
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY.cast_signed()) => {
                tokio::time::sleep(BUSY_POLL).await;
            }
            Err(_) => return Err(Error),
        }
    }
}

/// Whether the user made the pipe, which lets no one else in at either end.
pub(super) fn is_users(pipe: &impl AsHandle) -> bool {
    access::is_users_pipe(pipe).unwrap_or(false)
}

/// Waits until the helper has read its token, since closing this end first could take it away.
pub(super) async fn finish(mut stream: NamedPipeServer) {
    let _ = tokio::time::timeout(SOCKET_TIMEOUT, stream.read(&mut [0])).await;
}

#[cfg(test)]
mod tests;
