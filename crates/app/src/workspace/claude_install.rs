//! Installing Claude Code from its card when the server finds no `claude`:
//! Anthropic's official installer runs in a terminal on the server, as
//! upstream's onboarding runs it, and the server looks for `claude` again
//! when the installer ends. tern never downloads Claude Code itself
//! (`tern_providers::claude_install`).

use super::*;
use tern_protocol::server::{ServerConfig, ServerProvider};
use tern_providers::claude_add::TERMINAL_THREAD;
use tern_providers::claude_install::{self as install, InstallClaude, Next, Phase};
use tern_providers::provider_settings::{self, Service};
use tern_providers_view::host::{ClaudeInstallShown, InstallShown};
use tern_terminal_view::{TerminalEvent, TerminalView};

#[cfg(test)]
mod tests;

/// Where a terminal for signing in or installing opens when the server names
/// no folder of its own.
pub(super) fn home_or_root() -> String {
    tern_core::dirs::home()
        .and_then(|home| home.into_os_string().into_string().ok())
        .unwrap_or_else(|| "/".to_owned())
}

/// The install under way, on the server it runs on.
pub(super) struct Installing {
    server: ServerKey,
    id: String,
    view: Entity<TerminalView>,
    flow: InstallClaude,
    _events: Subscription,
}

impl Workspace {
    /// Opens the installer's terminal on the active server, unless an install
    /// runs already. After a look that found nothing it starts over in a new
    /// terminal, since the old shell may have ended.
    fn install_claude_code(&mut self, cx: &mut Context<Self>) {
        match self
            .claude_install
            .as_ref()
            .map(|installing| installing.flow.phase())
        {
            Some(Phase::NotFound) => self.end_claude_install(cx),
            Some(_) => return,
            None => {}
        }
        let Some(key) = self.servers().active_key().cloned() else {
            return;
        };
        let Some(server) = self.servers().active() else {
            return;
        };
        let config = server.config();
        let command = install_command(config);
        let cwd = config
            .and_then(|config| config.cwd.clone())
            .unwrap_or_else(home_or_root);
        let Some(backend) = self.backend().cloned() else {
            return;
        };
        let id = format!("claude-install-{}", Timestamp::now().as_millisecond());
        let instance = Service::Claude.default_instance().to_owned();
        let terminal_id = id.clone();
        let view = cx.new(|cx| {
            TerminalView::new(
                ThreadId(TERMINAL_THREAD.to_owned()),
                terminal_id,
                cwd,
                None,
                backend,
                cx,
            )
            .run_for_provider(instance, format!("{command}\r"))
        });
        let events = cx.subscribe(&view, |this, _, event, cx| {
            let next = match event {
                TerminalEvent::CommandRunning(running) => this
                    .claude_install
                    .as_mut()
                    .map(|installing| installing.flow.command_running(*running)),
                // The shell ended, as when the user typed `exit`: what it
                // ran has ended too.
                TerminalEvent::Exited => this
                    .claude_install
                    .as_mut()
                    .map(|installing| installing.flow.check_again()),
            };
            this.follow_claude_install(next, cx);
        });
        self.claude_install = Some(Installing {
            server: key,
            id,
            view,
            flow: InstallClaude::start(),
            _events: events,
        });
        self.show_claude_install(cx);
    }

    /// The user asks to look for `claude` again.
    fn check_claude_install(&mut self, cx: &mut Context<Self>) {
        let next = self
            .claude_install
            .as_mut()
            .map(|installing| installing.flow.check_again());
        self.follow_claude_install(next, cx);
    }

    /// Does what a step of the install asks.
    fn follow_claude_install(&mut self, next: Option<Next>, cx: &mut Context<Self>) {
        match next {
            Some(Next::Check) => self.look_for_claude(cx),
            Some(Next::Done) => self.end_claude_install(cx),
            Some(Next::Wait) | None => self.show_claude_install(cx),
        }
    }

