//! `runAcpMcpStdioBridge`: the stdio MCP server an ACP agent starts, relaying each line it
//! writes to the thread's HTTP endpoint and each message the endpoint answers back as a line.
//! Messages are relayed as they are, without reading them as MCP.

use std::sync::{Arc, Mutex, MutexGuard};

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinError, JoinSet};

use super::BridgeError;
use super::http::{Endpoint, McpSession, Payloads, TOOL_EXPOSURE_HEADER, discard};

/// `AcpMcpStdioBridgeOptions`, without the streams.
#[derive(Debug, Clone)]
pub struct StdioBridge {
    pub endpoint: String,
    pub authorization: String,
    /// `TERN_ACP_MCP_TOOL_EXPOSURE`, already read (`parseMcpToolExposureMode`).
    pub tool_exposure: Option<String>,
}

/// `parseMcpToolExposureMode`.
pub fn parse_tool_exposure(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    matches!(value, "deferred" | "deferred-proxy").then(|| value.to_owned())
}

struct Relay {
    endpoint: Endpoint,
    tool_exposure: Option<String>,
    session: Mutex<McpSession>,
    output: mpsc::UnboundedSender<String>,
}

impl Relay {
    fn session(&self) -> Result<MutexGuard<'_, McpSession>, BridgeError> {
        self.session
            .lock()
            .map_err(|_| BridgeError::new("the MCP session state is poisoned; restart the bridge"))
    }

    fn write(&self, message: &Value) {
        let _ = self.output.send(message.to_string());
    }

    /// `respondWithError`.
    fn respond_with_error(&self, id: Value, message: &str, code: i64) {
        self.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message },
        }));
    }

    /// `forward`: one line to the endpoint, and what it answers back. A request that fails is
    /// answered with an error; a notification or response that fails is dropped.
    async fn forward(&self, line: String, id: Option<Value>) {
        if let Err(error) = self.try_forward(line, id.as_ref()).await
            && let Some(id) = id
        {
            self.respond_with_error(
                id,
                &format!("tern MCP bridge request failed: {}", error.message),
                -32603,
            );
        }
    }

    async fn try_forward(&self, line: String, id: Option<&Value>) -> Result<(), BridgeError> {
        let session = self.session()?.clone();
        let extra: Vec<_> = self
            .tool_exposure
            .iter()
            .map(|mode| (TOOL_EXPOSURE_HEADER, mode.clone()))
            .collect();
        let response = self.endpoint.post(&session, &extra, line).await?;
        self.session()?.adopt(&response);
        if !response.status().is_success() {
            if let Some(id) = id {
                self.respond_with_error(
                    id.clone(),
                    &format!(
                        "tern MCP endpoint responded with HTTP {}.",
                        response.status().as_u16()
                    ),
                    -32603,
                );
            }
            discard(response).await;
            return Ok(());
        }
        let mut payloads = Payloads::of(response);
        while let Some(payload) = payloads.next().await {
            let payload = payload?;
            let entries = match payload {
                Value::Array(entries) => entries,
                payload => vec![payload],
            };
            for entry in entries {
                self.session()?.note_protocol_version(&entry);
                self.write(&entry);
            }
        }
        Ok(())
    }
}

/// Relays `input` to the endpoint until it ends, then waits for the answers still coming.
///
/// `initialize` and `notifications/initialized` go one after the other, and requests wait for
/// them, so the session exists first; after that requests run side by side, and responses to
/// the endpoint's own requests never wait, since the event stream that asked waits for them.
pub async fn run_stdio_bridge(
    options: StdioBridge,
    input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin + Send + 'static,
) -> Result<(), BridgeError> {
    let endpoint = Endpoint::new(&options.endpoint, &options.authorization)?;
    let (sender, mut lines) = mpsc::unbounded_channel::<String>();
    let mut writer = tokio::spawn(async move {
        while let Some(line) = lines.recv().await {
            output.write_all(line.as_bytes()).await?;
            output.write_all(b"\n").await?;
            output.flush().await?;
        }
        Ok::<(), std::io::Error>(())
    });
    let relay = Arc::new(Relay {
        endpoint,
        tool_exposure: options.tool_exposure,
        session: Mutex::new(McpSession::default()),
        output: sender,
    });

    let result = tokio::select! {
        result = &mut writer => return writer_result(result),
        result = relay_input(&relay, input) => result,
    };
    drop(relay);
    if let Err(error) = result {
        writer.abort();
        return Err(error);
    }
    writer_result(writer.await)
}

fn writer_result(result: Result<std::io::Result<()>, JoinError>) -> Result<(), BridgeError> {
    result
        .map_err(|error| worker_error("writer", error))?
        .map_err(|error| {
            BridgeError::new(format!("could not write the MCP bridge output: {error}"))
        })
}

