//! Bounded, versioned framing for the local Codex authentication helper.
//! The listener supplies peer protection and authorizes the request's selector.

mod broker;
mod launch;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

pub use broker::{Broker, exchange};
pub use launch::app_server_args;
#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

use std::time::Duration;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

const REQUEST_BYTES: usize = 1024;
const RESPONSE_BYTES: usize = 64 * 1024;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(5);
pub const AUTH_COMMAND: &str = "__managed-chatgpt-token";
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(80);

#[derive(Debug, thiserror::Error)]
#[error("Could not access the managed ChatGPT connection. Reconnect in tern.")]
pub struct Error;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    version: u8,
    instance_id: String,
    environment_id: String,
    profile_key: String,
}

impl Request {
    pub fn new(
        instance_id: String,
        environment_id: String,
        profile_key: String,
    ) -> Result<Self, Error> {
        let request = Self {
            version: 1,
            instance_id,
            environment_id,
            profile_key,
        };
        request.validate()?;
        Ok(request)
    }

    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    pub fn environment_id(&self) -> &str {
        &self.environment_id
    }

    pub fn profile_key(&self) -> &str {
        &self.profile_key
    }

    pub async fn read(reader: impl AsyncRead + Unpin) -> Result<Self, Error> {
        let request: Self = read_frame(reader, REQUEST_BYTES, SOCKET_TIMEOUT).await?;
        request.validate()?;
        Ok(request)
    }

    pub async fn write(&self, writer: impl AsyncWrite + Unpin) -> Result<(), Error> {
        write_frame(writer, self, REQUEST_BYTES).await
    }

    fn validate(&self) -> Result<(), Error> {
        if self.version != 1
            || !valid_instance_id(&self.instance_id)
            || self.environment_id.is_empty()
            || self.environment_id.len() >= REQUEST_BYTES
            || self.environment_id.trim() != self.environment_id
            || self.environment_id.chars().any(char::is_control)
            || self.profile_key.len() != 64
            || !self
                .profile_key
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(Error);
        }
        Ok(())
    }
}

pub(crate) fn valid_instance_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    id.len() <= 64
        && bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// The access token is deliberately opaque to the transport and its errors.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Token {
    token: String,
}

impl Token {
    pub fn new(token: String) -> Result<Self, Error> {
        let token = Self { token };
        token.validate()?;
        Ok(token)
    }

    /// Use only for the authentication helper's stdout.
    pub fn expose(&self) -> &str {
        &self.token
    }

    pub async fn read(reader: impl AsyncRead + Unpin) -> Result<Self, Error> {
        let token: Self = read_frame(reader, RESPONSE_BYTES, COMMAND_TIMEOUT).await?;
        token.validate()?;
        Ok(token)
    }

    pub async fn write(&self, writer: impl AsyncWrite + Unpin) -> Result<(), Error> {
        write_frame(writer, self, RESPONSE_BYTES).await
    }

    fn validate(&self) -> Result<(), Error> {
        if self.token.is_empty()
            || self.token.len() >= RESPONSE_BYTES
            || !self.token.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(Error);
        }
        Ok(())
    }
}

async fn read_frame<T: DeserializeOwned>(
    reader: impl AsyncRead + Unpin,
    limit: usize,
    timeout: Duration,
) -> Result<T, Error> {
    let mut reader = BufReader::new(reader);
    let mut frame = Vec::new();
    let mut bounded = (&mut reader).take(limit as u64);
    tokio::time::timeout(timeout, bounded.read_until(b'\n', &mut frame))
        .await
        .map_err(|_| Error)?
        .map_err(|_| Error)?;
    if frame.pop() != Some(b'\n') || !reader.buffer().is_empty() {
        return Err(Error);
    }
    serde_json::from_slice(&frame).map_err(|_| Error)
}

async fn write_frame(
    mut writer: impl AsyncWrite + Unpin,
    value: &impl Serialize,
    limit: usize,
) -> Result<(), Error> {
    let mut frame = serde_json::to_vec(value).map_err(|_| Error)?;
    if frame.len() >= limit {
        return Err(Error);
    }
    frame.push(b'\n');
    tokio::time::timeout(SOCKET_TIMEOUT, async {
        writer.write_all(&frame).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| Error)?
    .map_err(|_| Error)
}

#[cfg(test)]
mod tests;
