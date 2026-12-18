//! Installing Claude Code from the app, as upstream's onboarding does: when
//! the server finds no `claude`, tern runs Anthropic's official installer in
//! a terminal on the server, then looks for `claude` again. tern never
//! downloads, pins or ships Claude Code itself; the installer puts a native
//! Claude Code in the home folder, which updates itself as Anthropic
//! intends. The design is in `docs/integrations.md`.

use tern_protocol::server::{EnvironmentDescriptor, ServerProvider};
use tern_providers_interface::provider_status::lacks_claude_cli;

/// Anthropic's installer on macOS and Linux, as upstream's
/// `NATIVE_INSTALL_COMMANDS` runs it.
pub const POSIX_COMMAND: &str = "curl -fsSL https://claude.ai/install.sh | bash";
/// Anthropic's installer on Windows, in PowerShell.
pub const WINDOWS_COMMAND: &str = "irm https://claude.ai/install.ps1 | iex";

/// The command that installs Claude Code on the server `environment`
/// describes. The terminal runs on the server, so its system decides, not
/// this computer's. A server that does not say gets the POSIX command, as
/// upstream gives every system but Windows.
pub fn command(environment: Option<&EnvironmentDescriptor>) -> &'static str {
    let windows = environment
        .and_then(|environment| environment.platform.as_ref())
        .is_some_and(|platform| platform.os == "windows");
    if windows {
        WINDOWS_COMMAND
    } else {
        POSIX_COMMAND
    }
}

/// Whether to offer the install on the card of `provider`: a Claude
/// instance the user turned on whose server looked for `claude` and did not
/// find it, with no path the user set. A path the user set that does not
/// exist is theirs to fix.
pub fn offered(provider: &ServerProvider, enabled: bool, saved_path: Option<&str>) -> bool {
    enabled && saved_path.is_none() && lacks_claude_cli(provider)
}

/// Where the install is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The installer runs in the terminal.
    Running,
    /// It ended, or the user asked, and the server is looking for `claude`.
    Checking,
    /// The server looked after the installer and still found no `claude`.
    NotFound,
}

/// What the install does after a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Nothing more for now.
    Wait,
    /// Ask the server to look for `claude` again.
    Check,
    /// `claude` is there: close the terminal and offer the sign-in.
    Done,
}

/// Installing Claude Code, from the click to `claude` found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallClaude {
    phase: Phase,
    /// Whether a command ran in the terminal since it opened or was last
    /// checked, so its end is the installer's.
    ran: bool,
}

impl Default for InstallClaude {
    fn default() -> Self {
        Self::start()
    }
}

