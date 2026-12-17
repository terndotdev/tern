//! A scripted agent on in-memory pipes, for the client's tests and, behind the `testing`
//! feature, other crates'.

use std::{io, sync::Arc};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::mpsc;

use crate::runtime::{AcpRuntime, ClientHandler, Options, RuntimeEvent};

/// The agent's end of the pipes: the lines tern wrote, and a way to write lines back.
pub struct FakeAgent {
    lines: mpsc::UnboundedReceiver<io::Result<Value>>,
    writer: DuplexStream,
}

impl FakeAgent {
    /// The agent, with the end tern reads and the end tern writes.
    pub fn pipes() -> (Self, DuplexStream, DuplexStream) {
        let (tern_out, agent_in) = tokio::io::duplex(1 << 16);
        let (agent_out, tern_in) = tokio::io::duplex(1 << 16);
        let (sender, lines) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut reader = BufReader::new(agent_in).lines();
            loop {
                let frame = match reader.next_line().await {
                    Ok(Some(line)) => serde_json::from_str(&line)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
                    Ok(None) => break,
                    Err(error) => {
                        let _ = sender.send(Err(error));
                        break;
                    }
                };
                if sender.send(frame).is_err() {
                    break;
                }
            }
        });
        (
            Self {
                lines,
                writer: agent_out,
            },
            tern_in,
            tern_out,
        )
    }

    /// The next line tern wrote.
    pub async fn next(&mut self) -> io::Result<Value> {
        self.lines.recv().await.ok_or_else(|| {
            io::Error::new(io::ErrorKind::UnexpectedEof, "the scripted ACP peer closed")
        })?
    }

    /// A line tern already wrote, if any.
    pub fn try_next(&mut self) -> io::Result<Option<Value>> {
        self.lines.try_recv().ok().transpose()
    }

    /// The next line, which must be a request or notification of `method`.
    pub async fn expect(&mut self, method: &str) -> io::Result<Value> {
        let line = self.next().await?;
        assert_eq!(line["method"], method, "tern wrote {line}");
        Ok(line)
    }

    pub async fn send(&mut self, message: Value) -> io::Result<()> {
        self.send_line(&message.to_string()).await
    }

    /// Writes `line` as it is, with a newline.
    pub async fn send_line(&mut self, line: &str) -> io::Result<()> {
        self.writer.write_all(format!("{line}\n").as_bytes()).await
    }

    /// Answers `request` with `result`.
    pub async fn answer(&mut self, request: &Value, result: Value) -> io::Result<()> {
        self.send(json!({ "jsonrpc": "2.0", "id": request["id"], "result": result }))
            .await
    }

    /// Fails `request` with a JSON-RPC error.
    pub async fn fail(&mut self, request: &Value, code: i64, message: &str) -> io::Result<()> {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": request["id"],
            "error": { "code": code, "message": message },
        }))
        .await
    }

    /// A `session/update` of `session_id`.
    pub async fn update(&mut self, session_id: &str, update: Value) -> io::Result<()> {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": session_id, "update": update },
        }))
        .await
    }
}

/// A runtime with `options` and `handler` on a scripted agent's pipes.
pub fn runtime(
    options: Options,
    handler: Arc<dyn ClientHandler>,
) -> (AcpRuntime, mpsc::UnboundedReceiver<RuntimeEvent>, FakeAgent) {
    let (agent, reader, writer) = FakeAgent::pipes();
    let (runtime, events) = AcpRuntime::connect(options, handler, None, reader, writer);
    (runtime, events, agent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn scripted_peer_reports_invalid_json_and_eof_separately() {
        let (mut peer, _, mut writer) = FakeAgent::pipes();
        writer.write_all(b"invalid\n{}\n").await.unwrap();
        writer.shutdown().await.unwrap();
        assert_eq!(
            peer.next().await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(peer.next().await.unwrap(), json!({}));
        assert_eq!(
            peer.next().await.unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
