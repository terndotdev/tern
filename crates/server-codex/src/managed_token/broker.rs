//! The listener that hands Codex's token helper its token, and the helper's side of it.

use std::future::Future;
use std::path::{Path, PathBuf};

use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};

use super::platform::{self, Listener};
use super::{COMMAND_TIMEOUT, Error, Request, Token};

const MAX_CONNECTIONS: usize = 32;

/// A private endpoint for one environment. The source checks that the requested
/// instance still owns the selected profile before it supplies an access token.
pub struct Broker {
    endpoint: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl Broker {
    /// Listens in the folder `parent`, or on Windows, where a pipe is in none, under a name of its
    /// own.
    pub async fn start<Source, Access>(
        parent: &Path,
        environment: String,
        source: Source,
    ) -> Result<Self, Error>
    where
        Source: Fn(Request) -> Access + Send + Sync + 'static,
        Access: Future<Output = Result<Token, Error>> + Send + 'static,
    {
        let listener = Listener::bind(parent).await?;
        let endpoint = listener.endpoint().to_owned();
        let (stop, shutdown) = oneshot::channel();
        let task = tokio::spawn(run(listener, environment, source, shutdown));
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
    mut listener: Listener,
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
                let Ok(stream) = connection else { break };
                if jobs.len() >= MAX_CONNECTIONS || !platform::is_users(&stream) {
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
}

async fn answer<Access>(
    mut stream: platform::Accepted,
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
    token.write(&mut stream).await?;
    platform::finish(stream).await;
    Ok(())
}

/// Exchange a selector and token with the [`Broker`] at `endpoint`, once it is sure to be one the
/// same user made.
pub async fn exchange(endpoint: &Path, request: &Request) -> Result<Token, Error> {
    platform::check_endpoint(endpoint).await?;
    tokio::time::timeout(COMMAND_TIMEOUT, async {
        let mut stream = platform::connect(endpoint).await?;
        if !platform::is_users(&stream) {
            return Err(Error);
        }
        request.write(&mut stream).await?;
        Token::read(&mut stream).await
    })
    .await
    .map_err(|_| Error)?
}

#[cfg(test)]
pub(super) mod tests;
