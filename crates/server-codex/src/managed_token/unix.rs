//! A socket in a folder of its own that only the user may enter.

use std::fs::{self, Metadata, Permissions};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener as StdListener;
use std::path::{Path, PathBuf};

use rustix::process::geteuid;
use tokio::net::{UnixListener, UnixStream};

use super::Error;

const SOCKET_PATH_BYTES: usize = 103;
const SOCKET_NAME: &str = "s";

pub(super) type Accepted = UnixStream;

pub(super) struct Listener {
    listener: UnixListener,
    socket: Socket,
}

impl Listener {
    pub(super) async fn bind(parent: &Path) -> Result<Self, Error> {
        let parent = parent.to_owned();
        let (listener, socket) = tokio::task::spawn_blocking(move || bind(&parent))
            .await
            .map_err(|_| Error)??;
        Ok(Self {
            listener: UnixListener::from_std(listener).map_err(|_| Error)?,
            socket,
        })
    }

    pub(super) fn endpoint(&self) -> &Path {
        &self.socket.endpoint
    }

    pub(super) async fn accept(&mut self) -> Result<UnixStream, Error> {
        let (stream, _) = self.listener.accept().await.map_err(|_| Error)?;
        Ok(stream)
    }
}

pub(super) async fn check_endpoint(endpoint: &Path) -> Result<(), Error> {
    let path = endpoint.to_owned();
    tokio::task::spawn_blocking(move || check(&path))
        .await
        .map_err(|_| Error)?
}

pub(super) async fn connect(endpoint: &Path) -> Result<UnixStream, Error> {
    UnixStream::connect(endpoint).await.map_err(|_| Error)
}

/// What was written stays for the other side after this one is closed.
pub(super) async fn finish(_stream: UnixStream) {}

pub(super) fn is_users(stream: &UnixStream) -> bool {
    stream
        .peer_cred()
        .is_ok_and(|peer| peer.uid() == geteuid().as_raw())
}

struct Socket {
    directory: PathBuf,
    endpoint: PathBuf,
    directory_identity: (u64, u64),
    socket_identity: (u64, u64),
}

impl Drop for Socket {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.directory).is_ok_and(|metadata| {
            metadata.is_dir() && identity(&metadata) == self.directory_identity
        }) {
            if fs::symlink_metadata(&self.endpoint).is_ok_and(|metadata| {
                metadata.file_type().is_socket() && identity(&metadata) == self.socket_identity
            }) {
                let _ = fs::remove_file(&self.endpoint);
            }
            let _ = fs::remove_dir(&self.directory);
        }
    }
}

fn bind(parent: &Path) -> Result<(StdListener, Socket), Error> {
    let parent = fs::canonicalize(parent).map_err(|_| Error)?;
    trusted_ancestors(&parent)?;
    let directory = tempfile::Builder::new()
        .prefix("tern-token-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(parent)
        .map_err(|_| Error)?;
    let endpoint = directory.path().join(SOCKET_NAME);
    let directory_identity = identity(&private_directory(directory.path())?);
    if endpoint.as_os_str().as_encoded_bytes().len() > SOCKET_PATH_BYTES {
        return Err(Error);
    }
    let listener = StdListener::bind(&endpoint).map_err(|_| Error)?;
    listener.set_nonblocking(true).map_err(|_| Error)?;
    fs::set_permissions(&endpoint, Permissions::from_mode(0o600)).map_err(|_| Error)?;
    let socket_identity = identity(&owned_socket(&endpoint)?);
    Ok((
        listener,
        Socket {
            directory: directory.keep(),
            endpoint,
            directory_identity,
            socket_identity,
        },
    ))
}

fn check(endpoint: &Path) -> Result<(), Error> {
    let parent = endpoint.parent().ok_or(Error)?;
    if !endpoint.is_absolute() || endpoint.file_name().is_none_or(|name| name != SOCKET_NAME) {
        return Err(Error);
    }
    let canonical = fs::canonicalize(parent).map_err(|_| Error)?;
    if canonical != parent {
        return Err(Error);
    }
    trusted_ancestors(parent)?;
    private_directory(parent)?;
    owned_socket(endpoint)?;
    Ok(())
}

fn trusted_ancestors(path: &Path) -> Result<(), Error> {
    let uid = geteuid().as_raw();
    for ancestor in path.ancestors() {
        let metadata = fs::symlink_metadata(ancestor).map_err(|_| Error)?;
        let mode = metadata.mode();
        let owner = metadata.uid();
        if !metadata.is_dir()
            || (owner != uid && owner != 0)
            || (mode & 0o022 != 0 && mode & 0o1000 == 0)
        {
            return Err(Error);
        }
    }
    Ok(())
}

fn private_directory(path: &Path) -> Result<Metadata, Error> {
    owned(path, |metadata| {
        metadata.is_dir() && metadata.mode() & 0o777 == 0o700
    })
}

fn owned_socket(path: &Path) -> Result<Metadata, Error> {
    owned(path, |metadata| {
        metadata.file_type().is_socket() && metadata.mode() & 0o777 == 0o600
    })
}

fn owned(path: &Path, matches: impl FnOnce(&Metadata) -> bool) -> Result<Metadata, Error> {
    let metadata = fs::symlink_metadata(path).map_err(|_| Error)?;
    if metadata.uid() != geteuid().as_raw() || !matches(&metadata) {
        return Err(Error);
    }
    Ok(metadata)
}

fn identity(metadata: &Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

#[cfg(test)]
mod tests;
