//! Private Unix transport for the managed Codex token helper.

use std::fs::{self, Metadata, Permissions};
use std::future::Future;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener as StdListener;
use std::path::{Path, PathBuf};

use rustix::process::geteuid;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};

use super::{COMMAND_TIMEOUT, Error, Request, Token};

const MAX_CONNECTIONS: usize = 32;
const SOCKET_PATH_BYTES: usize = 103;
const SOCKET_NAME: &str = "s";

/// A private endpoint for one environment. The source checks that the requested
/// instance still owns the selected profile before it supplies an access token.
pub struct Broker {
    endpoint: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl Broker {
    pub async fn start<Source, Access>(
        parent: &Path,
        environment: String,
        source: Source,
    ) -> Result<Self, Error>
    where
        Source: Fn(Request) -> Access + Send + Sync + 'static,
        Access: Future<Output = Result<Token, Error>> + Send + 'static,
    {
        let parent = parent.to_owned();
        let (listener, socket) = tokio::task::spawn_blocking(move || bind(&parent))
            .await
            .map_err(|_| Error)??;
        let endpoint = socket.endpoint.clone();
        let listener = UnixListener::from_std(listener).map_err(|_| Error)?;
        let (stop, shutdown) = oneshot::channel();
        let task = tokio::spawn(run(listener, socket, environment, source, shutdown));
        Ok(Self {
            endpoint,
            stop: Some(stop),
            task: Some(task),
        })
    }

    pub fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    pub async fn close(mut self) {
        self.stop();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }

    fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn run<Source, Access>(
    listener: UnixListener,
    socket: Socket,
    environment: String,
    source: Source,
    mut shutdown: oneshot::Receiver<()>,
) where
    Source: Fn(Request) -> Access + Send + Sync + 'static,
    Access: Future<Output = Result<Token, Error>> + Send + 'static,
{
    let source = std::sync::Arc::new(source);
    let mut jobs = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => break,
            _ = jobs.join_next(), if !jobs.is_empty() => {}
            connection = listener.accept() => {
                let Ok((stream, _)) = connection else { break };
                if jobs.len() >= MAX_CONNECTIONS || !same_user(&stream) {
                    continue;
                }
                let source = source.clone();
                let environment = environment.clone();
                jobs.spawn(async move {
                    let _ = answer(stream, &environment, &*source).await;
                });
            }
        }
    }
    drop(listener);
    while jobs.join_next().await.is_some() {}
    drop(socket);
}

async fn answer<Access>(
    mut stream: UnixStream,
    environment: &str,
    source: &impl Fn(Request) -> Access,
) -> Result<(), Error>
where
    Access: Future<Output = Result<Token, Error>>,
{
    let request = Request::read(&mut stream).await?;
    if request.environment_id() != environment {
        return Err(Error);
    }
    let token = tokio::time::timeout(COMMAND_TIMEOUT, source(request))
        .await
        .map_err(|_| Error)??;
    token.write(&mut stream).await
}

/// Exchange a selector and token over a socket protected by its private directory.
pub async fn exchange(endpoint: &Path, request: &Request) -> Result<Token, Error> {
    let path = endpoint.to_owned();
    tokio::task::spawn_blocking(move || check_endpoint(&path))
        .await
        .map_err(|_| Error)??;
    tokio::time::timeout(COMMAND_TIMEOUT, async {
        let mut stream = UnixStream::connect(endpoint).await.map_err(|_| Error)?;
        if !same_user(&stream) {
            return Err(Error);
        }
        request.write(&mut stream).await?;
        Token::read(&mut stream).await
    })
    .await
    .map_err(|_| Error)?
}

fn same_user(stream: &UnixStream) -> bool {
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

fn check_endpoint(endpoint: &Path) -> Result<(), Error> {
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
