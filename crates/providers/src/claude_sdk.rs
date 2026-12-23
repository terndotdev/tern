//! Messages to Claude Code that wait for the Claude Agent SDK. tern does
//! not ship the SDK, so a server may have none: a message to one of its
//! Claude instances then waits while the user is asked to install it. Once
//! the server says it is installed the messages go; when the user declines,
//! or the install fails, they go back to their composers.

use tern_protocol::provider_setup::{InstallPhase, InstallState};

use crate::provider_settings::TurnSdk;

/// The messages waiting, each a `M` the app sends or gives back, for the SDK
/// of a server `S`.
#[derive(Debug)]
pub struct Waits<S, M>(Vec<Wait<S, M>>);

#[derive(Debug)]
struct Wait<S, M> {
    server: S,
    instance: String,
    message: M,
    /// Whether the server said an install was under way since it waited,
    /// so an idle state after it means the install went away unfinished,
    /// as when the server restarts.
    saw_install: bool,
}

/// What an install state does with the messages waiting for it.
#[derive(Debug, PartialEq, Eq)]
pub enum Settled<M> {
    /// They wait on: the user was not asked yet, or the install is under way.
    Waiting,
    /// It is installed: these go.
    Go(Vec<M>),
    /// It failed, was cancelled or went away unfinished: these go back to
    /// their composers, with what the server said, if anything.
    Back(Vec<M>, Option<String>),
}

impl<S, M> Default for Waits<S, M> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<S: PartialEq, M> Waits<S, M> {
    /// Keeps `message` for `instance` of `server`, whose SDK is `sdk` now.
    pub fn hold(&mut self, server: S, instance: String, sdk: TurnSdk, message: M) {
        self.0.push(Wait {
            server,
            instance,
            message,
            saw_install: sdk == TurnSdk::Installing,
        });
    }

    /// Settles the messages waiting for `instance` of `server`, whose
    /// install state is `install` now.
    pub fn settle(&mut self, server: &S, instance: &str, install: &InstallState) -> Settled<M> {
        let waits = |wait: &Wait<S, M>| &wait.server == server && wait.instance == instance;
        if install.installed_version.is_some() {
            return Settled::Go(self.take(waits));
        }
        match install.phase {
            // Idle before an install starts is the question still open.
            InstallPhase::Idle => {
                Settled::Back(self.take(|wait| waits(wait) && wait.saw_install), None)
            }
            InstallPhase::Failed | InstallPhase::Cancelled => {
                let said = install.message.clone();
                Settled::Back(
                    self.take(waits),
                    said.filter(|message| !message.trim().is_empty()),
                )
            }
            phase => {
                if phase.is_active() {
                    for wait in self.0.iter_mut().filter(|wait| waits(wait)) {
                        wait.saw_install = true;
                    }
                }
                Settled::Waiting
            }
        }
    }

    /// Takes every message waiting on `server`: the user declined the
    /// install, the server refused it, or the server is gone.
    pub fn take_server(&mut self, server: &S) -> Vec<M> {
        self.take(|wait| &wait.server == server)
    }

    fn take(&mut self, take: impl Fn(&Wait<S, M>) -> bool) -> Vec<M> {
        let (taken, kept): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.0).into_iter().partition(take);
        self.0 = kept;
        taken.into_iter().map(|wait| wait.message).collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn install(state: serde_json::Value) -> InstallState {
        serde_json::from_value(state).unwrap()
    }

    fn waits() -> Waits<&'static str, &'static str> {
        let mut waits = Waits::default();
        waits.hold("here", "claude".into(), TurnSdk::Missing, "first");
        waits.hold("away", "claude".into(), TurnSdk::Missing, "elsewhere");
        waits
    }

    #[test]
    fn messages_go_once_the_sdk_is_installed() {
        let mut waits = waits();
        let done = install(json!({ "phase": "succeeded", "installedVersion": "0.3.321" }));
        assert_eq!(
            waits.settle(&"here", "claude", &done),
            Settled::Go(vec!["first"])
        );
        assert_eq!(waits.take_server(&"away"), ["elsewhere"]);
    }

    #[test]
    fn an_idle_install_gives_messages_back_only_after_it_was_under_way() {
        let mut waits = waits();
        let idle = install(json!({ "phase": "idle" }));
        // The question is still open.
        assert_eq!(
            waits.settle(&"here", "claude", &idle),
            Settled::Back(vec![], None)
        );
        let downloading = install(json!({ "phase": "downloading" }));
        assert_eq!(
            waits.settle(&"here", "claude", &downloading),
            Settled::Waiting
        );
        // The server restarted meanwhile.
        assert_eq!(
            waits.settle(&"here", "claude", &idle),
            Settled::Back(vec!["first"], None)
        );
    }

    #[test]
    fn a_failed_install_gives_messages_back_with_what_the_server_said() {
        for (message, said) in [("No network.", Some("No network.")), (" ", None)] {
            let failed = install(json!({ "phase": "failed", "message": message }));
            assert_eq!(
                waits().settle(&"here", "claude", &failed),
                Settled::Back(vec!["first"], said.map(str::to_owned))
            );
        }
    }
}
