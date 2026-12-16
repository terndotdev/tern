use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Empty;
use hyper::Request;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpListener;
use tokio::process::Child;
use tokio::task::JoinHandle;
use url::Url;

use super::{
    Started,
    command::{Ssh, connect_error},
};
use crate::agent::Endpoint;
use crate::cloud::Http;
use crate::hub::{Discovery, HubEndpoint, HubOperations};
use crate::local::ios::Helpers;

pub(super) struct Forward {
    child: Child,
    stderr: Reader,
    pub endpoint: HubEndpoint,
    pub origin: Url,
    pub operations: Arc<HubOperations>,
    pub node_path: String,
    pub helpers: Helpers,
    pub discovery: Discovery,
}

struct Reader {
    task: JoinHandle<std::io::Result<String>>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) struct Error {
    pub retry: bool,
    pub message: String,
}

impl Forward {
    pub async fn start(ssh: &Arc<Ssh>, started: &Started) -> Result<Self, Error> {
        let port = loopback_port()
            .await
            .map_err(|_| retry("Could not reserve a loopback port for SSH."))?;
        let mut child = ssh
            .forward(port, started.hub_port)
            .map_err(|_| retry("Could not start the SSH device port forward."))?;
        let stderr = Reader::start(
            child
                .stderr
                .take()
                .ok_or_else(|| retry("SSH did not provide a diagnostic stream."))?,
        );
        let origin = Url::parse(&format!("http://127.0.0.1:{port}/"))
            .map_err(|_| retry("Could not build the SSH loopback URL."))?;
        let endpoint = HubEndpoint::new(origin.clone(), Some(&started.hub_token))
            .ok_or_else(|| retry("The SSH host did not send a usable device hub token."))?;
        let discovery = super::discovery(&started.probe.platforms);
        let operations = Arc::new(HubOperations::new(
            ssh.config.id.clone(),
            endpoint.clone(),
            ssh.clone(),
            discovery,
        ));
        let mut forward = Self {
            child,
            stderr,
            origin,
            endpoint,
            operations,
            node_path: started.probe.node_path.clone(),
            helpers: started.helpers.clone(),
            discovery,
        };
        let waited = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if !forward.alive() {
                    // The stderr task can still have a final diagnostic to read from the pipe.
                    let stderr = (&mut forward.stderr.task)
                        .await
                        .map_err(|_| {
                            retry("The SSH diagnostic reader stopped. Reconnect the host.")
                        })?
                        .map_err(|_| retry("Cannot read SSH diagnostics. Reconnect the host."))?;
                    let error = forward
                        .child
                        .try_wait()
                        .ok()
                        .flatten()
                        .and_then(|status| status.code())
                        .filter(|code| *code == 255)
                        .and_then(|_| connect_error(&ssh.config.target, &stderr));
                    return Err(error.map_or_else(
                        || retry("The SSH device port forward exited."),
                        |message| Error {
                            retry: false,
                            message,
                        },
                    ));
                }
                if healthy(&forward.origin).await && forward.alive() {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap_or_else(|_| Err(retry("The forwarded device hub did not answer.")));
        waited?;
        Ok(forward)
    }

    pub fn alive(&mut self) -> bool {
        self.child.try_wait().is_ok_and(|status| status.is_none())
    }

    pub async fn stop(mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill().await;
    }
}

fn retry(message: &str) -> Error {
    Error {
        retry: true,
        message: message.into(),
    }
}

pub(super) async fn healthy(origin: &Url) -> bool {
    let Ok(ready) = origin.join("readyz") else {
        return false;
    };
    let Ok(request) = Request::builder()
        .uri(ready.as_str())
        .body(Empty::<Bytes>::new())
    else {
        return false;
    };
    let client = Client::builder(TokioExecutor::new()).build_http();
    tokio::time::timeout(Duration::from_secs(2), client.request(request))
        .await
        .is_ok_and(|result| result.is_ok_and(|response| response.status() == hyper::StatusCode::OK))
}

impl Reader {
    fn start(mut input: impl AsyncRead + Unpin + Send + 'static) -> Self {
        let task = tokio::spawn(async move {
            let mut text = String::new();
            let mut chunk = [0; 4096];
            loop {
                let read = input.read(&mut chunk).await?;
                if read == 0 {
                    return Ok(text);
                }
                text.push_str(&String::from_utf8_lossy(&chunk[..read]));
                if text.len() > 4096 {
                    let cut = text.ceil_char_boundary(text.len() - 4096);
                    text.drain(..cut);
                }
            }
        });
        Self { task }
    }
}

async fn loopback_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await?
        .local_addr()?
        .port())
}

pub(super) struct AgentForward {
    child: Child,
    _stderr: Reader,
    pub endpoint: Endpoint,
}

impl AgentForward {
    pub async fn start(ssh: &Ssh, http: &Http, remote: u16, token: &str) -> Result<Self, ()> {
        let local = loopback_port().await.map_err(|_| ())?;
        let endpoint =
            Endpoint::new(&format!("http://127.0.0.1:{local}"), token, false).ok_or(())?;
        let mut child = ssh.forward(local, remote).map_err(|_| ())?;
        let stderr = Reader::start(child.stderr.take().ok_or(())?);
        let mut forward = Self {
            child,
            _stderr: stderr,
            endpoint,
        };
        tokio::time::timeout(Duration::from_secs(15), async {
            while forward.alive() {
                if forward.endpoint.healthy(http).await && forward.alive() {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(())
        })
        .await
        .map_err(|_| ())??;
        Ok(forward)
    }

    pub fn alive(&mut self) -> bool {
        self.child.try_wait().is_ok_and(|status| status.is_none())
    }

    pub async fn stop(mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill().await;
    }
}
