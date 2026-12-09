//! The internal Codex auth.command entry point. Its stdout carries the access token.

use std::ffi::OsString;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use tern_server_codex::managed_token::{COMMAND_TIMEOUT, Error, Request, exchange};
use tokio::io::AsyncWriteExt;

pub fn run(args: impl Iterator<Item = OsString>) -> ExitCode {
    match invoke(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "{error}");
            ExitCode::FAILURE
        }
    }
}

fn invoke(mut args: impl Iterator<Item = OsString>) -> Result<(), Error> {
    let endpoint = PathBuf::from(args.next().ok_or(Error)?);
    let request = Request::new(
        string_arg(&mut args)?,
        string_arg(&mut args)?,
        string_arg(&mut args)?,
    )?;
    if args.next().is_some() {
        return Err(Error);
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error)?;
    let result = runtime.block_on(async {
        tokio::time::timeout(COMMAND_TIMEOUT, async {
            let token = exchange(&endpoint, &request).await?;
            let mut stdout = tokio::io::stdout();
            stdout
                .write_all(token.expose().as_bytes())
                .await
                .map_err(|_| Error)?;
            stdout.flush().await.map_err(|_| Error)
        })
        .await
        .map_err(|_| Error)?
    });
    // Exit even if the stdout write exceeded its deadline while the pipe was full.
    runtime.shutdown_timeout(Duration::ZERO);
    result
}

fn string_arg(args: &mut impl Iterator<Item = OsString>) -> Result<String, Error> {
    args.next().ok_or(Error)?.into_string().map_err(|_| Error)
}