impl InstallClaude {
    /// Starts the install: the terminal opens with the installer typed in.
    pub fn start() -> Self {
        Self {
            phase: Phase::Running,
            ran: false,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The terminal says a command runs in it now, or none does. A command
    /// that ends after one ran is the installer ending, or one the user
    /// typed after it: either way the server looks again. One that starts
    /// after a failed look is the user trying again in the terminal.
    pub fn command_running(&mut self, running: bool) -> Next {
        if running {
            self.ran = true;
            if self.phase == Phase::NotFound {
                self.phase = Phase::Running;
            }
            return Next::Wait;
        }
        if self.ran && self.phase == Phase::Running {
            self.ran = false;
            self.phase = Phase::Checking;
            return Next::Check;
        }
        Next::Wait
    }

    /// The user asks to look again, as when the installer ended too fast
    /// for the terminal to say it ran.
    pub fn check_again(&mut self) -> Next {
        if self.phase == Phase::Checking {
            return Next::Wait;
        }
        self.ran = false;
        self.phase = Phase::Checking;
        Next::Check
    }

    /// The server lists `provider`, the Claude instance being installed for,
    /// or no longer lists it. Once `claude` is found the install is done,
    /// whatever its phase, since the user may have installed it another way.
    pub fn listed(&self, provider: Option<&ServerProvider>) -> Next {
        match provider {
            Some(provider) if !lacks_claude_cli(provider) => Next::Done,
            _ => Next::Wait,
        }
    }

    /// The server answered the look the install asked for, and lists
    /// `provider` after it.
    pub fn checked(&mut self, provider: Option<&ServerProvider>) -> Next {
        if self.listed(provider) == Next::Done {
            return Next::Done;
        }
        if self.phase == Phase::Checking {
            self.phase = Phase::NotFound;
        }
        Next::Wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tern_protocol::server::EnvironmentPlatform;

    fn environment(os: Option<&str>) -> EnvironmentDescriptor {
        EnvironmentDescriptor {
            environment_id: "server".into(),
            label: None,
            platform: os.map(|os| EnvironmentPlatform { os: os.into() }),
            capabilities: Default::default(),
        }
    }

    fn claude(missing: bool) -> ServerProvider {
        let message = missing.then_some(
            "Claude Agent CLI (`claude`) was not found. Install it, or set its path in the settings.",
        );
        serde_json::from_value(json!({
            "instanceId": "claudeAgent", "driver": "claudeAgent", "enabled": true,
            "installed": !missing, "status": if missing { "error" } else { "ready" },
            "message": message, "checkedAt": "2026-12-19T00:00:00.000Z", "models": [],
        }))
        .unwrap()
    }

    #[test]
    fn the_servers_system_picks_the_command() {
        assert_eq!(
            command(Some(&environment(Some("windows")))),
            WINDOWS_COMMAND
        );
        assert_eq!(command(Some(&environment(Some("darwin")))), POSIX_COMMAND);
        assert_eq!(command(Some(&environment(Some("linux")))), POSIX_COMMAND);
        assert_eq!(command(Some(&environment(Some("unknown")))), POSIX_COMMAND);
        assert_eq!(command(Some(&environment(None))), POSIX_COMMAND);
        assert_eq!(command(None), POSIX_COMMAND);
    }

    #[test]
    fn only_a_missing_claude_without_a_set_path_is_offered_the_install() {
        assert!(offered(&claude(true), true, None));
        assert!(!offered(&claude(true), false, None));
        assert!(!offered(&claude(true), true, Some("/opt/tools/claude")));
        assert!(!offered(&claude(false), true, None));
    }

    #[test]
    fn the_installer_ending_asks_the_server_to_look_again() {
        let mut install = InstallClaude::start();
        // The shell's own start is no command ending.
        assert_eq!(install.command_running(false), Next::Wait);
        assert_eq!(install.command_running(true), Next::Wait);
        assert_eq!(install.phase(), Phase::Running);
        assert_eq!(install.command_running(false), Next::Check);
        assert_eq!(install.phase(), Phase::Checking);
        // A second report of nothing running asks no second look.
        assert_eq!(install.command_running(false), Next::Wait);
        assert_eq!(install.checked(Some(&claude(false))), Next::Done);
    }

    #[test]
    fn a_look_that_finds_nothing_offers_another_try() {
        let mut install = InstallClaude::start();
        install.command_running(true);
        install.command_running(false);
        assert_eq!(install.checked(Some(&claude(true))), Next::Wait);
        assert_eq!(install.phase(), Phase::NotFound);
        // The user runs it again in the terminal.
        assert_eq!(install.command_running(true), Next::Wait);
        assert_eq!(install.phase(), Phase::Running);
        assert_eq!(install.command_running(false), Next::Check);
        assert_eq!(install.checked(None), Next::Wait);
        assert_eq!(install.phase(), Phase::NotFound);
        // Or asks from the card.
        assert_eq!(install.check_again(), Next::Check);
        assert_eq!(install.check_again(), Next::Wait);
        assert_eq!(install.checked(Some(&claude(false))), Next::Done);
    }

    #[test]
    fn claude_found_any_way_ends_the_install() {
        let install = InstallClaude::start();
        assert_eq!(install.listed(Some(&claude(true))), Next::Wait);
        assert_eq!(install.listed(None), Next::Wait);
        assert_eq!(install.listed(Some(&claude(false))), Next::Done);
        // An answer that comes while it still runs leaves it running.
        let mut install = InstallClaude::start();
        assert_eq!(install.checked(Some(&claude(true))), Next::Wait);
        assert_eq!(install.phase(), Phase::Running);
    }
}