fn worker_error(worker: &str, error: JoinError) -> BridgeError {
    let failure = if error.is_panic() {
        "panicked"
    } else {
        "was cancelled"
    };
    BridgeError::new(format!("the MCP bridge {worker} {failure}"))
}

async fn relay_input(relay: &Arc<Relay>, input: impl AsyncRead + Unpin) -> Result<(), BridgeError> {
    let mut running = JoinSet::new();
    let mut barrier: Shared<BoxFuture<'static, ()>> = async {}.boxed().shared();
    let mut input = BufReader::new(input);
    let mut buffer = Vec::new();
    loop {
        let read = tokio::select! {
            result = running.join_next(), if !running.is_empty() => {
                if let Some(Err(error)) = result {
                    return Err(worker_error("request worker", error));
                }
                continue;
            }
            result = input.read_until(b'\n', &mut buffer) => result,
        };
        let read = read.map_err(|error| {
            BridgeError::new(format!("could not read the MCP bridge input: {error}"))
        })?;
        if read == 0 && buffer.is_empty() {
            break;
        }
        let line = String::from_utf8_lossy(&buffer);
        let line = line.strip_suffix('\n').unwrap_or(&line);
        let line = line.strip_suffix('\r').unwrap_or(line).to_owned();
        buffer.clear();
        dispatch(relay, &mut running, &mut barrier, line);
    }
    while let Some(result) = running.join_next().await {
        result.map_err(|error| worker_error("request worker", error))?;
    }
    Ok(())
}

/// `dispatch`: one line the agent wrote.
fn dispatch(
    relay: &Arc<Relay>,
    running: &mut JoinSet<()>,
    barrier: &mut Shared<BoxFuture<'static, ()>>,
    line: String,
) {
    if line.trim().is_empty() {
        return;
    }
    let Ok(message) = serde_json::from_str::<Value>(&line) else {
        relay.respond_with_error(Value::Null, "Parse error", -32700);
        return;
    };
    let envelope = match &message {
        Value::Object(envelope) => Some(envelope),
        // A batch is relayed as a message with no id.
        Value::Array(_) => None,
        _ => return,
    };
    let id = envelope.and_then(|envelope| envelope.get("id")).cloned();
    let is_response = id.is_some()
        && envelope.is_some_and(|envelope| {
            envelope.contains_key("result") || envelope.contains_key("error")
        });
    let method = envelope.and_then(|envelope| envelope.get("method"));
    let is_handshake = method
        .is_some_and(|method| method == "initialize" || method == "notifications/initialized");
    let relay = relay.clone();
    if is_response {
        running.spawn(async move { relay.forward(line, id).await });
    } else if is_handshake {
        let prior = barrier.clone();
        let (done, finished) = oneshot::channel::<()>();
        running.spawn(async move {
            prior.await;
            relay.forward(line, id).await;
            let _ = done.send(());
        });
        *barrier = async move {
            let _ = finished.await;
        }
        .boxed()
        .shared();
    } else {
        let prior = barrier.clone();
        running.spawn(async move {
            prior.await;
            relay.forward(line, id).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_the_deferred_tool_exposures_are_sent() {
        assert_eq!(
            parse_tool_exposure(Some(" deferred ")).as_deref(),
            Some("deferred")
        );
        assert_eq!(
            parse_tool_exposure(Some("deferred-proxy")).as_deref(),
            Some("deferred-proxy")
        );
        assert_eq!(parse_tool_exposure(Some("all")), None);
        assert_eq!(parse_tool_exposure(None), None);
    }

    #[tokio::test]
    async fn malformed_input_keeps_its_wire_error_and_closed_output_fails() {
        let (reader, mut input) = tokio::io::duplex(256);
        let (writer, output) = tokio::io::duplex(256);
        let bridge = tokio::spawn(run_stdio_bridge(
            StdioBridge {
                endpoint: "http://127.0.0.1:1/mcp".into(),
                authorization: "Bearer fixture".into(),
                tool_exposure: None,
            },
            reader,
            writer,
        ));
        let mut output = BufReader::new(output).lines();
        tokio::time::timeout(Duration::from_secs(2), async {
            input.write_all(b"malformed\n").await.unwrap();
            let response = output.next_line().await.unwrap().unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&response).unwrap(),
                json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": "Parse error" },
                }),
            );
            drop(output);
            input.write_all(b"malformed\n").await.unwrap();
            let error = bridge.await.unwrap().unwrap_err();
            assert!(
                error
                    .message
                    .contains("could not write the MCP bridge output")
            );
        })
        .await
        .unwrap();
    }
}
