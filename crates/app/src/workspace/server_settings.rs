//! Changing a server's settings with an answer, for a row that shows a change
//! before the server confirms it and has to know when it did not.

use gpui_kit::*;
use tern_backend::{ConnectionStatus, Event};
use tern_connections::servers::ServerKey;
use tern_core::RpcError;
use tern_protocol::server::{ServerSettings, SettingsPatch, UPDATE_SETTINGS, UpdateSettingsInput};
use tern_scheduled::workflows::Failure;

use super::Links;

#[cfg(test)]
mod tests;

/// The server on screen.
pub(crate) fn active(cx: &App) -> Option<ServerKey> {
    let workspace = cx.try_global::<Links>()?.0.upgrade()?.read(cx);
    workspace.servers.active_key().cloned()
}

/// Changes the settings of `server`, whichever server is on screen by then, and
/// answers once the window has them as they are now, or with why they stayed.
/// Without a connection nothing is sent, and nothing is later.
pub(crate) fn ask(
    server: Option<&ServerKey>,
    patch: SettingsPatch,
    cx: &mut App,
) -> Task<Result<(), Failure>> {
    let workspace = cx.try_global::<Links>().map(|links| links.0.clone());
    let sent = workspace.zip(server.cloned()).and_then(|(workspace, key)| {
        let asked = workspace.upgrade()?;
        let server = asked.read(cx).servers.get(&key)?;
        (server.status == ConnectionStatus::Connected).then(|| {
            let input = UpdateSettingsInput::patch(patch);
            let answer = server
                .backend
                .call::<_, ServerSettings>(UPDATE_SETTINGS, input);
            (workspace, key, answer)
        })
    });
    let Some((workspace, key, answer)) = sent else {
        return Task::ready(Err(Failure::Offline));
    };
    cx.spawn(async move |cx| {
        let answer = answer.await.unwrap_or(Err(RpcError::Interrupted));
        let settings = answer.map_err(|error| match &error {
            RpcError::Interrupted | RpcError::Closed(_) | RpcError::Decode(_) => {
                Failure::Unanswered
            }
            // An error about the settings has no message, and says why as its cause.
            RpcError::Failed(refusal) => {
                let why = refusal["cause"].as_str().map(str::to_owned);
                Failure::Failed(why.unwrap_or_else(|| error.to_string()))
            }
            RpcError::Defect(_) | RpcError::Encode(_) => Failure::Failed(error.to_string()),
        })?;
        let _ = workspace.update(cx, |workspace, cx| {
            workspace.receive(&key, Event::Settings(settings), cx)
        });
        Ok(())
    })
}
