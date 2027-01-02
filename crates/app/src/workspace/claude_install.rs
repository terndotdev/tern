//! Installing Claude Code from its card when the server finds no `claude`:
//! Anthropic's official installer runs in a terminal on the server, as
//! upstream's onboarding runs it, and the server looks for `claude` again
//! when the installer ends. tern never downloads Claude Code itself
//! (`tern_providers::claude_install`). How far it is, the state knows
//! (`crate::state`).

use tern_core::Job;

use super::*;
use crate::state::{ClaudeSetupChange, SetupTerminalId};
use tern_providers::claude_install::Phase;
use tern_providers::provider_settings::{self, Service};
use tern_providers_view::host::InstallShown;

#[cfg(test)]
mod tests;

impl Workspace {
    /// Asks `server` to look for `claude` again, past its cache.
    pub(super) fn look_for_claude(&self, server: ServerId, cx: &mut Context<Self>) {
        let (Some(key), Some(backend)) = (self.state.key_of(server), self.runs.backend(server))
        else {
            return;
        };
        let key = key.clone();
        let instance = Service::Claude.default_instance().to_owned();
        let look = provider_settings::card_refresh(Service::Claude, instance);
        let answer = backend.refresh_provider(look);
        let looked = async move {
            // A connection that ends first drops the answer: the look is
            // over all the same.
            let result = answer.await.unwrap_or(Ok(()));
            let looked = ClaudeSetupChange::Looked {
                server: key,
                result,
            };
            Some(Input::ClaudeSetup(looked))
        };
        self.run_job(Job(Box::pin(looked)), cx);
    }

    /// Puts the install where Claude Code's card reads it.
    pub(super) fn show_claude_install(
        &self,
        installing: Option<(Phase, SetupTerminalId)>,
        cx: &mut Context<Self>,
    ) {
        let shown = installing.map(|(phase, terminal)| {
            let terminal = self.stage.terminals.setup.view(terminal);
            InstallShown {
                phase,
                terminal: terminal.map(|view| view.clone().into()),
            }
        });
        let content = &self.stage.pages.providers;
        content.update(cx, |content, cx| content.show_installing(shown, cx));
    }
}

/// What the terminal runs in place of Anthropic's installer. A debug build runs
/// `TERN_CLAUDE_INSTALL_COMMAND` when it is set, so a test never runs that, while
/// the card still shows Anthropic's command; a release build never reads it.
fn instead_of_installer() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let command = std::env::var("TERN_CLAUDE_INSTALL_COMMAND").ok();
    command.filter(|command| !command.trim().is_empty())
}

fn change(change: ClaudeSetupChange, cx: &mut App) {
    let workspace = cx
        .try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade());
    if let Some(workspace) = workspace {
        workspace.update(cx, |this, cx| this.take(Input::ClaudeSetup(change), cx));
    }
}

/// Installs Claude Code on the active server.
pub fn install_claude_code(cx: &mut App) {
    let install = ClaudeSetupChange::Install {
        instead: instead_of_installer(),
        time: Timestamp::now(),
    };
    change(install, cx);
}

/// Looks for the installed Claude Code again.
pub fn check_claude_install(cx: &mut App) {
    change(ClaudeSetupChange::LookAgain, cx);
}

/// Stops installing Claude Code and closes its terminal.
pub fn cancel_claude_install(cx: &mut App) {
    change(ClaudeSetupChange::StopInstall, cx);
}
