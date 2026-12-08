//! Bounded subprocess output for source control lookups.

use std::io;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::Semaphore;

pub(super) struct Process(Semaphore);

impl Default for Process {
    fn default() -> Self {
        Self(Semaphore::new(4))
    }
}

pub(super) enum ProcessError {
    Missing,
    Exit,
    Timeout,
    Io,
    TooLarge,
}

impl Process {
    pub(super) async fn read(
        &self,
        mut command: Command,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ProcessError> {
        tokio::time::timeout(timeout, async move {
            let _permit = self
                .0
                .acquire()
                .await
                .expect("process semaphore stays open");
            let mut child = command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .map_err(|error| match error.kind() {
                    io::ErrorKind::NotFound => ProcessError::Missing,
                    _ => ProcessError::Io,
                })?;
            let mut bytes = Vec::new();
            child
                .stdout
                .take()
                .expect("stdout is piped")
                .take((max_bytes + 1) as u64)
                .read_to_end(&mut bytes)
                .await
                .map_err(|_| ProcessError::Io)?;
            if bytes.len() > max_bytes {
                return Err(ProcessError::TooLarge);
            }
            if !child.wait().await.map_err(|_| ProcessError::Io)?.success() {
                return Err(ProcessError::Exit);
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| ProcessError::Timeout)?
    }
}