    /// Asks the install's server to look for `claude` again, past its cache,
    /// and takes the answer.
    fn look_for_claude(&mut self, cx: &mut Context<Self>) {
        let Some(installing) = self.claude_install.as_ref() else {
            return;
        };
        let key = installing.server.clone();
        let Some(run) = self.run(&key) else {
            self.end_claude_install(cx);
            return;
        };
        let instance = Service::Claude.default_instance().to_owned();
        let answer = run
            .backend
            .refresh_provider(provider_settings::card_refresh(Service::Claude, instance));
        self.show_claude_install(cx);
        cx.spawn(async move |this, cx| {
            // A connection that ends first drops the answer: the look is
            // over all the same.
            let result = answer.await.unwrap_or(Ok(()));
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.fail(error, cx);
                }
                let found = this.claude_listed(&key);
                let next = this
                    .claude_install
                    .as_mut()
                    .filter(|installing| installing.server == key)
                    .map(|installing| installing.flow.checked(found.as_ref()));
                this.follow_claude_install(next, cx);
            });
        })
        .detach();
    }

    /// The default Claude instance as server `key` lists it now.
    fn claude_listed(&self, key: &ServerKey) -> Option<ServerProvider> {
        let config = self.servers().get(key)?.config()?;
        provider_settings::provider(&config.providers, Service::Claude.default_instance()).cloned()
    }

    /// Ends the install once the server lists `claude`, however it got
    /// there. Called whenever the providers are shown.
    pub(super) fn settle_claude_install(&mut self, cx: &mut Context<Self>) {
        let Some(installing) = self.claude_install.as_ref() else {
            return;
        };
        let found = self.claude_listed(&installing.server);
        if installing.flow.listed(found.as_ref()) == Next::Done {
            self.end_claude_install(cx);
        }
    }

    /// Stops the install: its terminal's shell ends on the server.
    pub(super) fn end_claude_install(&mut self, cx: &mut Context<Self>) {
        let Some(installing) = self.claude_install.take() else {
            return;
        };
        if let Some(run) = self.run(&installing.server) {
            tern_terminal::server::close(
                &run.backend,
                ThreadId(TERMINAL_THREAD.to_owned()),
                installing.id,
            );
        }
        self.show_claude_install(cx);
    }

    /// The view of the installer's terminal `terminal` of `thread` on
    /// `from`, which takes that terminal's stream.
    pub(super) fn claude_install_terminal(
        &self,
        from: &ServerKey,
        thread: &ThreadId,
        terminal: &str,
    ) -> Option<Entity<TerminalView>> {
        let installing = self.claude_install.as_ref()?;
        (thread.as_str() == TERMINAL_THREAD
            && installing.server == *from
            && installing.id == terminal)
            .then(|| installing.view.clone())
    }

    /// Puts the install where Claude Code's card reads it: only the active
    /// server's.
    pub(super) fn show_claude_install(&mut self, cx: &mut Context<Self>) {
        let active = self.servers().active_key();
        let shown = self
            .claude_install
            .as_ref()
            .filter(|installing| Some(&installing.server) == active)
            .map(|installing| InstallShown {
                phase: installing.flow.phase(),
                terminal: Some(installing.view.clone().into()),
            });
        cx.set_global(ClaudeInstallShown(shown));
    }
}

/// The command the terminal runs to install Claude Code on the server
/// `config` describes. A debug build runs `TERN_CLAUDE_INSTALL_COMMAND`
/// instead when it is set, so a test never runs Anthropic's installer, while
/// the card still shows Anthropic's command; a release build never reads it.
fn install_command(config: Option<&ServerConfig>) -> String {
    #[cfg(debug_assertions)]
    if let Some(command) = std::env::var("TERN_CLAUDE_INSTALL_COMMAND")
        .ok()
        .filter(|command| !command.trim().is_empty())
    {
        return command;
    }
    install::command(config.and_then(|config| config.environment.as_ref())).to_owned()
}

/// Installs Claude Code on the active server.
pub fn install_claude_code(cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.install_claude_code(cx));
    }
}

/// Looks for the installed Claude Code again.
pub fn check_claude_install(cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.check_claude_install(cx));
    }
}

/// Stops installing Claude Code and closes its terminal.
pub fn cancel_claude_install(cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.end_claude_install(cx));
    }
}

fn workspace(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
}
